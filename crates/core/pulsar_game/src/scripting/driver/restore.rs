//! The scripts' part of a saved game: their variables, out and back.
//!
//! A level loaded from a save starts like any level, so its scripts run
//! `begin_play`, which sets a new game up. The saved values are therefore put
//! back twice in the first script frame: before `begin_play`, so it sees the
//! game it belongs to, and after it, so it does not undo the save. What
//! `begin_play` asked to spawn is dropped, because the save has it already.

use std::sync::Arc;
use std::time::Duration;

use engine_backend::scene::SceneWorldExt;
use pulsar_class::save_rule;
use pulsar_events::builtin::GameLoaded;
use pulsar_scenedb::{Entity, World};

use super::world_commands::discard_commands;
use super::ScriptDriver;
use crate::save::capture::{Capture, Referred, Savable};
use crate::save::format::SaveData;
use crate::save::restore::Restore;
use crate::scripting::commands::{queue, CommandScope, WorldCommand};

/// A level that comes back as it was, in the world, and whose scripts have
/// not begun.
pub(super) struct SavedLevel {
    /// The slot of the saved game; `None`: a level the player left earlier.
    slot: Option<String>,
    save: Arc<SaveData>,
}

impl ScriptDriver {
    /// The level about to begin ([`Self::begin_level`]) was played before, up
    /// to `save`: restore its scripts when they start. `slot`: the saved game
    /// it comes from.
    pub(crate) fn begin_saved_level(&mut self, slot: Option<String>, save: Arc<SaveData>) {
        let players = save.players.iter();
        self.records = players
            .map(|(identity, player)| (identity.clone(), Arc::new(player.clone())))
            .collect();
        self.spawn_serial = self.spawn_serial.max(save.spawn_serial);
        self.saved_level = Some(SavedLevel { slot, save });
    }

    /// The variables of every script a save holds: those of the objects
    /// `savable` lets through, and of a saved game the game instance's and the
    /// global scripts'.
    pub(crate) fn capture_scripts(&self, world: &World, savable: &Savable, capture: &mut Capture) {
        // They go on when a level is left.
        let session = !savable.is_leaving();
        let bound = self
            .bound_instances()
            .into_iter()
            .filter(|(entity, _)| savable.is(*entity) || (session && savable.is_session(*entity)))
            .map(|(_, id)| id);
        let globals = self.globals.iter().filter(|_| session).cloned();
        // A player who is not there when the game is loaded may come back.
        let kept =
            |entity| savable.is(entity) || savable.is_session(entity) || savable.is_players(entity);
        self.capture_variables(world, bound.chain(globals), &kept, capture);
        capture.spawn_serial = self.spawn_serial;
    }

    /// The variables of the scripts `ids`. `kept`: whether an object they
    /// refer to can be found again.
    pub(super) fn capture_variables(
        &self,
        world: &World,
        ids: impl Iterator<Item = String>,
        kept: &dyn Fn(Entity) -> bool,
        capture: &mut Capture,
    ) {
        for id in ids {
            let Some(state) = self.runtime.capture_state(&id) else {
                continue;
            };
            state.each_entity(&mut |entity| {
                if capture.referred.contains_key(&entity) || !world.is_alive(entity) {
                    return;
                }
                capture.referred.insert(
                    entity,
                    Referred {
                        // An entity that is no object (a component's) has no
                        // name to find it by, and is not kept.
                        id: world.stable_id_of(entity).unwrap_or_default().to_owned(),
                        kept: kept(entity),
                    },
                );
            });
            capture.scripts.push((id, state));
        }
    }

    /// Put the saved variables into the scripts that begin.
    pub(super) fn restore_variables(&mut self, world: &World) {
        if let Some(saved) = &self.saved_level {
            let save = Arc::clone(&saved.save);
            self.restore_scripts(world, &save);
        }
        self.restore_returning(world);
        self.restore_copied(world);
    }

    pub(super) fn restore_scripts(&mut self, world: &World, save: &SaveData) {
        profiling::profile_scope!("Script::restore_variables");
        // An object that is not there any more is nothing, not an error.
        let entity_for =
            |id: &str| -> Option<Entity> { Some(world.entity_for(id).unwrap_or(Entity::DANGLING)) };
        for (id, state) in &save.scripts {
            if self.runtime.class_of(id).is_none() {
                continue;
            }
            match self.runtime.restore_state_with(id, state, &entity_for) {
                Ok(report) => {
                    for (variable, reason) in &report.unreadable {
                        tracing::warn!(script = %id, %variable, "Saved variable not restored: {reason}");
                    }
                }
                Err(error) => tracing::warn!("Saved script variables not restored: {error}"),
            }
        }
    }

    /// The scripts of the saved level began: put back what `begin_play`
    /// changed, drop what it spawned, and say of a saved game that it is loaded.
    pub(super) fn finish_restore(&mut self, world: &mut World, scope: &mut CommandScope) {
        let Some(SavedLevel { slot, save }) = self.saved_level.take() else {
            return;
        };
        self.restore_again(world, scope, &save, &|_, _| true);
        if let Some(slot) = slot {
            self.publish(
                pulsar_events::gamma::Channel::Global,
                GameLoaded {
                    slot,
                    error: String::new(),
                },
            );
        }
    }

    /// Put `save` back once more after `begin_play`, and drop the spawns it
    /// has the objects of, of those that `whose` says count.
    pub(super) fn restore_again(
        &mut self,
        world: &mut World,
        scope: &mut CommandScope,
        save: &Arc<SaveData>,
        whose: &dyn Fn(&World, &WorldCommand) -> bool,
    ) {
        profiling::profile_scope!("Script::finish_restore");
        self.restore_scripts(world, save);
        Restore::begin(world, Arc::clone(save), true).step(world, Duration::MAX);
        let (dropped, kept): (Vec<_>, Vec<_>) = scope.take().into_iter().partition(|command| {
            whose(world, command) && self.save_has_spawn(world, save, command)
        });
        if !dropped.is_empty() {
            tracing::info!(
                spawns = dropped.len(),
                "Spawns of begin_play dropped: the save has their objects"
            );
            discard_commands(world, dropped);
        }
        for command in kept {
            queue(command);
        }
    }

    /// Whether `command` spawns what a save would have kept, and so brought
    /// back already.
    fn save_has_spawn(&mut self, world: &World, save: &SaveData, command: &WorldCommand) -> bool {
        let WorldCommand::Spawn {
            entity,
            class,
            parent,
            by,
            ..
        } = command
        else {
            return false;
        };
        // A role the save does not have starts new, with all it spawns.
        if [Some(*entity), *parent, *by]
            .into_iter()
            .flatten()
            .any(|object| self.is_of_new_role(world, save, object))
        {
            return false;
        }
        let Some(entry) = self.resolve_class_ref(class) else {
            return false;
        };
        let class_rule = entry
            .load_definition()
            .ok()
            .and_then(|def| save_rule::class_rule(&def));
        class_rule.unwrap_or_else(|| match parent {
            Some(parent) => save_rule::is_saved(world, *parent),
            None => save_rule::SAVED_BY_DEFAULT,
        })
    }

    /// Whether `object` is a role's object that `save` does not have, or under
    /// one.
    fn is_of_new_role(&self, world: &World, save: &SaveData, object: Entity) -> bool {
        self.role_over(world, object).is_some_and(|(_, role)| {
            world
                .stable_id_of(role)
                .is_none_or(|id| !save.objects.contains_key(id))
        })
    }
}
