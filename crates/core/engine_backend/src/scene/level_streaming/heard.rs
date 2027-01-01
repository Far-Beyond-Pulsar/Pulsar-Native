//! What another machine says that play changed there ([`super::share`]), in the
//! level here.
//!
//! A unit that is out is written down like one that play changed here, so it
//! comes in as it is there. One that is in is changed where it stands. That
//! writes only what differs: a gate that turns does not load its mesh again.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;
use std::task::Poll;

use pulsar_scene::format::{SceneFile, SceneObject};
use pulsar_scene_model::attachments;
use pulsar_scene_model::hierarchy_transform::write_transforms;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::instances::{decode_record, set_instance_value};
use pulsar_world_registry::InstanceValue;

use super::changed::Changed;
use super::plan::{components_of, part_of};
use super::run::{despawn, has_authored_value, Presence};
use super::share::UnitNow;
use super::LevelStreaming;
use crate::scene::runtime_level::{component_records_of, persisted_components, ComponentRecord};
use crate::scene::{Name, RenderProps, SceneWorldExt as _, Transform, TransformValue, Visibility};

impl LevelStreaming {
    /// The unit with the object `first` is as `now` says on the machine that
    /// decides; `None`: as the level has it. `false` when it cannot be done yet,
    /// because its cell is on its way in or out or is still to be read: it
    /// never waits for the disk for that. An error when the level here is
    /// not the one there. What the level here does not have at all is passed over.
    pub fn hear_shared(
        &mut self,
        world: &mut World,
        first: &str,
        now: Option<&UnitNow>,
    ) -> Result<bool, String> {
        profiling::profile_scope!("level_streaming::hear_shared");
        let Some(unit) = self.plan.unit_of.get(first).copied() else {
            // It was made while the saved game was played that goes on there.
            tracing::debug!("The level here has no scenery {first}");
            return Ok(true);
        };
        let cell = self.cell_with(unit).ok_or("it is in no cell")?;
        if self.work.contains_key(&cell) || self.unloads.has(unit) {
            return Ok(false);
        }
        let trees = match now {
            Some(now) => self.trees_of(unit, now)?,
            None => self.plan.units[unit].trees_from_zero(),
        };
        let level = match self.poll_objects_of(cell) {
            Poll::Pending => return Ok(false),
            Poll::Ready(level) => level.ok_or("its cell cannot be read")?,
        };
        self.written.follow(world);
        let members = level.objects[self.plan.units[unit].objects()].to_vec();
        for object in &members {
            self.destroyed.remove(&object.id);
        }
        let file = match now {
            Some(now) => {
                let objects = now.file.objects.clone();
                let there: HashSet<&str> = objects.iter().map(|it| it.id.as_str()).collect();
                let gone = members.iter().map(|object| &object.id);
                let gone = gone.filter(|id| !there.contains(id.as_str()));
                self.destroyed.extend(gone.cloned());
                let components = now.file.components.clone();
                let file = Arc::new(part_of(&level, objects, components));
                let changed = Changed {
                    file: Arc::clone(&file),
                    trees,
                    // How far it goes now is still to be asked here.
                    is_unasked: true,
                };
                self.changed.insert(unit, changed);
                self.note_changed_looks(unit, &level);
                if self.plan.cells[cell].scenery {
                    self.changed_scenery.insert(cell);
                }
                file
            }
            None => {
                self.changed.remove(&unit);
                self.far_is_old();
                let components = components_of(&level.components, &members);
                Arc::new(part_of(&level, members.clone(), components))
            }
        };
        if self.units[unit] != Presence::Out && !change_in_place(world, &members, &file) {
            self.replace(world, cell, unit, &members);
        }
        self.written.skip(world);
        // It is seen from where it is, and its cell is somewhere else.
        if let Some(object) = file
            .objects
            .first()
            .filter(|_| now.is_some_and(|it| it.is_far))
        {
            self.keep(world, &object.id);
        }
        Ok(true)
    }

    /// The trees of `now`, if it is about `unit` and nothing else. The unit here
    /// may have more: a saved game that goes on there has no word of what was
    /// destroyed before.
    fn trees_of(&self, unit: usize, now: &UnitNow) -> Result<Vec<Range<usize>>, String> {
        let is_of_it = |object: &SceneObject| self.plan.unit_of.get(&object.id) == Some(&unit);
        let mut end = 0;
        let trees = now.trees.iter().map(|length| {
            let start = end;
            end = start + length;
            start..end
        });
        let trees = trees.collect();
        let is_right = end == now.file.objects.len() && now.file.objects.iter().all(is_of_it);
        is_right
            .then_some(trees)
            .ok_or_else(|| "its objects are others in the level here".to_owned())
    }

    /// Put `unit` into the world anew.
    fn replace(&mut self, world: &mut World, cell: usize, unit: usize, members: &[SceneObject]) {
        let here = members.iter();
        let here: Vec<Entity> = here.filter_map(|it| world.entity_for(&it.id)).collect();
        despawn(world, &here);
        let was = std::mem::replace(&mut self.units[unit], Presence::Out);
        if !self.bring(world, cell, unit) {
            return;
        }
        self.units[unit] = was;
        if was == Presence::Waits {
            self.leave_when_free(world, cell, unit);
        }
    }
}

/// Make the objects `members` of a unit in the world what `now` has. `false`,
/// and nothing is done, when they do not have the same objects and components.
fn change_in_place(world: &mut World, members: &[SceneObject], now: &SceneFile) -> bool {
    let records = persisted_components(&now.components);
    let mut there = Vec::with_capacity(now.objects.len());
    for object in &now.objects {
        let Some(entity) = world.entity_for(&object.id) else {
            return false;
        };
        let records = component_records_of(&records, object);
        let instances = attachments::instances(world, entity);
        let is_same_class = |(instance, record): (&Entity, &ComponentRecord)| {
            let meta = attachments::meta(world, *instance);
            meta.is_some_and(|meta| meta.class_name == record.class_name)
        };
        if instances.len() != records.len() || !instances.iter().zip(&records).all(is_same_class) {
            return false;
        }
        there.push((object, entity, instances, records));
    }
    let kept: HashSet<&str> = now.objects.iter().map(|it| it.id.as_str()).collect();
    for gone in members.iter().filter(|it| !kept.contains(it.id.as_str())) {
        if let Some(entity) = world.entity_for(&gone.id) {
            world.despawn_tree(entity);
        }
    }
    let mut moved = Vec::new();
    for (object, entity, instances, records) in there {
        let to = TransformValue {
            position: object.world_position(),
            rotation: object.world_rotation(),
            scale: object.world_scale(),
        };
        if world.get::<Transform>(entity).map(|at| at.load()) != Some(to) {
            moved.push((entity, to));
        }
        describe(world, entity, object);
        for (instance, record) in instances.into_iter().zip(records) {
            give_value(world, instance, record);
        }
    }
    write_transforms(world, &moved);
    true
}

/// Give `entity` the name, visibility and props of `object`.
fn describe(world: &mut World, entity: Entity, object: &SceneObject) {
    let name = world.get::<Name>(entity);
    if name.is_some_and(|name| name.0 != object.name) {
        world.insert(entity, Name(object.name.clone()));
    }
    let shown = world.get::<Visibility>(entity);
    if shown.is_some_and(|it| it.visible != object.visible || it.locked != object.locked) {
        if let Some(mut shown) = world.get_mut::<Visibility>(entity) {
            shown.visible = object.visible;
            shown.locked = object.locked;
        }
    }
    let props = world.get::<RenderProps>(entity);
    if props.is_some_and(|it| it.props != object.props) {
        if let Some(mut props) = world.get_mut::<RenderProps>(entity) {
            props.props.clone_from(&object.props);
        }
    }
}

/// Give the component `instance` what `record`, of the same class, says.
fn give_value(world: &mut World, instance: Entity, record: ComponentRecord) {
    if attachments::is_enabled(world, instance) != record.enabled {
        attachments::set_enabled(world, instance, record.enabled);
    }
    if has_authored_value(world, instance, record.clone()) {
        return;
    }
    let record = record.into_instance();
    let written = match decode_record(&record) {
        Ok(Some(value)) => set_instance_value(world, instance, InstanceValue::Value(value))
            .map_err(|error| error.to_string()),
        // A class that this build does not have shows nothing here either.
        Ok(None) => Ok(()),
        Err(error) => Err(error),
    };
    if let Err(error) = written {
        tracing::warn!(
            class = record.class_name,
            "Not as it is on the server: {error}"
        );
    }
}
