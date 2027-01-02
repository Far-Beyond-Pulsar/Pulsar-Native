//! Undo/redo history: opaque full-scene capture and restore.
//!
//! SceneDB has no undo of its own (its README leaves undo history to the editor),
//! and its replication `Snapshot` is shaped for network resync -- every component
//! needs a registered per-field schema, a poor fit for the free-form JSON in
//! `RenderProps`. The editor therefore keeps its own snapshots: a capture is the
//! object list plus typed snapshots of every object's component instances
//! (clones of their values, with their instance ids), and a restore rebuilds
//! the scene *in place* in the same world, so the GPU mirror, inspector bridge
//! and the world's change counter carry straight through. Nothing is encoded
//! or decoded: a delta restore keeps every
//! surviving instance's entity and writes its value back as a clone, so undo
//! never reloads an asset.
//!
//! What another program changes in the level's files goes into the recorded
//! states too ([`followed`]), so undo does not take it back.

pub(crate) mod followed;
mod paste;

pub(crate) use paste::PasteOutcome;

use std::collections::{HashMap, HashSet};

use engine_backend::scene::classes::CarriedSlots;
use engine_backend::scene::{SceneWorldExt, SiblingIndex};
use pulsar_scenedb::{Entity, World};

use pulsar_world_registry::InstanceSnapshot;

use super::objects::{clear, get_all_objects, spawn_raw};
use super::{ObjectId, SceneObjectData};

/// Opaque capture produced by [`capture_history_snapshot`], consumed by
/// [`restore_history_snapshot`].
#[derive(Clone, Debug)]
pub struct SceneHistorySnapshot {
    objects: Vec<SceneObjectData>,
    components: HashMap<ObjectId, Vec<InstanceSnapshot>>,
    /// Where each object was among its siblings.
    places: HashMap<ObjectId, SiblingIndex>,
    /// Placed classes in a scoped capture: each root's class and
    /// overrides, live edits folded in. Their generated children are not
    /// captured; a restore rebuilds them from the class as it is then, so
    /// undo never brings back an older class definition.
    class_instances: HashMap<ObjectId, pulsar_class::ClassInstance>,
    /// What those roots' components and their generated children's hold
    /// beyond their data (unsaved edits), for a root a restore brings back.
    class_held: HashMap<ObjectId, CarriedSlots>,
    /// The definition each was built from, so a restore that brings a root
    /// back need not read the class's files.
    class_built: HashMap<ObjectId, super::classes::HeldClass>,
}

impl SceneHistorySnapshot {
    /// Give the objects that a step moved among their siblings, or brought
    /// back, the places they have here. `other` is the step's other side. One
    /// it did not move stays where it is now.
    pub(crate) fn restore_places(&self, world: &mut World, other: &Self) {
        for (id, place) in &self.places {
            if other.places.get(id) == Some(place) {
                continue;
            }
            if let Some(entity) = world.entity_for(id) {
                world.insert(entity, *place);
            }
        }
    }

    /// What holding this capture costs, estimated: values are typed, so their
    /// size is not known, and this is what an object and a component cost on
    /// average.
    pub fn estimated_bytes(&self) -> usize {
        let components: usize = self.components.values().map(Vec::len).sum();
        self.objects.len() * 2_048 + components * 8_192
    }

    /// Give each object the name, place in the hierarchy and lock it has in
    /// `authored`. Its transform is relative to its parent, so under another
    /// parent it keeps the one of `authored` too.
    pub(crate) fn keep_place_of(&mut self, authored: &Self) {
        for object in &mut self.objects {
            let Some(there) = authored.objects.iter().find(|it| it.id == object.id) else {
                continue;
            };
            if object.parent != there.parent {
                object.parent.clone_from(&there.parent);
                object.transform = there.transform.clone();
            }
            object.name.clone_from(&there.name);
            object.locked = there.locked;
            object.children.clone_from(&there.children);
            object.scene_path.clone_from(&there.scene_path);
        }
    }
}

/// The before/after state of only the objects touched by one command.
#[derive(Clone, Debug)]
pub struct SceneHistoryDelta {
    pub(crate) before: SceneHistorySnapshot,
    pub(crate) after: SceneHistorySnapshot,
    /// What the Edit menu calls it ("Undo Move").
    pub(crate) label: Option<UndoLabel>,
    /// Another program replaced a part of what it changed, and the person is
    /// not told yet that undo leaves that part out.
    pub(crate) overtaken: bool,
    /// The typing run it was made in ([`Self::joins`]).
    pub(crate) run: Option<u64>,
}

/// An undo entry's name: the shell's locale key, or a plugin's own
/// (translated) text.
#[derive(Clone, Debug)]
pub enum UndoLabel {
    Key(&'static str),
    Text(String),
}

impl UndoLabel {
    pub fn text(&self) -> String {
        match self {
            Self::Key(key) => rust_i18n::t!(*key).to_string(),
            Self::Text(text) => text.clone(),
        }
    }
}

impl SceneHistoryDelta {
    pub(crate) fn ids(&self) -> Vec<ObjectId> {
        self.before
            .objects
            .iter()
            .chain(self.after.objects.iter())
            .map(|object| object.id.clone())
            .collect()
    }

    /// The objects it changes and those they are under.
    pub(crate) fn needs(&self) -> Vec<ObjectId> {
        let objects = self.before.objects.iter().chain(&self.after.objects);
        objects
            .flat_map(|object| object.parent.iter().chain([&object.id]))
            .cloned()
            .collect()
    }
}

/// Capture a full, restorable snapshot of the current scene: every object's
/// transform / hierarchy / render props plus its component instances, taken
/// together so a restore can't reintroduce one half stale relative to the other.
pub fn capture_history_snapshot(world: &World) -> SceneHistorySnapshot {
    profiling::profile_scope!("scene_edit::capture_history_snapshot");
    let mut objects = get_all_objects(world);
    // What a level shown from its file holds is read from it again once its
    // display is back. Restored from here it would be this level's own, and the
    // display could not show it.
    objects.retain(|object| {
        let entity = world.entity_for(&object.id);
        entity.is_none_or(|it| !engine_backend::scene::sublevel_display::is_from_file(world, it))
    });
    let components = objects
        .iter()
        .map(|obj| (obj.id.clone(), snapshot_components(world, &obj.id)))
        .filter(|(_, components)| !components.is_empty())
        .collect();
    let places = places_of(world, &objects);
    SceneHistorySnapshot {
        objects,
        components,
        places,
        class_instances: HashMap::new(),
        class_held: HashMap::new(),
        class_built: HashMap::new(),
    }
}

/// Capture only the requested objects and their descendants. This is the edit
/// history path; unlike the play-mode snapshot it never traverses unrelated
/// scene branches.
///
/// A placed class is captured as its root with its class and overrides
/// (live edits folded in), never its generated children: an id inside one
/// stands for its root, and a restore rebuilds the instance from the class
/// as it is then.
pub fn capture_history_subset(world: &World, ids: &[ObjectId]) -> SceneHistorySnapshot {
    let mut wanted = HashSet::new();
    let mut entities = Vec::new();
    let mut class_roots = Vec::new();
    for id in ids {
        let Some(entity) =
            super::classes::class_root_of(world, id).or_else(|| world.entity_for(id))
        else {
            continue;
        };
        let mut subtree = vec![entity];
        subtree.extend(world.descendants_of(Some(entity)));
        for entity in subtree {
            if pulsar_class::world::is_generated_child(world, entity)
                || engine_backend::scene::level_instances::is_member(world, entity)
            {
                continue;
            }
            if wanted.insert(entity) {
                if pulsar_class::world::is_class_root(world, entity) {
                    class_roots.push(entity);
                }
                entities.push(entity);
            }
        }
    }
    capture_entities(world, &entities, &class_roots)
}

/// Capture the object `id` without what is under it.
pub(crate) fn capture_object(world: &World, id: &str) -> SceneHistorySnapshot {
    capture_objects(world, &HashSet::from([id.to_string()]))
}

/// Capture the objects `ids` that are in `world`, without what is under them.
fn capture_objects(world: &World, ids: &HashSet<ObjectId>) -> SceneHistorySnapshot {
    let entities: Vec<Entity> = ids.iter().filter_map(|id| world.entity_for(id)).collect();
    let is_root = |entity: &Entity| pulsar_class::world::is_class_root(world, *entity);
    let class_roots: Vec<Entity> = entities.iter().copied().filter(is_root).collect();
    capture_entities(world, &entities, &class_roots)
}

/// Capture `entities`, of which `class_roots` are placed classes.
fn capture_entities(
    world: &World,
    entities: &[Entity],
    class_roots: &[Entity],
) -> SceneHistorySnapshot {
    let mut class_instances = HashMap::new();
    let mut class_held = HashMap::new();
    let mut class_built = HashMap::new();
    if !class_roots.is_empty() {
        let as_of = super::classes::class_changes();
        // Every edit of a placed class is captured here, on the UI thread: the
        // project is only scanned for an instance that was never built.
        let mut registry = None;
        for &root in class_roots {
            let Some(id) = world.stable_id_of(root) else {
                continue;
            };
            let folded = super::classes::folded_built_instance(world, id).or_else(|| {
                let registry = registry.get_or_insert_with(super::classes::project_registry);
                super::classes::folded_class_instance(world, id, registry)
            });
            if let Some(instance) = folded {
                class_instances.insert(id.to_string(), instance);
            }
            if let Some(template) = super::classes::built_template(world, root) {
                let built = super::classes::HeldClass::new(template, as_of);
                class_built.insert(id.to_string(), built);
            }
            let held = CarriedSlots::of(world, root);
            if !held.is_empty() {
                class_held.insert(id.to_string(), held);
            }
        }
    }
    let objects = entities
        .iter()
        .map(|&entity| super::objects::entity_to_scene_object_data(world, entity))
        .collect::<Vec<_>>();
    let components = objects
        .iter()
        .map(|object| (object.id.clone(), snapshot_components(world, &object.id)))
        .filter(|(_, components)| !components.is_empty())
        .collect();
    let places = places_of(world, &objects);
    SceneHistorySnapshot {
        objects,
        components,
        places,
        class_instances,
        class_held,
        class_built,
    }
}

fn places_of(world: &World, objects: &[SceneObjectData]) -> HashMap<ObjectId, SiblingIndex> {
    let place = |object: &SceneObjectData| {
        let place = world.get::<SiblingIndex>(world.entity_for(&object.id)?)?;
        Some((object.id.clone(), *place))
    };
    objects.iter().filter_map(place).collect()
}

fn snapshot_components(world: &World, object_id: &str) -> Vec<InstanceSnapshot> {
    world
        .entity_for(object_id)
        .map(|owner| pulsar_world_registry::snapshot_instances(world, owner))
        .unwrap_or_default()
}

fn restore_components(world: &mut World, object_id: &str, components: &[InstanceSnapshot]) {
    let Some(owner) = world.entity_for(object_id) else {
        return;
    };
    if let Err(error) = pulsar_world_registry::restore_instances(world, owner, components) {
        tracing::error!("Could not restore the components of '{object_id}': {error}");
    }
}

/// Apply a scoped before/after state. Only entities in the delta are touched.
pub fn restore_history_delta(
    world: &mut World,
    snapshot: &SceneHistorySnapshot,
    scope_ids: &[ObjectId],
) -> Result<(), String> {
    let desired: std::collections::HashSet<_> = snapshot
        .objects
        .iter()
        .map(|object| object.id.as_str())
        .collect();
    for id in scope_ids {
        if !desired.contains(id.as_str()) && world.entity_for(id).is_some() {
            super::objects::remove_object(world, id);
        }
    }

    // A placed class that is brought back takes what it held when captured; one
    // still here holds newer state, which its rebuild keeps.
    let brought_back: Vec<_> = snapshot
        .class_held
        .iter()
        .filter(|(id, _)| world.entity_for(id).is_none())
        .collect();

    // The caller supplies a snapshot containing every affected object. Objects
    // absent from it are removed by the delta wrapper before this function.
    for object in &snapshot.objects {
        if world.entity_for(&object.id).is_none() {
            super::objects::spawn_raw(world, object)?;
        } else {
            // Hierarchy first, as a plain reparent: the captured transform
            // is relative to the captured parent, and the world-keeping
            // reparent of an edit (`objects::reparent_object`) would rewrite
            // it for the move. Then the captured local transform under it.
            super::objects::set_parent(world, &object.id, object.parent.as_deref());
            super::objects::update_object(world, object.clone());
        }
        let components = snapshot
            .components
            .get(&object.id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        restore_components(world, &object.id, components);
    }

    // Placed classes: their overrides as captured, built from the class as
    // it is now. Undo runs on the UI thread: the definition is taken from
    // memory, and the project only scanned when nothing there is current (the
    // class was updated while none of it was placed).
    let mut registry = None;
    for (id, instance) in &snapshot.class_instances {
        let Some(root) = world.entity_for(id) else {
            continue;
        };
        let held = snapshot.class_built.get(id);
        let template = super::classes::current_template(world, root, instance, held);
        pulsar_class::world::store_class_instance(world, root, instance);
        let rebuilt = match template {
            Some(template) => {
                engine_backend::scene::classes::rebuild_class_instance_from(world, root, &template)
                    .is_some()
            }
            None => {
                let registry = registry.get_or_insert_with(super::classes::project_registry);
                super::classes::rebuild_instance(world, id, registry).is_some()
            }
        };
        if !rebuilt {
            tracing::warn!(
                "Could not rebuild class instance '{id}' after undo: its class is not \
                 in the project; its stored overrides are kept"
            );
        }
    }
    for (id, held) in brought_back {
        let Some(root) = world.entity_for(id) else {
            continue;
        };
        let mut objects = vec![root];
        objects.extend(pulsar_class::world::generated_children(world, root));
        held.carry_into(world, &objects);
    }
    Ok(())
}

/// Restore a previously captured snapshot, replacing the current scene entirely.
///
/// Entity identity is NOT preserved across a restore -- objects are addressed by
/// stable id everywhere, so nothing holds a raw `Entity` across calls. Selection is
/// cleared; not preserving it is a deliberate simplification.
///
/// Returns `Err` (leaving the live scene untouched) only if `snapshot` is
/// malformed: a parent that doesn't precede its child, or a duplicate id.
pub fn restore_history_snapshot(
    world: &mut World,
    snapshot: &SceneHistorySnapshot,
) -> Result<(), String> {
    // Validate before touching the world.
    let mut seen = std::collections::HashSet::with_capacity(snapshot.objects.len());
    for obj in &snapshot.objects {
        if !seen.insert(obj.id.as_str()) {
            return Err(format!("duplicate object id '{}'", obj.id));
        }
        if let Some(parent) = &obj.parent {
            if !seen.contains(parent.as_str()) {
                return Err(format!(
                    "object '{}' references parent '{parent}' before it is available",
                    obj.id
                ));
            }
        }
    }

    clear(world);
    for obj in &snapshot.objects {
        spawn_raw(world, obj)?;
    }
    for (object_id, components) in &snapshot.components {
        restore_components(world, object_id, components);
    }
    // Spawned anew, they are in order but have other places than the history's
    // steps know.
    for (id, place) in &snapshot.places {
        if let Some(entity) = world.entity_for(id) {
            world.insert(entity, *place);
        }
    }
    Ok(())
}
