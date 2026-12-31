//! Scripts of objects that leave the world for a while (level streaming).
//!
//! The host asks [`ScriptDriver::may_be_put_away`] right after a script
//! phase, when the events delivered to the scripts have run. It then calls
//! [`ScriptDriver::put_away`] and despawns the object: `end_play`, `EndPlay`
//! and `EntityDestroyed` do not happen. When it has put the object into the
//! world again, it hands the script back with [`ScriptDriver::expect_back`],
//! and the next script phase starts it without `begin_play` and runs its
//! `on_return`. Events sent while it was away are not delivered to it.

use engine_backend::scene::SceneWorldExt;
use pulsar_scenedb::{Entity, World};
use pulsar_script_runtime::{AwayState, EntityName, SavedState, StaysLoaded};

use super::{DriverReport, ScriptDriver};

/// The script of an object that is away.
#[derive(Clone, Debug)]
pub struct AwayScript {
    instance: String,
    state: AwayState,
    /// Script time when it left.
    left_at: f64,
    /// Whether a saved game keeps it, which only its object can tell.
    pub(super) is_saved: bool,
}

impl AwayScript {
    /// The instance id and variables as a saved game holds them.
    pub fn saved(&self) -> (&str, &SavedState) {
        (&self.instance, self.state.saved())
    }
}

/// What an entity a script holds is found again by.
fn name_in(world: &World) -> impl Fn(Entity) -> EntityName + '_ {
    |entity| {
        if !world.is_alive(entity) {
            return EntityName::Nothing;
        }
        match world.stable_id_of(entity) {
            Some(id) => EntityName::Named(id.to_owned()),
            None => EntityName::NotSaved,
        }
    }
}

impl ScriptDriver {
    /// Whether the script on `entity` can leave with it and lose nothing.
    /// Says nothing about who else holds the object.
    pub fn may_be_put_away(&self, world: &World, entity: Entity) -> Result<(), StaysLoaded> {
        let instance = self.instance_of(entity).ok_or(StaysLoaded::NotRunning)?;
        if let Some(events) = &self.events {
            if events.has_pending_call(instance) {
                return Err(StaysLoaded::HandlerDue);
            }
            if !events.bridge().saved_timers(entity).is_empty() {
                return Err(StaysLoaded::Timer);
            }
        }
        self.runtime.may_be_put_away(instance, &name_in(world))
    }

    /// Take the script of `entity` away without ending it. The caller
    /// despawns the object next.
    pub fn put_away(&mut self, world: &World, entity: Entity) -> Result<AwayScript, StaysLoaded> {
        self.may_be_put_away(world, entity)?;
        let instance = self.instance_of(entity).ok_or(StaysLoaded::NotRunning)?;
        let instance = instance.to_owned();
        let state = self.runtime.put_away(&instance, &name_in(world))?;
        if let Some(events) = self.events.as_mut() {
            events.unsubscribe(&instance);
        }
        // The lifecycle's `end_play` of the despawn then finds nothing to stop.
        self.tracked.remove(&entity);
        self.by_instance.remove(&instance);
        Ok(AwayScript {
            instance,
            state,
            left_at: self.runtime.time(),
            is_saved: pulsar_class::save_rule::is_saved(world, entity),
        })
    }

    /// `entity` is the object of `away`, in the world again: its script goes
    /// on when it starts, in the next script phase.
    pub fn expect_back(&mut self, entity: Entity, away: AwayScript) {
        self.coming_back.insert(entity, away);
    }

    /// If `instance`, just spawned on `entity`, is one that was away, give it
    /// what it left with. `false`: it begins like any other.
    pub(super) fn go_on(
        &mut self,
        world: &World,
        entity: Entity,
        instance: &str,
        report: &mut DriverReport,
    ) -> bool {
        let Some(away) = self.coming_back.remove(&entity) else {
            return false;
        };
        // An object that is not there any more is nothing, not an error.
        let entity_for = |id: &str| Some(world.entity_for(id).unwrap_or(Entity::DANGLING));
        let restored = if away.instance == instance {
            self.runtime
                .come_back(instance, &away.state, &entity_for)
                .map_err(|error| error.to_string())
        } else {
            Err(format!("it was `{}`", away.instance))
        };
        match restored {
            Ok(restored) => {
                for (variable, reason) in restored.unreadable {
                    tracing::warn!(script = %instance, %variable, "Variable not restored: {reason}");
                }
                let seconds = (self.runtime.time() - away.left_at).max(0.0);
                self.returns_due.push((instance.to_owned(), seconds));
                true
            }
            Err(reason) => {
                let message = format!("script instance '{instance}' starts over: {reason}");
                tracing::warn!("{message}");
                report.failures.push(message);
                false
            }
        }
    }

    pub(super) fn run_returns(&mut self, world: &mut World, report: &mut DriverReport) {
        for (instance, seconds) in std::mem::take(&mut self.returns_due) {
            if let Err(error) = self.runtime.on_return(&instance, seconds, world) {
                tracing::warn!("{error}");
                report.script_errors.push(error);
            }
        }
    }
}
