//! Objects of classes that leave the world with their scripts
//! ([`pulsar_class::streaming_rule`]).
//!
//! Their components are kept like those of any other object ([`super::changed`]).
//! What their scripts know is with whoever runs those ([`LevelScripts`]): it
//! says whether they can go, takes them away just before their objects leave,
//! and gives them back when all objects of their cell are there again.

use std::collections::HashSet;
use std::sync::Arc;

use pulsar_class::streaming_rule::leaves_when_far;
use pulsar_class::world::{is_class_root, BuiltFrom};
use pulsar_scenedb::{Entity, World};

use super::run::is_held;
use super::LevelStreaming;
use crate::scene::SceneWorldExt as _;

/// Whoever runs the scripts of the level's objects. `objects` are always whole
/// units: what comes and goes together.
pub trait LevelScripts: Send {
    /// What scripts hold may be another thing from here on: a new step begins.
    fn look_anew(&mut self);

    /// Whether all scripts on `objects` can go now and lose nothing.
    /// `streams` says which objects of the level leave the world too. With
    /// `anyway` it does not matter who else holds something of `objects`: their
    /// layer is off.
    fn may_leave(
        &mut self,
        world: &World,
        objects: &[Entity],
        streams: &dyn Fn(Entity) -> bool,
        anyway: bool,
    ) -> bool;

    /// `objects`, which [may leave](Self::may_leave), are taken out of the world
    /// next.
    fn leave(&mut self, world: &World, objects: &[Entity]);

    /// `objects` are in the world again with all their components, or for the
    /// first time.
    fn are_there(&mut self, world: &World, objects: &[Entity]);

    /// The objects with these ids do not come back as they left: play destroyed
    /// them, or what it did is forgotten.
    fn forget(&mut self, ids: &HashSet<String>);
}

impl LevelStreaming {
    /// `scripts` runs the scripts of objects of classes, which leave the world
    /// only with its word. Without this they stay.
    pub fn leave_with_scripts(&mut self, scripts: impl LevelScripts + 'static) {
        self.scripts = Some(Box::new(scripts));
    }

    /// Whether `objects`, a unit whose cell is out, have to stay for now: a
    /// script holds something of them, or one of their own cannot go. With
    /// `anyway` only the latter counts.
    pub(super) fn has_to_wait(&mut self, world: &World, objects: &[Entity], anyway: bool) -> bool {
        let mut classes = objects.iter().filter(|it| is_class_root(world, **it));
        let Some(first) = classes.next() else {
            return !anyway && is_held(&mut self.held, &mut self.held_now, world, objects);
        };
        let mut classes = std::iter::once(first).chain(classes);
        // Play may have changed its mind about one.
        let all_leave = classes.all(|it| leaves_when_far(world, *it));
        let unit_of = &self.plan.unit_of;
        let streams = |object: Entity| {
            let id = world.stable_id_of(object);
            id.is_some_and(|id| unit_of.contains_key(id))
        };
        let scripts = self.scripts.as_mut().filter(|_| all_leave);
        !scripts.is_some_and(|scripts| scripts.may_leave(world, objects, &streams, anyway))
    }

    /// The scripts of `objects`, if there are any, go: their unit is about to
    /// leave the world.
    pub(super) fn put_scripts_away(&mut self, world: &World, objects: &[Entity]) {
        let Some(scripts) = &mut self.scripts else {
            return;
        };
        if objects.iter().any(|object| is_class_root(world, *object)) {
            scripts.leave(world, objects);
        }
    }

    /// `objects` came in with all their components.
    pub(super) fn begin_scripts(&mut self, world: &mut World, objects: &[Entity]) {
        if self.plan.classes.is_empty() {
            return;
        }
        for object in objects {
            // As a load that expands a class leaves it.
            let id = world.stable_id_of(*object);
            let class = id.and_then(|id| self.plan.classes.get(id));
            if let Some(class) = class.map(Arc::clone) {
                world.insert(*object, BuiltFrom(class));
            }
        }
        if let Some(scripts) = &mut self.scripts {
            scripts.are_there(world, objects);
        }
    }

    pub(super) fn forget_scripts(&mut self, ids: &HashSet<String>) {
        if let Some(scripts) = &mut self.scripts {
            scripts.forget(ids);
        }
    }
}
