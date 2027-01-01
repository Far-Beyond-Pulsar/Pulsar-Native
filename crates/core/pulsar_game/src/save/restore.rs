//! A save put back: into the level file before it is hydrated
//! ([`patch_level`]), then onto the world it made ([`Restore`]).
//!
//! The level file only learns which objects there are. Everything else is
//! written to the live world, the same way for an object of the level, one a
//! class generated and one spawned in play. [`Restore`] writes only what
//! differs, so it runs twice: before anything begins, and again after the
//! scripts' `begin_play`, which sets things up for a new game.

use crate::clock::Instant;
use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use engine_backend::scene::{
    attachments, hierarchy_transform, ComponentInstance, PreparedLevelFile, SceneWorldExt,
    StableId, Transform, TransformValue, Visibility,
};
use pulsar_class::replication::{saved_log, CopyOf};
use pulsar_reflection::RUNTIME_TYPE_REGISTRY;
use pulsar_scene::format::{ObjectType, SceneObject, SceneTransform};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::instances::INSTANCE_ID_KEY;
use pulsar_world_registry::InstanceValue;
use serde_json::{json, Map, Value};

use super::capture::component_keys;
use super::format::{
    ComponentChange, ComponentKey, ComponentState, ObjectState, ParentState, SaveData, SpawnedKind,
};
use super::logs::{split, Component, SavedLog};
use super::report::note;
use crate::roles::RoleEntity;
use crate::scripting::driver::PlayerSpawn;

/// Leave the save's destroyed objects out of the level, and put its spawned
/// ones in.
pub(crate) fn patch_level(level: &mut PreparedLevelFile, save: &SaveData) {
    patch_all_but(level, save, &HashSet::new());
}

/// [`patch_level`], but destroyed objects that are in `layers` stay in the
/// level, for a layer that is unloaded brings them back. Returns their ids. One
/// goes all the same when something that was under it is still there, or when
/// what it was under goes.
pub(crate) fn patch_all_but(
    level: &mut PreparedLevelFile,
    save: &SaveData,
    layers: &HashSet<String>,
) -> HashSet<String> {
    // What was under a destroyed object went with it, unless play moved it
    // first (the save then says where): also what a newer version of the
    // level put there. Parents come before children in the file.
    let mut gone: HashSet<String> = HashSet::new();
    let is_replaced = |id: &str| {
        let state = save.objects.get(id);
        state.is_some_and(|state| state.spawned.is_some())
    };
    for object in level.objects() {
        let moved = save
            .objects
            .get(&object.id)
            .is_some_and(|state| state.parent.is_some());
        let under_gone = object.parent.as_ref().is_some_and(|p| gone.contains(p));
        // One a player took away and brought back is put in below.
        let replaced = is_replaced(&object.id);
        if save.destroyed.contains(&object.id) || replaced || (under_gone && !moved) {
            gone.insert(object.id.clone());
        }
    }
    let mut above_the_living: HashSet<&str> = HashSet::new();
    for object in level.objects().iter().rev() {
        if !gone.contains(&object.id) || above_the_living.contains(object.id.as_str()) {
            above_the_living.extend(object.parent.as_deref());
        }
    }
    let mut stay: HashSet<String> = HashSet::new();
    for object in level.objects() {
        let above = object.parent.as_ref();
        if gone.contains(&object.id)
            && layers.contains(&object.id)
            && !is_replaced(&object.id)
            && !above_the_living.contains(object.id.as_str())
            && above.is_none_or(|above| !gone.contains(above) || stay.contains(above))
        {
            stay.insert(object.id.clone());
        }
    }
    gone.retain(|id| !stay.contains(id));
    let spawned = save
        .objects
        .iter()
        .filter_map(|(id, state)| {
            let spawned = state.spawned.as_ref()?;
            let transform = state
                .transform
                .map_or_else(TransformValue::default, |transform| transform.value());
            let object = SceneObject {
                id: id.clone(),
                name: spawned.name.clone(),
                object_type: match spawned.kind {
                    SpawnedKind::Empty => ObjectType::Empty,
                    SpawnedKind::Folder => ObjectType::Folder,
                    SpawnedKind::Camera => ObjectType::Camera,
                },
                transform: SceneTransform {
                    position: transform.position,
                    rotation: transform.rotation,
                    scale: transform.scale,
                },
                visible: state.visible.unwrap_or(true),
                props: spawned.props.clone(),
                ..SceneObject::default()
            };
            let records = match &spawned.class {
                Some(class) => json!([{
                    "class_name": pulsar_class::CLASS_INSTANCE,
                    "enabled": true,
                    "data": class,
                }]),
                None => json!([]),
            };
            Some((object, records))
        })
        .collect();
    level.patch_objects(&|object| gone.contains(&object.id), spawned);
    stay
}

/// A save being put onto a world whose level was patched with it.
pub(crate) struct Restore {
    save: Arc<SaveData>,
    /// The objects left to write, the last one first.
    left: Vec<(String, Entity)>,
    /// The components were added and removed by an earlier restore of this
    /// save.
    again: bool,
    /// What could not be put back, and is as the level has it.
    failed: Vec<String>,
    /// What could not be put back, and why.
    problems: Vec<String>,
}

impl Restore {
    /// Put the save's hierarchy into `world`; [`step`](Self::step) does the
    /// objects. `again`: this save was restored onto this world before.
    pub(crate) fn begin(world: &mut World, save: Arc<SaveData>, again: bool) -> Self {
        profiling::profile_scope!("save::restore_hierarchy");
        let wanted: HashMap<&str, Entity> = world
            .query::<&StableId>()
            .filter_map(|(entity, id)| {
                let id = save
                    .objects
                    .get_key_value(&id.0)
                    .map(|(id, _)| id)
                    .or_else(|| save.destroyed.get(&id.0))?;
                Some((id.as_str(), entity))
            })
            .collect();
        let mut left = Vec::with_capacity(save.objects.len());
        let mut missing = 0;
        for (id, state) in &save.objects {
            match wanted.get(id.as_str()) {
                Some(&entity) => left.push((id.clone(), entity)),
                None => missing += 1,
            }
            // Everything first leaves its old parent, so no order of moves
            // can look like a cycle.
            if let (Some(&entity), Some(parent)) = (wanted.get(id.as_str()), &state.parent) {
                if world.parent_of(entity) != parent_entity(world, parent) {
                    let _ = world.reparent(entity, None);
                }
            }
        }
        if missing > 0 && !again {
            tracing::info!(
                missing,
                "Objects of the save are no longer in this level; left out"
            );
        }
        let mut problems = Vec::new();
        for (id, entity) in &left {
            let Some(parent) = &save.objects[id].parent else {
                continue;
            };
            let parent = parent_entity(world, parent);
            if world.parent_of(*entity) != parent {
                if let Err(error) = world.reparent(*entity, parent) {
                    tracing::warn!(object = %id, "Saved parent not restored: {error}");
                    note(&mut problems, format!("object {id}, its parent: {error}"));
                }
            }
        }
        // What the level file does not name: the children a class generated.
        for id in &save.destroyed {
            let entity = match generated_slot(world, id) {
                Some(entity) => entity,
                None => wanted.get(id.as_str()).copied(),
            };
            if let Some(entity) = entity.filter(|entity| world.is_alive(*entity)) {
                world.despawn_tree(entity);
            }
        }
        left.reverse();
        Self {
            save,
            left,
            again,
            failed: Vec::new(),
            problems,
        }
    }

    /// Which logs did not come to what was saved. A game that goes on without
    /// them must not be saved over them.
    pub(crate) fn failed(&self) -> &[String] {
        &self.failed
    }

    /// Restore objects for `budget`. `true` when all are done.
    pub(crate) fn step(&mut self, world: &mut World, budget: Duration) -> bool {
        profiling::profile_scope!("save::restore_objects");
        let started = Instant::now();
        let mut transforms = Vec::new();
        while let Some((id, entity)) = self.left.pop() {
            if world.is_alive(entity) {
                let state = &self.save.objects[&id];
                let problems = &mut self.problems;
                let failed = restore_object(
                    world,
                    entity,
                    &id,
                    state,
                    self.again,
                    &mut transforms,
                    problems,
                );
                for error in &failed {
                    tracing::error!("Not put back: {error}");
                }
                self.failed.extend(failed);
            }
            if started.elapsed() >= budget {
                break;
            }
        }
        // As one write, so consumers see one change.
        hierarchy_transform::write_transforms(world, &transforms);
        self.left.is_empty()
    }

    /// What could not be put back so far.
    pub(crate) fn take_problems(&mut self) -> Vec<String> {
        std::mem::take(&mut self.problems)
    }
}

/// What the class instance named in `id` generated for the slot named there,
/// `Some(None)` if nothing; `None` when `id` names no class instance. Not by
/// the id itself: a player comes back with an instance whose child stayed in
/// the level, and that one is not theirs to remove.
fn generated_slot(world: &World, id: &str) -> Option<Option<Entity>> {
    let (root, slot) = id.rsplit_once('#')?;
    let root = world.entity_for(root)?;
    if !pulsar_class::world::is_class_root(world, root) {
        return None;
    }
    let slots = pulsar_class::world::slot_map(world, root);
    let made = slots.get(slot).map(|location| location.entity);
    Some(made.filter(|entity| *entity != root))
}

fn parent_entity(world: &World, parent: &ParentState) -> Option<Entity> {
    match parent {
        ParentState::None => None,
        ParentState::Object(id) => world.entity_for(id),
    }
}

fn restore_object(
    world: &mut World,
    object: Entity,
    id: &str,
    state: &ObjectState,
    again: bool,
    transforms: &mut Vec<(Entity, TransformValue)>,
    problems: &mut Vec<String>,
) -> Vec<String> {
    if let Some(saved) = state.transform.map(|transform| transform.value()) {
        let now = world.get::<Transform>(object).map(|t| t.load());
        if now.is_some_and(|now| now != saved) {
            transforms.push((object, saved));
        }
    }
    if let Some(visible) = state.visible {
        let now = world.get::<Visibility>(object).map(|v| v.visible);
        if now.is_some_and(|now| now != visible) {
            if let Some(mut visibility) = world.get_mut::<Visibility>(object) {
                visibility.visible = visible;
            }
        }
    }
    let spawned = state.spawned.as_ref();
    if let Some(source) = spawned.and_then(|spawned| spawned.copy_of.clone()) {
        world.insert(object, CopyOf(source));
    }
    let role = spawned
        .and_then(|spawned| spawned.role.as_deref())
        .and_then(pulsar_traits::roles::role);
    if let Some(role) = role {
        if world.get::<RoleEntity>(object).is_none() {
            world.insert(object, RoleEntity { role: role.id });
        }
    }

    let players = state.spawned.as_ref().is_some_and(|s| s.players);
    if players && world.get::<PlayerSpawn>(object).is_none() {
        world.insert(object, PlayerSpawn);
    }

    // Found before anything is added or removed: the keys count what the
    // level gives.
    let keys = component_keys(world, object, true);
    let found: Vec<Option<Entity>> = state
        .components
        .iter()
        .map(|component| find_component(&keys, component, state, again))
        .collect();
    let mut failed = Vec::new();
    for (component, instance) in state.components.iter().zip(found) {
        let Err(error) = restore_component(world, object, component, instance, again) else {
            continue;
        };
        let class = component.key.class.as_str();
        if let Some(log) = &component.log {
            failed.push(log.blame(id, class, &error));
        } else {
            tracing::warn!(object = %id, class, "Saved component not restored: {error}");
            note(problems, format!("object {id}, its {class}: {error}"));
        }
    }
    failed
}

fn find_component(
    keys: &[(Entity, ComponentKey)],
    component: &ComponentState,
    state: &ObjectState,
    again: bool,
) -> Option<Entity> {
    let key = &component.key;
    let find = |matches: &dyn Fn(&ComponentKey) -> bool| {
        keys.iter()
            .find(|(_, k)| k.class == key.class && matches(k))
            .map(|(instance, _)| *instance)
    };
    if key.slot.is_some() {
        return find(&|k| k.slot == key.slot);
    }
    if key.id.is_some() {
        return find(&|k| k.id == key.id);
    }
    // By place: what an earlier restore removed no longer counts.
    let removed_before = if again {
        state
            .components
            .iter()
            .filter(|other| {
                other.change == Some(ComponentChange::Removed)
                    && other.key.class == key.class
                    && other.key.slot.is_none()
                    && other.key.nth < key.nth
            })
            .count()
    } else {
        0
    };
    find(&|k| k.slot.is_none() && k.nth + removed_before == key.nth)
}

fn restore_component(
    world: &mut World,
    object: Entity,
    state: &ComponentState,
    instance: Option<Entity>,
    again: bool,
) -> Result<(), String> {
    let class = state.key.class.as_str();
    let log = state.log.as_ref();
    match (&state.change, instance) {
        (Some(ComponentChange::Removed), Some(instance)) => {
            if !again {
                attachments::detach(world, instance);
            }
            return Ok(());
        }
        (Some(ComponentChange::Added(data)), None) => {
            let mut data = match log {
                Some(log) => with_log(class, data, log)?,
                None => data.clone(),
            };
            if let (Some(map), Some(id)) = (data.as_object_mut(), &state.key.id) {
                map.insert(INSTANCE_ID_KEY.into(), Value::String(id.clone()));
            }
            let record = ComponentInstance {
                class_name: class.to_owned(),
                enabled: state.enabled.unwrap_or(true),
                data,
            };
            return pulsar_world_registry::attach_record_or_unresolved(
                world, object, &record, None,
            )
            .map(|_| ())
            .map_err(|error| format!("not added: {error}"));
        }
        (Some(ComponentChange::Added(data)), Some(instance)) => {
            if let Some(fields) = data.as_object() {
                write_fields(world, instance, class, (fields, &[]), log)?;
            }
        }
        (None, Some(instance)) => {
            write_fields(world, instance, class, (&state.fields, &state.cleared), log)?;
        }
        (_, None) => return Ok(()),
    }
    if let (Some(instance), Some(enabled)) = (instance, state.enabled) {
        if attachments::is_enabled(world, instance) != enabled {
            attachments::set_enabled(world, instance, enabled);
        }
    }
    Ok(())
}

/// The component `rest` with its entries.
fn joined(class: &str, rest: &Value, log: &SavedLog) -> Result<Box<dyn Any + Send + Sync>, String> {
    let value = pulsar_world_registry::decode_world_component_value(class, rest);
    let mut value = value.ok_or("nothing here knows its class")??;
    log.join(class, &mut *value)?;
    Ok(value)
}

/// The data `rest` with its entries.
fn with_log(class: &str, rest: &Value, log: &SavedLog) -> Result<Value, String> {
    let value = joined(class, rest, log)?;
    let value = pulsar_world_registry::value_engine_class(class, &*value);
    let value = value.ok_or("nothing here knows its class")?;
    value.to_json().map_err(|error| error.to_string())
}

/// The value at `field` or `group.field`.
fn at<'v>(value: &'v Value, path: &str) -> Option<&'v Value> {
    match path.split_once('.') {
        Some((group, field)) => value.get(group)?.get(field),
        None => value.get(path),
    }
}

/// A component as it is, without its entries if they are saved apart, and
/// whether it has those of `log`.
fn live_json(
    world: &World,
    instance: Entity,
    class: &str,
    log: Option<&SavedLog>,
) -> Option<(Value, bool)> {
    let Some(log) = log else {
        let value = pulsar_world_registry::instance_engine_class(world, instance)?;
        return Some((value.to_json().ok()?, true));
    };
    let value = pulsar_world_registry::instances::clone_instance_value(world, instance)?;
    let value: Component = value.into();
    let (has, rest) = match split(class, &value) {
        Some((has, rest)) => (has == *log, rest),
        None => (false, value),
    };
    let rest = pulsar_world_registry::value_engine_class(class, &*rest)?;
    Some((rest.to_json().ok()?, has))
}

/// Give a component the saved `fields` and take its `cleared` ones away, by
/// its reflected properties where they say it all, else by decoding its data
/// with the fields put in. With `log`, its entries are those, also when another
/// field cannot be read; that is an error all the same.
fn write_fields(
    world: &mut World,
    instance: Entity,
    class: &str,
    (fields, cleared): (&Map<String, Value>, &[String]),
    log: Option<&SavedLog>,
) -> Result<(), String> {
    let differs = |(now, has_log): &(Value, bool)| {
        !has_log
            || fields
                .iter()
                .any(|(path, value)| at(now, path) != Some(value))
            || cleared.iter().any(|path| at(now, path).is_some())
    };
    let live = |world: &World| live_json(world, instance, class, log).filter(differs);
    let Some((now, _)) = live(world) else {
        return Ok(());
    };
    let layout = pulsar_class::template::layout(class);
    for (path, value) in fields {
        if at(&now, path) == Some(value) {
            continue;
        }
        let parts: Vec<&str> = path.splitn(2, '.').collect();
        let Some(property) = layout.at(&parts) else {
            continue;
        };
        let typed = pulsar_world_registry::instance_engine_class(world, instance)
            .and_then(|value| {
                value
                    .get_properties()
                    .into_iter()
                    .find(|p| p.name == property)
            })
            .and_then(|metadata| {
                RUNTIME_TYPE_REGISTRY
                    .deserialize_json_for_type(metadata.type_info, value.clone())
                    .ok()
            });
        if let Some(typed) = typed {
            let _ = pulsar_world_registry::set_world_component_property(
                class, world, instance, property, typed,
            );
        }
    }
    let Some((mut now, _)) = live(world) else {
        return Ok(());
    };
    let only_log = log.and_then(|_| {
        let field = saved_log(class)?.field;
        let mut only_log = now.clone();
        only_log[field] = fields.get(field)?.clone();
        Some(only_log)
    });
    for (path, value) in fields {
        let (target, key) = match path.split_once('.') {
            Some((group, field)) => (now.get_mut(group), field),
            None => (Some(&mut now), path.as_str()),
        };
        if let Some(Value::Object(map)) = target {
            map.insert(key.to_owned(), value.clone());
        }
    }
    for path in cleared {
        let (target, key) = match path.split_once('.') {
            Some((group, field)) => (now.get_mut(group), field),
            None => (Some(&mut now), path.as_str()),
        };
        if let Some(Value::Object(map)) = target {
            map.remove(key);
        }
    }
    let mut unread = Ok(());
    let value = match log {
        Some(log) => Some(joined(class, &now, log).or_else(|error| {
            let value = joined(class, &only_log.unwrap_or_default(), log)?;
            unread = Err(error);
            Ok(value)
        })),
        None => pulsar_world_registry::decode_world_component_value(class, &now),
    };
    let written = match value {
        Some(Ok(value)) => pulsar_world_registry::instances::set_instance_value(
            world,
            instance,
            InstanceValue::Value(value),
        )
        .map(|_| ())
        .map_err(|error| error.to_string()),
        Some(Err(error)) => Err(error),
        None => Ok(()),
    };
    written.and(unread)
}
