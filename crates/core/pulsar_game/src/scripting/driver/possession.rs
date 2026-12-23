//! The players of a session: their controllers and characters, who controls
//! what, and players who join and leave a server. Entry points:
//! `admit_players`, `advance_possession`, `end_possession`.

use std::collections::{BTreeMap, BTreeSet};

use pulsar_class::replication::{self, PlayerId};
use pulsar_events::builtin::{PlayerJoined, PlayerLeft, PossessionChanged, RoleSpawned};
use pulsar_events::gamma::Channel;
use pulsar_scenedb::{Entity, World};
use pulsar_script_vm::Value;
use pulsar_traits::builtin::{
    GAME_MODE_ROLE, GAME_MODE_TRAIT_ID, GAME_STATE_ROLE, GAME_STATE_TRAIT_ID,
    PLAYER_CHARACTER_ROLE, PLAYER_CHARACTER_TRAIT_ID, PLAYER_CONTROLLER_ROLE,
    PLAYER_CONTROLLER_TRAIT_ID,
};
use pulsar_world_registry::pulsar_scene_model::attachments;

use super::player::PlayerSpawn;
use super::roles::LOCAL_PLAYER;
use super::{DriverReport, ScriptDriver};
use crate::scripting::traits::TraitCheck;

/// A player's character between being queued for spawn and running.
struct Pending {
    character: Entity,
    /// The player's controller entity, when the level has one.
    controller: Option<Entity>,
}

/// A player's controller in control of a pawn.
struct Possessed {
    controller: Option<Entity>,
    pawn: Entity,
    /// The component instances the plugins' session hooks attached to the
    /// pawn for the possession (the input plugin's mapping).
    attached: Vec<Entity>,
}

/// Who plays, and what they control.
#[derive(Default)]
pub(super) struct Players {
    /// The player at this machine, as the session numbers them.
    me: PlayerId,
    /// Players on other machines, in the order they came (a server's).
    remote: Vec<PlayerId>,
    /// Who of them should play (`seat_players`).
    seated: BTreeSet<PlayerId>,
    /// Those whose connection ended, and those of the frame before: scripts
    /// still hear who left.
    ended: Vec<PlayerId>,
    ended_before: Vec<PlayerId>,
    /// Characters that are spawned and do not run yet.
    pending: BTreeMap<PlayerId, Pending>,
    possessed: BTreeMap<PlayerId, Possessed>,
}

/// Stamps a component instance a possession attached to its pawn, so the next
/// session over the same world can tell it from one the pawn's class placed
/// itself.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PossessionAttachment;

/// Where the `place`th of the players who came later stands, seen from the
/// spawn point: on a spiral around it, so that nobody is inside another.
fn beside(place: usize) -> [f64; 3] {
    const APART: f64 = 1.5;
    const TURN: f64 = 2.399_963;
    let (away, angle) = (APART * (place as f64).sqrt(), TURN * place as f64);
    [away * angle.cos(), 0.0, away * angle.sin()]
}

// Who joins and leaves.
impl ScriptDriver {
    /// The player at this machine.
    pub(crate) fn local_player_id(&self) -> PlayerId {
        self.players.me
    }

    /// The number the server gave the player at this machine.
    pub(crate) fn set_local_player_id(&mut self, player: PlayerId) {
        self.players.me = player;
    }

    /// Who on other machines plays the level: those who are new get a
    /// controller and a character at the next frame, those who are not named
    /// any more leave. A level that ends forgets them.
    pub(crate) fn seat_players(&mut self, players: &BTreeSet<PlayerId>) {
        if self.players.seated != *players {
            self.players.seated.clone_from(players);
        }
    }

    /// The players on other machines who play.
    pub(super) fn players_here(&self) -> &[PlayerId] {
        &self.players.remote
    }

    /// The connection of `player` ended: who they were is forgotten, once
    /// scripts heard of it.
    pub(crate) fn part_with(&mut self, player: PlayerId) {
        self.players.ended.push(player);
    }

    /// Bring who plays in line with who should (`seat_players`), once the
    /// level's roles are there, and a saved level is as it was.
    pub(super) fn admit_players(&mut self, world: &mut World, report: &mut DriverReport) {
        let ended = std::mem::take(&mut self.players.ended);
        for player in std::mem::replace(&mut self.players.ended_before, ended) {
            replication::set_identity(world, player, None);
        }
        let Players { seated, remote, .. } = &self.players;
        let same = seated.len() == remote.len() && remote.iter().all(|p| seated.contains(p));
        if same || !self.roles_started || self.roles_held || self.saved_level.is_some() {
            return;
        }
        let gone = remote.iter().filter(|player| !seated.contains(player));
        let come = seated.iter().filter(|player| !remote.contains(player));
        let (gone, come): (Vec<_>, Vec<_>) = (gone.copied().collect(), come.copied().collect());
        for player in gone {
            self.see_off(world, player, report);
        }
        for player in come {
            if self.awaits_record(world, player) {
                continue;
            }
            self.players.remote.push(player);
            self.start_player(world, player, report);
        }
    }

    /// The controller of `player` now and their character at the end of the
    /// frame, or both as they left (`returning`); then the game mode and the
    /// game state hear of them. Possession follows when the character runs.
    pub(super) fn start_player(
        &mut self,
        world: &mut World,
        player: PlayerId,
        report: &mut DriverReport,
    ) {
        let roles = self.world_roles.clone();
        self.bring_back(world, player, report);
        // A saved game brought the ones of the player here.
        let mine = [PLAYER_CONTROLLER_ROLE, PLAYER_CHARACTER_ROLE];
        let returned = mine
            .iter()
            .any(|role| self.role_of(role, Some(player)).is_some());
        replication::set_returned(world, player, returned);
        let spawn = |driver: &mut Self, world: &mut World, role, now, report: &mut _| {
            let entity = match driver.returned_role(role, player) {
                Some(entity) => entity,
                None => driver.spawn_role(&roles, (role, Some(player)), world, now, report)?,
            };
            driver.announce_role(role, entity);
            Some(entity)
        };
        let controller = spawn(self, world, PLAYER_CONTROLLER_ROLE, true, report);
        let character = spawn(self, world, PLAYER_CHARACTER_ROLE, false, report);
        self.publish(Channel::Global, PlayerJoined { player });
        let id = || vec![Value::Int(player)];
        if let Some(mode) = self.role_entity(GAME_MODE_ROLE) {
            self.queue_hook(mode, GAME_MODE_TRAIT_ID, "on_player_joined", id());
        }
        if let Some(state) = self.role_entity(GAME_STATE_ROLE) {
            self.queue_hook(state, GAME_STATE_TRAIT_ID, "on_player_added", id());
        }
        // The character's spawn is queued like a script's `world::spawn` and
        // applied at the end of this frame: it runs in the next.
        if let Some(character) = character {
            let pending = Pending {
                character,
                controller,
            };
            self.players.pending.insert(player, pending);
        }
    }

    fn see_off(&mut self, world: &mut World, player: PlayerId, report: &mut DriverReport) {
        self.players.remote.retain(|other| *other != player);
        self.players.pending.remove(&player);
        self.end_possession_of(world, player, report);
        let record = self.begin_record(world, player);
        if let Some(state) = self.role_entity(GAME_STATE_ROLE) {
            let id = Value::Int(player);
            self.queue_hook(state, GAME_STATE_TRAIT_ID, "on_player_removed", vec![id]);
        }
        self.publish(Channel::Global, PlayerLeft { player });
        for role in [PLAYER_CHARACTER_ROLE, PLAYER_CONTROLLER_ROLE] {
            if let Some(entity) = self.role_of(role, Some(player)) {
                self.role_entities.retain(|owned| owned.entity != entity);
                self.apply_destroy(world, entity, report);
            }
        }
        // What else was theirs is the server's now, but for what came with
        // their character.
        let theirs = world.query::<&replication::Owner>();
        let theirs = theirs.filter(|(_, owner)| owner.0 == player);
        for object in theirs.map(|(object, _)| object).collect::<Vec<_>>() {
            if world.get::<PlayerSpawn>(object).is_some() {
                self.apply_destroy(world, object, report);
            } else {
                replication::set_owner(world, object, None);
            }
        }
        if let Some((identity, record)) = record {
            self.finish_record(world, identity, record);
        }
    }

    /// Where a player's character spawns: the spawn point a script set, else
    /// the level's start. Players on other machines stand around it.
    pub(super) fn player_spawn(&self, start: [f64; 3], player: PlayerId) -> [f64; 3] {
        let [x, y, z] = self.spawn_point.unwrap_or(start);
        let place = self.players.remote.iter().position(|p| *p == player);
        let [dx, dy, dz] = place.map_or([0.0; 3], |place| beside(place + 1));
        [x + dx, y + dy, z + dz]
    }

    /// Replace the character of `player` (`game::respawn_player`): the
    /// possession ends, the old character is destroyed, and a new one of the
    /// level's class is queued at the spawn point; possession follows when it
    /// runs. The server alone does it.
    pub(super) fn respawn_player(
        &mut self,
        world: &mut World,
        player: Option<PlayerId>,
        report: &mut DriverReport,
    ) {
        let player = player.unwrap_or(self.players.me);
        let plays = self.players.remote.contains(&player)
            || (self.local_player && player == self.players.me);
        if !self.authority || !plays {
            return;
        }
        let roles = self.world_roles.clone();
        if roles.usable(PLAYER_CHARACTER_ROLE).is_none() {
            tracing::warn!("game::respawn_player: the level has no player character");
            return;
        }
        self.end_possession_of(world, player, report);
        self.players.pending.remove(&player);
        let role = (PLAYER_CHARACTER_ROLE, Some(player));
        if let Some(old) = self.role_of(role.0, role.1) {
            self.role_entities.retain(|owned| owned.entity != old);
            self.apply_destroy(world, old, report);
        }
        let Some(character) = self.spawn_role(&roles, role, world, false, report) else {
            return;
        };
        self.announce_role(PLAYER_CHARACTER_ROLE, character);
        let pending = Pending {
            character,
            controller: self.role_of(PLAYER_CONTROLLER_ROLE, Some(player)),
        };
        self.players.pending.insert(player, pending);
    }

    #[cfg(test)]
    pub(crate) fn respawn_now(&mut self, world: &mut World, player: PlayerId) {
        let mut scope = self.command_scope();
        let mut report = DriverReport::default();
        self.respawn_player(world, Some(player), &mut report);
        let commands = scope.take();
        self.apply_commands(world, commands, &mut report);
    }

    pub(super) fn announce_role(&self, role: &str, entity: Entity) {
        let spawned = RoleSpawned {
            role: role.to_owned(),
            entity: entity.bits(),
        };
        self.publish(Channel::Global, spawned);
    }

    /// The session is over for everyone.
    pub(super) fn forget_players(&mut self) {
        let before = std::mem::take(&mut self.players);
        self.players = Players {
            me: before.me,
            ended: before.ended,
            ended_before: before.ended_before,
            ..Players::default()
        };
        self.returning.clear();
        self.possession_gate.set(false);
        self.view_targets.clear_all();
    }
}

// Who controls what.
impl ScriptDriver {
    /// The pawn the local player's controller possesses, once possession
    /// completed and until it ends.
    pub fn possessed_pawn(&self) -> Option<Entity> {
        self.pawn_of(self.players.me)
    }

    /// The pawn `player` controls.
    pub(crate) fn pawn_of(&self, player: PlayerId) -> Option<Entity> {
        Some(self.players.possessed.get(&player)?.pawn)
    }

    /// The character `player` was given, whether it runs yet or not.
    pub(crate) fn character_of(&self, player: PlayerId) -> Option<Entity> {
        self.role_of(PLAYER_CHARACTER_ROLE, Some(player))
    }

    /// The server gave the player at this machine `character`. Possession
    /// follows when its script runs.
    pub(crate) fn take_control(&mut self, world: &mut World, character: Entity) {
        self.adopt_role(world, character, PLAYER_CHARACTER_ROLE);
        let pending = Pending {
            character,
            controller: self.role_entity(PLAYER_CONTROLLER_ROLE),
        };
        self.players.pending.insert(self.players.me, pending);
    }

    /// `PlayerController.on_input(delta_seconds)`, while the local player
    /// possesses a pawn. Players on other machines hear it there.
    pub(super) fn controller_input(&mut self, world: &mut World, report: &mut DriverReport) {
        let mine = self.players.possessed.get(&self.players.me);
        let Some(controller) = mine.and_then(|p| p.controller) else {
            return;
        };
        let delta = Value::Float(self.frame_delta);
        self.call_trait(
            world,
            controller,
            PLAYER_CONTROLLER_TRAIT_ID,
            "on_input",
            &[delta],
            report,
        );
    }

    /// A possessed pawn was destroyed (a script's `world::destroy`, the
    /// editor deleting it): the possession ends with it.
    pub(super) fn drop_lost_pawns(&mut self, world: &mut World, report: &mut DriverReport) {
        let possessed = self.players.possessed.iter();
        let lost = possessed.filter(|(_, possessed)| !world.is_alive(possessed.pawn));
        for player in lost.map(|(player, _)| *player).collect::<Vec<_>>() {
            self.end_possession_of(world, player, report);
        }
    }

    /// End the local player's possession. Nothing of theirs is possessed
    /// afterwards.
    pub fn end_possession(&mut self, world: &mut World, report: &mut DriverReport) {
        self.end_possession_of(world, self.players.me, report);
    }

    /// End everyone's.
    pub(super) fn end_possessions(&mut self, world: &mut World, report: &mut DriverReport) {
        for player in self.players.possessed.keys().copied().collect::<Vec<_>>() {
            self.end_possession_of(world, player, report);
        }
    }

    /// End a player's possession: the controller hears `on_unpossess`, the
    /// pawn (when it still exists) `on_unpossessed`, and what the plugins
    /// attached for the possession leaves the pawn. For the player at this
    /// machine the free camera may fly again.
    fn end_possession_of(
        &mut self,
        world: &mut World,
        player: PlayerId,
        report: &mut DriverReport,
    ) {
        let Some(possessed) = self.players.possessed.remove(&player) else {
            return;
        };
        if let Some(controller) = possessed.controller {
            self.call_trait(
                world,
                controller,
                PLAYER_CONTROLLER_TRAIT_ID,
                "on_unpossess",
                &[],
                report,
            );
        }
        if world.is_alive(possessed.pawn) {
            self.call_trait(
                world,
                possessed.pawn,
                PLAYER_CHARACTER_TRAIT_ID,
                "on_unpossessed",
                &[],
                report,
            );
        }
        for instance in possessed.attached {
            attachments::detach(world, instance);
        }
        if player != self.players.me {
            return;
        }
        self.possession_gate.set(false);
        self.view_targets.clear(LOCAL_PLAYER);
        self.publish(
            Channel::Global,
            PossessionChanged {
                controller: possessed.controller.map_or(0, Entity::bits),
                pawn: possessed.pawn.bits(),
                possessed: false,
            },
        );
        tracing::info!("The player controller no longer possesses its pawn");
    }

    /// Run every plugin's possession hook on `pawn`
    /// (`engine_backend::scene::game_hooks::GameSessionRegistration`): the
    /// input plugin puts the level's mapping to work on it. Returns what they
    /// attached; a hook that fails is reported once and the possession
    /// carries on without it.
    pub(super) fn possession_hooks(
        &mut self,
        world: &mut World,
        pawn: Entity,
        report: &mut DriverReport,
    ) -> Vec<Entity> {
        // Left by a previous session over this world that never shut down.
        for stale in attachments::instances(world, pawn) {
            if world.get::<PossessionAttachment>(stale).is_some() {
                attachments::detach(world, stale);
            }
        }
        let context = engine_backend::scene::game_hooks::PossessionContext {
            project_root: &self.project_root,
            roles: &self.world_roles,
        };
        let mut attached = Vec::new();
        let mut failures = Vec::new();
        for hook in engine_backend::scene::game_hooks::game_sessions() {
            let Some(possess) = hook.possess else {
                continue;
            };
            match possess(world, pawn, &context) {
                Ok(Some(instance)) => {
                    world.insert(instance, PossessionAttachment);
                    attached.push(instance);
                }
                Ok(None) => {}
                Err(message) => failures.push(message),
            }
        }
        for message in failures {
            self.note_once(report, message);
        }
        attached
    }

    /// Complete the possession of every character that runs now.
    ///
    /// A character is spawned by a world command at the end of a frame, so it
    /// runs one frame later. Then the pawn is checked against the
    /// `PlayerCharacter` trait, the character hears it was spawned, the
    /// controller possesses it and the character learns of its controller.
    /// For the player at this machine the plugins' possession hooks run on the
    /// pawn (`possession_hooks`: the input plugin attaches the level's
    /// mapping, so the character's Blueprint hears `input::<Action>` on its
    /// own channel), and the player's view target becomes the pawn
    /// (`follow_pawn_view`).
    pub(super) fn advance_possession(&mut self, world: &mut World, report: &mut DriverReport) {
        for player in self.players.pending.keys().copied().collect::<Vec<_>>() {
            if self.is_character_ready(world, player, report) {
                if let Some(pending) = self.players.pending.remove(&player) {
                    self.possess(world, player, pending, report);
                }
            }
        }
    }

    fn is_character_ready(
        &mut self,
        world: &World,
        player: PlayerId,
        report: &mut DriverReport,
    ) -> bool {
        let Some(character) = self.players.pending.get(&player).map(|p| p.character) else {
            return false;
        };
        // The reserved entity is alive until its spawn command ran; if it is
        // gone the spawn failed (already logged).
        if !world.is_alive(character) {
            tracing::warn!("The player character was not spawned; possession skipped");
            self.players.pending.remove(&player);
            return false;
        }
        let Some(tracked) = self.tracked.get(&character) else {
            return false;
        };
        if tracked.instance.is_none() {
            // Alive and known, but nothing runs for it: the class has no
            // compiled script, or its module failed to load (logged where it
            // failed). Say possession waits on that, once, instead of waiting
            // in silence.
            let message = format!(
                "The player character's class '{}' has no running script; possession waits for it",
                tracked.class_name
            );
            self.note_once(report, message);
            return false;
        }
        true
    }

    fn possess(
        &mut self,
        world: &mut World,
        player: PlayerId,
        pending: Pending,
        report: &mut DriverReport,
    ) {
        let Pending {
            character,
            controller,
        } = pending;
        let character_trait = PLAYER_CHARACTER_TRAIT_ID;
        if self.entity_trait_check(world, character, character_trait) == TraitCheck::DoesNot {
            let message = format!(
                "The possessed entity does not implement {character_trait}; possession skipped"
            );
            self.note_once(report, message);
            return;
        }
        self.call_trait(world, character, character_trait, "on_spawned", &[], report);
        if let Some(controller) = controller {
            self.call_trait(
                world,
                controller,
                PLAYER_CONTROLLER_TRAIT_ID,
                "on_possess",
                &[Value::Int(character.bits() as i64)],
                report,
            );
        }
        let controller_id = controller.map_or(0, |controller| controller.bits() as i64);
        self.call_trait(
            world,
            character,
            character_trait,
            "on_possessed",
            &[Value::Int(controller_id)],
            report,
        );
        let mine = player == self.players.me;
        let attached = if mine {
            self.possession_hooks(world, character, report)
        } else {
            Vec::new()
        };
        let possessed = Possessed {
            controller,
            pawn: character,
            attached,
        };
        self.players.possessed.insert(player, possessed);
        if !mine {
            tracing::info!(player, "A player possesses their pawn");
            return;
        }
        self.possession_gate.set(true);
        self.publish(
            Channel::Global,
            PossessionChanged {
                controller: controller.map_or(0, Entity::bits),
                pawn: character.bits(),
                possessed: true,
            },
        );
        self.follow_pawn_view(world, character);
    }

    /// The local player's view follows the pawn they possess: its camera
    /// (on the pawn, else beneath it) becomes the frame's camera. A pawn with
    /// no camera still becomes the target, so a camera attached to it later
    /// is picked up; until then the level's other cameras or the free camera
    /// show the game (the free camera only stands down for a pawn camera),
    /// which is said once.
    pub(super) fn follow_pawn_view(&mut self, world: &World, pawn: Entity) {
        self.view_targets.set(LOCAL_PLAYER, pawn);
        if helio_component::components::camera_on_object(world, pawn).is_none() {
            let message = "The possessed pawn has no enabled CameraComponent on it or beneath it: \
                           the view stays on the level's camera or the free camera (add a \
                           CameraComponent to the character's Blueprint)"
                .to_owned();
            if self.noted.insert(message.clone()) {
                tracing::warn!("{message}");
            }
        }
    }
}
