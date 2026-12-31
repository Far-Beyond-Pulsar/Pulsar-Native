//! The scripts' part of a saved game: their variables, out and back.
//!
//! A level loaded from a save starts like any level, so its scripts run
//! `begin_play`, which sets a new game up. The saved values are therefore put
//! back twice in the first script frame: before `begin_play`, so it sees the
//! game it belongs to, and after it, so it does not undo the save. What
//! `begin_play` asked to spawn is dropped, because the save has it already.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use engine_backend::scene::{frames, SceneWorldExt, Transform};
use pulsar_class::save_rule;
use pulsar_events::builtin::GameLoaded;
use pulsar_scenedb::{Entity, World};
use pulsar_traits::builtin::GAME_MODE_ROLE;
use pulsar_world_registry::pulsar_scene_model::attachments;

use super::world_commands::discard_commands;
use super::ScriptDriver;
use crate::save::capture::{Capture, Referred, ReferredPart, Savable};
use crate::save::format::{RulesState, SaveData, TransformState};
use crate::save::report::note;
use crate::save::restore::Restore;
use crate::scripting::commands::{queue, CommandScope, WorldCommand};
use crate::scripting::driver::match_state::MatchClock;

/// The steps a kept world's match clock is written in, seconds.
pub(crate) const KEPT_CLOCK_STEP: f64 = 10.0;

/// A level that comes back as it was, in the world, and whose scripts have
/// not begun.
pub(super) struct SavedLevel {
    /// The slot of the saved game; `None`: a level the player left earlier.
    slot: Option<String>,
    save: Arc<SaveData>,
}

/// `save` with its objects where they are in `world`.
fn as_it_stands(world: &World, save: &SaveData) -> SaveData {
    let mut save = SaveData::clone(save);
    for (id, state) in &mut save.objects {
        if state.transform.is_none() {
            continue;
        }
        let object = world.entity_for(id);
        let transform = object.and_then(|object| world.get::<Transform>(object));
        let stands = transform.and_then(|it| TransformState::of(&it.load()));
        state.transform = stands.or(state.transform);
    }
    save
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
        self.capture_away(capture);
        capture.spawn_serial = self.spawn_serial;
        capture.rules = self.rules_state(world);
    }

    /// Every entity the scripts refer to, in variables and in calls that wait.
    pub(crate) fn held_entities(&self, world: &World) -> HashSet<Entity> {
        profiling::profile_scope!("Script::held_entities");
        let mut held = HashSet::new();
        self.runtime.each_entity_held(&mut |entity| {
            if world.is_alive(entity) {
                held.insert(entity);
            }
        });
        held
    }

    /// The checkpoint and the match as they stand; `None` while nothing of
    /// them was set.
    pub(crate) fn rules_state(&self, world: &World) -> Option<RulesState> {
        let clock = self
            .role_entity(GAME_MODE_ROLE)
            .and_then(|mode| world.get::<MatchClock>(mode).cloned());
        let state = RulesState {
            checkpoint: self.spawn_point,
            own_checkpoint: self
                .player_spawn_points
                .get(&self.local_player_id())
                .copied(),
            match_seconds: clock
                .as_ref()
                .map(|clock| clock.elapsed(self.runtime.time())),
            phase: clock.as_ref().map(|clock| clock.phase.clone()),
            phase_seconds: clock.map(|clock| clock.phase_elapsed(self.runtime.time())),
            won: self.match_result,
        };
        (state != RulesState::default()).then_some(state)
    }

    /// [`rules_state`](Self::rules_state) for a server that keeps its world
    /// as it is played: the clock in steps of [`KEPT_CLOCK_STEP`], so that a
    /// match where nothing happens is not written again every time.
    pub(super) fn kept_rules_state(&self, world: &World) -> Option<RulesState> {
        let mut rules = self.rules_state(world)?;
        let steps = |seconds: f64| (seconds / KEPT_CLOCK_STEP).floor() * KEPT_CLOCK_STEP;
        rules.match_seconds = rules.match_seconds.map(steps);
        rules.phase_seconds = rules.phase_seconds.map(steps);
        Some(rules)
    }

    /// Set the checkpoint and the match as `rules` has them. Nothing is
    /// announced: `MatchEnded` was heard when the match ended.
    pub(crate) fn restore_rules(&mut self, world: &mut World, rules: &RulesState) {
        self.spawn_point = rules.checkpoint;
        let me = self.local_player_id();
        match rules.own_checkpoint {
            Some(at) => self.player_spawn_points.insert(me, at),
            None => self.player_spawn_points.remove(&me),
        };
        self.match_result = rules.won;
        let (Some(seconds), Some(mode)) = (rules.match_seconds, self.role_entity(GAME_MODE_ROLE))
        else {
            return;
        };
        if world.is_alive(mode) {
            world.insert(
                mode,
                MatchClock::resumed(self.runtime.time(), seconds, rules.won)
                    .in_phase(rules.phase.as_deref(), rules.phase_seconds),
            );
        }
    }

    /// [`restore_rules`](Self::restore_rules) of the level that comes back.
    pub(super) fn restore_saved_rules(&mut self, world: &mut World) {
        if let Some(rules) = self.saved_level.as_ref().and_then(|s| s.save.rules.clone()) {
            self.restore_rules(world, &rules);
        }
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
            let Some(mut state) = self.runtime.capture_state(&id) else {
                continue;
            };
            if let (Some(events), Some(&entity)) = (&self.events, self.by_instance.get(&id)) {
                state.set_event_timers(events.bridge().saved_timers(entity));
            }
            state.each_entity(&mut |entity| {
                if capture.referred.contains_key(&entity) || !world.is_alive(entity) {
                    return;
                }
                // A component reference can be about one instance: it is found
                // again on the object it is on.
                let (object, part) = match referred_part(world, entity) {
                    Some((owner, part)) => (owner, Some(part)),
                    None => (entity, None),
                };
                capture.referred.insert(
                    entity,
                    Referred {
                        // Without a stable id there is no name to find it by,
                        // and it is not kept.
                        id: world.stable_id_of(object).unwrap_or_default().to_owned(),
                        kept: kept(object),
                        part,
                    },
                );
            });
            capture.scripts.push((id, state));
        }
    }

    /// Put the saved variables into the scripts that begin.
    pub(super) fn restore_variables(&mut self, world: &World) {
        if let Some(saved) = &mut self.saved_level {
            let has_frames = saved.save.frames.as_ref();
            if has_frames.is_some_and(|frames| !frames.poses.is_empty()) {
                // A planet went on since the level was there, and what is loose on
                // it with it: that is not for `begin_play` to undo.
                saved.save = Arc::new(as_it_stands(world, &saved.save));
            }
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
        let part_for = |object: Entity, class: &str, slot: Option<&str>, nth: usize| -> Entity {
            find_part(world, object, class, slot, nth).unwrap_or(Entity::DANGLING)
        };
        let mut problems = Vec::new();
        for (id, state) in &save.scripts {
            if self.runtime.class_of(id).is_none() {
                continue;
            }
            if let (Some(latent), Some(events)) = (&state.latent, &self.events) {
                if let Some(&entity) = self.by_instance.get(id) {
                    events.bridge().restore_timers(entity, &latent.event_timers);
                }
            }
            match self
                .runtime
                .restore_state_in(id, state, &entity_for, &part_for)
            {
                Ok(report) => {
                    for (variable, reason) in &report.unreadable {
                        tracing::warn!(script = %id, %variable, "Saved variable not restored: {reason}");
                        problems.push(format!("script {id}, its variable {variable}: {reason}"));
                    }
                }
                Err(error) => {
                    tracing::warn!("Saved script variables not restored: {error}");
                    problems.push(format!("script {id}, its variables: {error}"));
                }
            }
        }
        // It is done before `begin_play` and after it.
        for problem in problems {
            if !self.not_restored.contains(&problem) {
                note(&mut self.not_restored, problem);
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
        for problem in frames::put_back_again(world) {
            tracing::warn!("{problem}");
        }
        if let Some(rules) = save.rules.clone() {
            // `begin_play` set the game up as new: its match and checkpoint
            // give way to the saved ones.
            self.restore_rules(world, &rules);
            let me = self.local_player_id();
            for command in scope.take() {
                let overruled = match command {
                    WorldCommand::SetSpawnPoint { .. } => rules.checkpoint.is_some(),
                    WorldCommand::SetMatchPhase { .. } => rules.phase.is_some(),
                    WorldCommand::SetPlayerSpawnPoint { player, .. } => {
                        player == me && rules.own_checkpoint.is_some()
                    }
                    _ => false,
                };
                if !overruled {
                    queue(command);
                }
            }
        }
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
        let class_rule = self
            .definition(&entry)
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

/// The object and the place on it of `entity`, when it is a component instance.
fn referred_part(world: &World, entity: Entity) -> Option<(Entity, ReferredPart)> {
    let owner = attachments::owner_of(world, entity)?;
    let meta = attachments::meta(world, entity)?;
    let nth = attachments::instances(world, owner)
        .into_iter()
        .filter(|other| {
            attachments::meta(world, *other).is_some_and(|of| of.class_name == meta.class_name)
        })
        .position(|other| other == entity)?;
    let slot = meta.class_slot.as_ref().map(|slot| slot.slot_id.clone());
    Some((owner, ReferredPart { slot, nth }))
}

/// The instance of `class` on `object` that [`referred_part`] named.
fn find_part(
    world: &World,
    object: Entity,
    class: &str,
    slot: Option<&str>,
    nth: usize,
) -> Option<Entity> {
    let mut same = attachments::instances(world, object)
        .into_iter()
        .filter(|instance| {
            attachments::meta(world, *instance).is_some_and(|of| of.class_name == class)
        });
    match slot {
        Some(slot) => same.find(|instance| {
            attachments::meta(world, *instance)
                .and_then(|of| of.class_slot.as_ref())
                .is_some_and(|of| of.slot_id == slot)
        }),
        None => same.nth(nth),
    }
}
