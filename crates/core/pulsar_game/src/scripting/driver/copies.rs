//! What stands just across the edge of this server's zone: copies of other
//! zones' objects ([`Copied`]), so that scripts here find them, bodies meet
//! them, and rays hit them.
//!
//! A copy is made of what the object was when it came near, whole, and follows
//! where it goes and what it says of itself. Its scripts do not run here: they
//! hold the variables, for others to read. An event of it that runs on the
//! server is run where the object is ([`crate::scripting::remote`]).

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use engine_backend::scene::{PreparedLevelFile, SceneWorldExt};
use pulsar_class::replication::Copied;
use pulsar_scene_model::motion::Mirrored;
use pulsar_scene_model::Transform;
use pulsar_scenedb::{Entity, World};

use super::{DriverReport, ScriptDriver};
use crate::save::capture::Savable;
use crate::save::encode::encode_player;
use crate::save::format::SaveData;
use crate::save::restore::{patch_level, Restore};

impl ScriptDriver {
    /// `objects`, a tree of the world, as another zone needs them for copies.
    pub(crate) fn capture_for_copies(&self, world: &World, objects: &HashSet<Entity>) -> SaveData {
        let savable = Savable::new(world, HashSet::new());
        let mut save = encode_player(&self.capture_of(world, &savable, objects), &self.registry);
        // A copy shows the object: what its script waits for runs where the
        // object is.
        save.scripts
            .values_mut()
            .for_each(|state| state.latent = None);
        save
    }

    /// Whether the scripts of `objects` are there: those of what just came are
    /// not, and nothing says yet what they hold.
    pub(crate) fn have_scripts(&self, world: &World, objects: &[Entity]) -> bool {
        objects.iter().all(|object| {
            pulsar_class::world::class_instance_of(world, *object).is_none()
                || self.tracked.contains_key(object)
        })
    }

    /// Put copies of what `save` has into the world. `false`: it could not be
    /// done, and nothing of it is there.
    pub(crate) fn put_copies(&mut self, world: &mut World, save: SaveData) -> bool {
        profiling::profile_scope!("Script::put_copies");
        self.drop_copies(world, save.objects.keys());
        let mut objects = PreparedLevelFile::empty(&self.registry);
        patch_level(&mut objects, &save);
        let added = objects.add_to(world);
        if let Err(error) = &added {
            tracing::error!("What is across the edge is not seen here: {error}");
        }
        let save = Arc::new(save);
        if added.is_ok() {
            Restore::begin(world, Arc::clone(&save), false).step(world, Duration::MAX);
        }
        for id in save.objects.keys() {
            let Some(entity) = world.entity_for(id) else {
                continue;
            };
            if added.is_err() {
                world.despawn_tree(entity);
                continue;
            }
            // Before its script starts.
            world.insert(entity, Copied);
            if world.get::<Transform>(entity).is_some() {
                world.insert(entity, Mirrored::default());
            }
            self.mirror_copy(entity);
        }
        if added.is_ok() && !save.scripts.is_empty() {
            self.copied.push(save);
        }
        added.is_ok()
    }

    /// Take the copies with these ids out of the world, each with all it is
    /// part of.
    pub(crate) fn drop_copies<'i>(
        &mut self,
        world: &mut World,
        ids: impl Iterator<Item = &'i String>,
    ) {
        for id in ids {
            let copy = world.entity_for(id).filter(|it| is_copied(world, *it));
            // A script here may have put it under what is no copy, which stays.
            let parents = std::iter::successors(copy, |object| {
                let parent = world.parent_of(*object);
                parent.filter(|parent| is_copied(world, *parent))
            });
            if let Some(root) = parents.last() {
                self.drop_copy(world, root);
            }
        }
    }

    /// Take the copy `root` and what is under it out of the world.
    pub(crate) fn drop_copy(&mut self, world: &mut World, root: Entity) {
        if !world.is_alive(root) {
            return;
        }
        self.unmirror_copy(root);
        for object in world.descendants_of(Some(root)) {
            self.unmirror_copy(object);
        }
        self.take_out(world, root, &mut DriverReport::default());
    }

    /// Give the copies whose scripts are there their variables.
    pub(super) fn restore_copied(&mut self, world: &World) {
        for save in std::mem::take(&mut self.copied) {
            let waits = save.objects.keys().any(|id| {
                world.entity_for(id).is_some_and(|entity| {
                    is_copied(world, entity)
                        && pulsar_class::world::class_instance_of(world, entity).is_some()
                        && !self.tracked.contains_key(&entity)
                })
            });
            if waits {
                self.copied.push(save);
            } else {
                self.restore_scripts(world, &save);
            }
        }
    }
}

pub(super) fn is_copied(world: &World, object: Entity) -> bool {
    world.get::<Copied>(object).is_some()
}
