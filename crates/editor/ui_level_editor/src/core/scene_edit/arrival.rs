//! The objects of closed regions on their way into the world, a step at a time:
//! a large region in one go would stop everybody who reads the world.

use engine_backend::scene::{SceneWorldExt as _, SiblingIndex};
use pulsar_scenedb::{Entity, World};

use super::level_io::{add_hydrated_object, PreparedLevel};
use super::{classes, components, split_files, ComponentInstance, ObjectId, SceneObjectData};

/// What was read of closed regions, partly in the world. Until
/// [`Self::have_opened`] the regions count as closed: a save would take what is
/// there for new objects, so there must be none before the end or
/// [`Self::take_back`].
pub(crate) struct Arriving {
    prepared: PreparedLevel,
    /// Each with its place among its siblings, parents before their children.
    objects: std::vec::IntoIter<(SceneObjectData, SiblingIndex)>,
    components: std::vec::IntoIter<(ObjectId, Vec<ComponentInstance>)>,
    is_synced: bool,
    /// Those that may be placed classes.
    to_rebuild: std::vec::IntoIter<ObjectId>,
    here: Vec<Entity>,
    steps: usize,
    done: usize,
}

impl Arriving {
    /// What of `prepared` is still closed in `world`. Another read may have opened
    /// a region of these since the files were read, and what that one brought may
    /// be edited or deleted by now. Looks at every object, and changes nothing.
    pub fn new(world: &World, mut prepared: PreparedLevel) -> Self {
        let closed = split_files::closed_objects(world);
        let is_new = |id: &ObjectId| closed.contains_key(id) && world.entity_for(id).is_none();
        let objects = std::mem::take(&mut prepared.objects).into_iter();
        let objects = objects.filter(|object| is_new(&object.id)).map(|object| {
            let place = closed.get(&object.id).map_or(0, |it| it.place);
            (object, SiblingIndex(place))
        });
        let objects: Vec<_> = objects.collect();
        let components = std::mem::take(&mut prepared.components).into_iter();
        let components: Vec<_> = components.filter(|(id, _)| is_new(id)).collect();
        prepared.object_ids.retain(is_new);
        Self {
            // One more for what is done once.
            steps: objects.len() + components.len() + prepared.object_ids.len() + 1,
            done: 0,
            here: Vec::with_capacity(objects.len()),
            objects: objects.into_iter(),
            components: components.into_iter(),
            is_synced: false,
            to_rebuild: prepared.object_ids.clone().into_iter(),
            prepared,
        }
    }

    /// Bring in one object, or what belongs to one. `false` when nothing is left
    /// to do.
    pub fn step(&mut self, world: &mut World) -> bool {
        self.done += 1;
        if let Some((object, place)) = self.objects.next() {
            let id = object.id.clone();
            let ahead = &self.prepared.ahead;
            ahead.during(|| add_hydrated_object(world, object));
            if let Some(entity) = world.entity_for(&id) {
                // Where it was among its siblings, not after them.
                world.insert(entity, place);
                self.here.push(entity);
            }
            return true;
        }
        if let Some((id, instances)) = self.components.next() {
            let ahead = &self.prepared.ahead;
            ahead.during(|| components::replace_components(world, &id, &instances));
            return true;
        }
        if !self.is_synced {
            self.is_synced = true;
            engine_backend::scene::frames::sync_spaces(world);
            engine_backend::scene::sublevel_display::sync_level_instances_deferred(world);
            return true;
        }
        let Some(id) = self.to_rebuild.next() else {
            return false;
        };
        if classes::class_instance(world, &id).is_some() && !self.prepared.rebuild(world, &id) {
            tracing::warn!(object = %id, "Its class is not in this project");
        }
        true
    }

    /// How much is done, from 0 to 1.
    pub fn progress(&self) -> f32 {
        self.done.min(self.steps) as f32 / self.steps as f32
    }

    /// All steps are done: the regions are open, and a save compares with the
    /// files as they were read.
    pub fn have_opened(self, world: &World) {
        let prepared = self.prepared;
        if let Some(files) = split_files::files_of(world) {
            split_files::know_read(&files, prepared.from);
        }
        split_files::regions_opened(world, &prepared.closed.regions, &prepared.object_ids);
    }

    /// Take out again what is in the world. The regions are as closed as before.
    pub fn take_back(&self, world: &mut World) {
        for entity in &self.here {
            // Its parent took it along, or another level has cleared the world.
            if world.is_alive(*entity) {
                world.despawn_tree(*entity);
            }
        }
    }
}
