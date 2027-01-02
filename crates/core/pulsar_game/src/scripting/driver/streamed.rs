//! The scripts of a streaming level's objects, while those are out of the world
//! ([`LevelScripts`]).
//!
//! An object leaves only when its script can go and lose nothing (`away`), and
//! when nobody needs it: no player has it and no other script holds something of
//! it. The scripts of a unit go together or not at all. They are kept here by the
//! stable id of their object, until that comes back, is destroyed or the level
//! ends, which runs no `end_play` for them.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use engine_backend::scene::level_streaming::LevelScripts;
use engine_backend::scene::{attachments, SceneWorldExt};
use pulsar_scenedb::{Entity, World};
use pulsar_script_vm::Value;

use super::{PlayerSpawn, ScriptDriver};
use crate::save::capture::Capture;

/// How often scripts hold each entity.
type Holds = HashMap<Entity, usize>;

fn hold(holds: &mut Holds, entity: Entity) {
    *holds.entry(entity).or_default() += 1;
}

/// The scripts of `driver`, for the streaming of its level.
pub(crate) struct StreamedScripts {
    driver: Option<Arc<Mutex<ScriptDriver>>>,
    /// What all scripts hold, asked once in a step.
    holds: Option<Holds>,
}

impl StreamedScripts {
    pub(crate) fn new(driver: Option<Arc<Mutex<ScriptDriver>>>) -> Self {
        Self {
            driver,
            holds: None,
        }
    }

    fn driver(&self) -> Option<MutexGuard<'_, ScriptDriver>> {
        let driver = self.driver.as_ref()?.lock();
        Some(driver.unwrap_or_else(|poisoned| poisoned.into_inner()))
    }
}

impl LevelScripts for StreamedScripts {
    fn look_anew(&mut self) {
        self.holds = None;
    }

    fn may_leave(
        &mut self,
        world: &World,
        objects: &[Entity],
        streams: &dyn Fn(Entity) -> bool,
        anyway: bool,
    ) -> bool {
        let mut holds = self.holds.take();
        let may_leave = self.driver().is_none_or(|driver| {
            driver.may_all_go(world, objects, streams)
                && (anyway || {
                    let holds = holds.get_or_insert_with(|| driver.all_holds());
                    !driver.is_held_by_others(world, objects, holds)
                })
        });
        self.holds = holds;
        may_leave
    }

    fn leave(&mut self, world: &World, objects: &[Entity]) {
        if let Some(mut driver) = self.driver() {
            driver.put_all_away(world, objects);
        }
    }

    fn are_there(&mut self, world: &World, objects: &[Entity]) {
        if let Some(mut driver) = self.driver() {
            driver.expect_all_back(world, objects);
        }
    }

    fn forget(&mut self, ids: &HashSet<String>) {
        if let Some(mut driver) = self.driver() {
            driver.away.retain(|id, _| !ids.contains(id));
        }
    }
}

/// The object `entity` is, or is a component of.
fn object_of(world: &World, entity: Entity) -> Entity {
    attachments::owner_of(world, entity).unwrap_or(entity)
}

/// Visit every entity that `value` refers to. A native value that may hold one
/// keeps its script loaded.
fn each_entity(value: &Value, visit: &mut dyn FnMut(Entity)) {
    match value {
        Value::Entity(entity) => visit(*entity),
        Value::Component(component) => visit(component.entity),
        Value::List(items) => items.iter().for_each(|item| each_entity(item, visit)),
        Value::Tuple(items) => items.iter().for_each(|item| each_entity(item, visit)),
        Value::Map(entries) => entries.values().for_each(|item| each_entity(item, visit)),
        _ => {}
    }
}

impl ScriptDriver {
    /// Whether each script on `objects` can be put away, and none of it is a
    /// player's or refers to an object that may be out when it comes back.
    fn may_all_go(
        &self,
        world: &World,
        objects: &[Entity],
        streams: &dyn Fn(Entity) -> bool,
    ) -> bool {
        // A player's machine leaves its copy as the server's messages find it,
        // and a zone does not hand on what is away. A server that has all of
        // its level loses nothing: nobody is told of an object that players do
        // not share, and what they share stays in the world.
        let stays = !self.authority || self.zone.is_some();
        if stays || objects.iter().any(|object| self.is_played(world, *object)) {
            return false;
        }
        objects.iter().all(|object| {
            let Some(holder) = pulsar_class::world::class_instance_entity(world, *object) else {
                return true;
            };
            match self.tracked.get(object).map(|it| it.instance.as_deref()) {
                // It did not begin yet, or never does.
                None => !attachments::is_enabled(world, holder),
                // Its class has no script.
                Some(None) => true,
                Some(Some(script)) => {
                    let mut stays = false;
                    self.each_held_by(script, &mut |held| {
                        let held = object_of(world, held);
                        stays |= world.is_alive(held) && !objects.contains(&held) && streams(held);
                    });
                    !stays && self.may_be_put_away(world, *object).is_ok()
                }
            }
        })
    }

    /// Whether `object` is, or is under, what a player controls or what the
    /// level's roles are played by.
    fn is_played(&self, world: &World, object: Entity) -> bool {
        let mut above = std::iter::successors(Some(object), |object| world.parent_of(*object));
        self.role_over(world, object).is_some()
            || above.any(|it| {
                self.possessed_pawn() == Some(it) || world.get::<PlayerSpawn>(it).is_some()
            })
    }

    fn each_held_by(&self, script: &str, visit: &mut dyn FnMut(Entity)) {
        let variables = self.runtime.variables(script);
        variables.for_each(|(_, value)| each_entity(value, visit));
    }

    fn all_holds(&self) -> Holds {
        profiling::profile_scope!("Script::all_holds");
        let mut holds = Holds::new();
        self.runtime
            .each_entity_held(&mut |entity| hold(&mut holds, entity));
        holds
    }

    /// Whether a script holds something of `objects` that is on none of them.
    /// `holds`: what all scripts hold.
    fn is_held_by_others(&self, world: &World, objects: &[Entity], holds: &Holds) -> bool {
        let mut own = Holds::new();
        for script in objects.iter().filter_map(|it| self.instance_of(*it)) {
            self.each_held_by(script, &mut |entity| hold(&mut own, entity));
        }
        let by_others = |entity: &Entity| holds.get(entity) > own.get(entity);
        objects.iter().any(|object| {
            by_others(object) || attachments::instances(world, *object).iter().any(by_others)
        })
    }

    fn put_all_away(&mut self, world: &World, objects: &[Entity]) {
        for object in objects {
            let Some(id) = world.stable_id_of(*object) else {
                continue;
            };
            if self.instance_of(*object).is_none() {
                continue;
            }
            match self.put_away(world, *object) {
                Ok(away) => drop(self.away.insert(id.to_owned(), away)),
                // It was asked just before.
                Err(reason) => {
                    tracing::error!(object = %id, "Its script ends as it leaves: {reason}");
                }
            }
        }
    }

    fn expect_all_back(&mut self, world: &World, objects: &[Entity]) {
        if self.away.is_empty() {
            return;
        }
        for object in objects {
            let id = world.stable_id_of(*object);
            if let Some(away) = id.and_then(|id| self.away.remove(id)) {
                self.expect_back(*object, away);
            }
        }
    }

    /// The scripts that do not run because their objects are out, or came in and
    /// start in the next frame, as they are to go on.
    pub(super) fn capture_away(&self, capture: &mut Capture) {
        let away = self.away.values().chain(self.coming_back.values());
        let away = away.filter(|script| script.is_saved);
        let away = away.map(|script| script.saved());
        let away = away.map(|(id, state)| (id.to_owned(), state.clone()));
        capture.scripts_out.extend(away);
    }

    /// The level is over: what is away does not come back, and does not end.
    pub(super) fn forget_away(&mut self) {
        self.away.clear();
        self.coming_back.clear();
        self.arriving.clear();
    }
}
