//! Roles (every registered role: the engine's game mode, game state, player
//! controller and character, and any plugin's) and trait hooks. Entry points:
//! `start_roles`, `run_role_hooks`. The players' part is in `possession`.

use pulsar_class::replication::{self, PlayerId};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::SceneWorldExt;

use super::player::PlayerSpawn;
use super::{DriverReport, ScriptDriver};
use crate::roles::RoleEntity;
use crate::scripting::commands::WorldCommand;
use crate::scripting::game_natives::MatchClock;
use crate::scripting::traits::{DispatchTarget, HookOutcome, ScriptTarget, TraitCheck};

// ---- roles ----------------------------------------------------------------------
//
// A level assigns implementers to the registered roles
// (`pulsar_traits::roles`): the engine's game mode, game state, player
// controller and player character, and any plugin's. Each role is a trait
// (`GameMode`, ...) whose methods its implementer provides.
//
// At the session's first script phase every usable role is spawned, in the
// registry's order, as an
// **entity of its class** through the world-command path `world::spawn` uses
// (`apply_spawn`), so a role has what any bound object has: an entity, a
// `ClassInstance`, `Self`-scoped subscriptions on its own channel. The entities
// are the session's, not the level's: the driver lists the ones it owns and
// despawns them in `end_play_all`, and a `RoleEntity` stamp lets a later
// session over the same world re-bind a leftover instead of duplicating it.
//
// A role that starts `Now` (the game mode, game state and controller) is
// spawned and its script started within the phase; one that starts at the
// `EndOfFrame` (the character) is queued like a script's spawn, so it runs a
// frame later and possession follows then. Every spawn is announced on the
// hub (`RoleSpawned`), and `GameBegan` follows the engine's start hooks, so a
// plugin's role reacts to play wherever the engine's do. The engine's four
// get their session behaviour here (hooks, possession); the trait methods are
// called through the one dispatcher, see [`super::super::traits`].

use pulsar_traits::builtin::{
    GAME_MODE_ROLE, GAME_MODE_TRAIT_ID, GAME_STATE_ROLE, GAME_STATE_TRAIT_ID,
    PLAYER_CHARACTER_ROLE, PLAYER_CONTROLLER_ROLE,
};
use pulsar_traits::roles::RoleStart;

/// The roles whose objects the server makes for everyone.
const ENGINE_ROLES: [&str; 4] = [
    GAME_MODE_ROLE,
    GAME_STATE_ROLE,
    PLAYER_CONTROLLER_ROLE,
    PLAYER_CHARACTER_ROLE,
];

/// A trait method to call on a role entity once its script has begun.
pub(super) struct RoleHook {
    entity: Entity,
    trait_id: &'static str,
    method: &'static str,
    args: Vec<pulsar_script_vm::Value>,
}

/// An entity this session spawned for a role.
pub(super) struct SessionRole {
    pub(super) role: &'static str,
    /// Whose it is, for a controller or a character.
    pub(super) player: Option<PlayerId>,
    pub(super) entity: Entity,
}

/// The id of the one local player the session starts.
pub(super) const LOCAL_PLAYER: i64 = crate::view_target::LOCAL_PLAYER;

/// Where a role's entity spawns: the player's character at the level's
/// `player_start` (`world_settings.player_start`, `[x, y, z]` in metres), every
/// other role at the origin (they are not in the world's space). A level that sets
/// none spawns the character at the origin. World Settings has the field
/// ("Player Start"), so the key is `pulsar_traits::roles::PLAYER_START_KEY`.
pub(super) fn player_start(roles: &pulsar_traits::WorldRoles, role: &str) -> [f64; 3] {
    if role != PLAYER_CHARACTER_ROLE {
        return [0.0; 3];
    }
    let Some(values) = roles
        .setting(pulsar_traits::roles::PLAYER_START_KEY)
        .and_then(|v| v.as_array())
    else {
        return [0.0; 3];
    };
    let mut at = [0.0; 3];
    for (slot, value) in at.iter_mut().zip(values) {
        *slot = value.as_f64().filter(|v| v.is_finite()).unwrap_or(0.0);
    }
    at
}

impl ScriptDriver {
    /// The implementers the level assigned to the roles. Takes effect when
    /// the session's first script phase runs.
    pub fn set_world_roles(&mut self, roles: pulsar_traits::WorldRoles) {
        self.world_roles = roles;
    }

    /// Share the flag this driver sets while a pawn is possessed (the tick
    /// loop hands it out as `TickLoop::possession_gate`).
    pub fn set_possession_gate(&mut self, gate: crate::possession::PossessionGate) {
        gate.set(self.possessed_pawn().is_some());
        self.possession_gate = gate;
    }

    /// Share the view targets this driver writes (the tick loop hands them
    /// out as `TickLoop::view_targets`). Targets already set move over.
    pub fn set_view_targets(&mut self, targets: crate::view_target::ViewTargets) {
        if let Some(target) = self.view_targets.local() {
            targets.set(LOCAL_PLAYER, target);
        }
        self.view_targets = targets;
    }

    /// Make the local player's view follow `target`: the best enabled
    /// `CameraComponent` on it, else beneath it, is the frame's camera until
    /// the target changes. `None` clears it (the world's own camera selection
    /// shows the game). A target that is not alive is refused. Possession sets
    /// this to the pawn and clears it when the possession ends; this is the
    /// seam for gameplay that looks elsewhere in between.
    pub fn set_view_target(&mut self, world: &World, target: Option<Entity>) -> bool {
        match target {
            Some(target) if !world.is_alive(target) => {
                tracing::warn!("The view target is not a live entity; the view is unchanged");
                false
            }
            Some(target) => {
                self.view_targets.set(LOCAL_PLAYER, target);
                true
            }
            None => {
                self.view_targets.clear(LOCAL_PLAYER);
                true
            }
        }
    }

    /// The entities this session spawned for the roles, by role id.
    pub fn role_entities(&self) -> Vec<(&'static str, Entity)> {
        self.role_entities
            .iter()
            .map(|owned| (owned.role, owned.entity))
            .collect()
    }

    /// The entity of the role `role` (its id), if the session has one: of a
    /// controller or a character, the local player's.
    pub fn role_entity(&self, role: &str) -> Option<Entity> {
        let players = crate::roles::is_players(role);
        self.role_of(role, players.then(|| self.local_player_id()))
    }

    /// The entity of `role` that is `player`'s, or the level's.
    pub(crate) fn role_of(&self, role: &str, player: Option<PlayerId>) -> Option<Entity> {
        self.role_entities
            .iter()
            .find(|owned| owned.role == role && owned.player == player)
            .map(|owned| owned.entity)
    }

    /// Does the class `class_ref` (a GUID or a name) implement the trait
    /// `trait_ref` names (an id, or anything `TraitDb::resolve` accepts)?
    /// `false` also when either is unknown or the class's declarations
    /// cannot be read; see [`TraitCheck`].
    pub fn class_implements(&mut self, class_ref: &str, trait_ref: &str) -> bool {
        let Some(entry) = self.resolve_class_ref(class_ref) else {
            return false;
        };
        self.traits.check(&self.project_root, &entry, trait_ref) == TraitCheck::Implements
    }

    /// Does the class of `entity` implement the trait `trait_ref` names?
    /// The class is the entity's `ClassInstance`, resolved through the class
    /// registry; the trait is resolved by id, supertraits included.
    pub fn entity_implements(&mut self, world: &World, entity: Entity, trait_ref: &str) -> bool {
        self.entity_trait_check(world, entity, trait_ref) == TraitCheck::Implements
    }

    /// Whether the entity implements the trait through its script class or a
    /// component.
    pub(super) fn entity_implements_any(
        &mut self,
        world: &World,
        entity: Entity,
        trait_ref: &str,
    ) -> bool {
        let view = self.traits.view(&self.project_root, &self.registry);
        view.implements(world, entity, trait_ref)
    }

    /// [`entity_implements`](Self::entity_implements) keeping "cannot tell"
    /// apart from "no".
    pub fn entity_trait_check(
        &mut self,
        world: &World,
        entity: Entity,
        trait_ref: &str,
    ) -> TraitCheck {
        let Some(instance) = pulsar_class::world::class_instance_of(world, entity) else {
            return TraitCheck::DoesNot;
        };
        let Some(entry) = self.resolve(&instance) else {
            return TraitCheck::DoesNot;
        };
        self.traits.check(&self.project_root, &entry, trait_ref)
    }

    /// Spawn the role entities, in the registry's order (the game mode, the
    /// game state, any plugin's), then the local player's (`start_player`).
    /// An unset role is skipped with a log line. Each spawn is announced on
    /// the hub, then the engine's start hooks are queued and `GameBegan`
    /// follows them.
    pub(super) fn start_roles(&mut self, world: &mut World, report: &mut DriverReport) {
        let roles = self.world_roles.clone();
        // Even with no roles: an entity a previous session left must not linger.
        self.adopt_leftover_roles(world, &roles);
        if roles.is_empty() {
            tracing::info!("No roles are set for this level; nothing was instantiated");
        }
        for message in roles.diagnostics() {
            tracing::warn!("{message}");
        }

        let known = pulsar_traits::roles::roles().into_iter();
        for role in known.filter(|role| !crate::roles::is_players(role.id)) {
            let now = role.start == RoleStart::Now;
            if let Some(entity) = self.spawn_role(&roles, (role.id, None), world, now, report) {
                self.announce_role(role.id, entity);
            }
        }
        // The match's clock starts with its rules; one kept with them runs on.
        if let Some(mode) = self.role_entity(GAME_MODE_ROLE) {
            if world.get::<MatchClock>(mode).is_none() {
                world.insert(mode, MatchClock::new(self.runtime.time()));
            }
        }
        // A level that comes back has its match and checkpoint again before
        // anything of it begins.
        self.restore_saved_rules(world);
        if let Some(mode) = self.role_entity(GAME_MODE_ROLE) {
            self.queue_hook(mode, GAME_MODE_TRAIT_ID, "on_game_start", vec![]);
        }
        if let Some(state) = self.role_entity(GAME_STATE_ROLE) {
            self.queue_hook(state, GAME_STATE_TRAIT_ID, "on_init", vec![]);
        }
        // The local player joins. A dedicated server has none, and a client's
        // is given what they control by the server.
        if self.local_player && self.authority {
            self.start_player(world, self.local_player_id(), report);
        }
        self.game_began_pending = true;
    }

    /// Spawn the entity of `role` from its class. With `now` the spawn
    /// command is applied here and the script started, so the role runs this
    /// frame; otherwise it is queued for the end of the frame. A role entity
    /// that a previous session left behind and `adopt_leftover_roles` kept
    /// is used instead of a new one.
    pub(super) fn spawn_role(
        &mut self,
        roles: &pulsar_traits::WorldRoles,
        (role, player): (&'static str, Option<PlayerId>),
        world: &mut World,
        now: bool,
        report: &mut DriverReport,
    ) -> Option<Entity> {
        // The server alone runs the game mode, and what else a client has
        // comes from there (`adopt_role`).
        if !self.authority && ENGINE_ROLES.contains(&role) {
            return None;
        }
        let label = pulsar_traits::roles::role(role).map_or(role, |r| r.label);
        let Some(binding) = roles.usable(role) else {
            if roles.get(role).is_none() {
                tracing::info!("{label} is not set for this level; skipped");
            }
            return None;
        };
        let Some(entry) = self.resolve_role_class(binding) else {
            let message = format!("{label} class '{}' is not in this project", binding.asset);
            tracing::warn!("{message}");
            report.failures.push(message);
            return None;
        };

        let entity = match self.role_of(role, player) {
            Some(existing) => {
                tracing::info!(class = %entry.name, "{label} re-bound to its existing entity");
                existing
            }
            None => {
                let entity = world.spawn();
                if let Some(player) = player {
                    // Before its script begins.
                    replication::set_owner(world, entity, Some(player));
                }
                let start = player_start(roles, role);
                let command = WorldCommand::Spawn {
                    entity,
                    class: entry.id.as_str().to_owned(),
                    parent: None,
                    position: match player {
                        Some(player) if role == PLAYER_CHARACTER_ROLE => {
                            self.player_spawn(start, player)
                        }
                        _ => start,
                    },
                    by: None,
                };
                self.role_entities.push(SessionRole {
                    role,
                    player,
                    entity,
                });
                if now {
                    self.apply_commands(world, vec![command], report);
                    if !world.is_alive(entity) {
                        // The spawn failed and said why.
                        self.role_entities.retain(|owned| owned.entity != entity);
                        return None;
                    }
                } else {
                    crate::scripting::commands::queue(command);
                }
                entity
            }
        };
        if now {
            // Started here rather than by the scan that follows, so the
            // roles begin in role order, before the level's own objects.
            self.start_now(world, entity, report);
            self.mark_role_entities(world);
            if self
                .tracked
                .get(&entity)
                .is_some_and(|tracked| tracked.instance.is_none())
            {
                let message = format!("{label} class '{}' has no compiled script", entry.name);
                tracing::warn!("{message}");
                report.failures.push(message);
            }
        }
        tracing::info!(class = %entry.name, "{label} spawned");
        Some(entity)
    }

    /// The level's match ended (`game::end_match`): the first result counts.
    /// The server alone decides it.
    pub(super) fn end_match(&mut self, world: &mut World, won: bool) {
        if !self.authority || self.match_result.is_some() {
            return;
        }
        self.match_result = Some(won);
        if let Some(mode) = self.role_entity(GAME_MODE_ROLE) {
            if let Some(mut clock) = world.get_mut::<MatchClock>(mode) {
                clock.end(self.runtime.time(), won);
            }
        }
        self.publish(
            pulsar_events::gamma::Channel::Global,
            pulsar_events::builtin::MatchEnded { won },
        );
    }

    /// The level's match result, once one was decided.
    pub fn match_result(&self) -> Option<bool> {
        self.match_result
    }

    /// The class a role's binding names, by where its asset is: the class whose
    /// folder holds the asset, found through the class registry (the content's
    /// class index when shipped). The registry, not a guess from the file name, says
    /// which class an asset path is: a shipped game links no language and so cannot
    /// tell which file names are class markers. A binding whose asset is no class
    /// path (a class named directly) resolves by name or id.
    pub(super) fn resolve_role_class(
        &mut self,
        binding: &pulsar_traits::RoleBinding,
    ) -> Option<pulsar_class::ClassEntry> {
        if let Some(entry) = self.registry.by_asset(&self.project_root, &binding.asset) {
            return Some(entry.clone());
        }
        self.refresh_registry();
        if let Some(entry) = self.registry.by_asset(&self.project_root, &binding.asset) {
            return Some(entry.clone());
        }
        let name = binding.class_name()?.to_owned();
        self.resolve_class_ref(&name)
    }

    /// Role entities a previous session left in a world this one adopted
    /// (a hot reload that did not stop it cleanly). One the level still
    /// assigns, of the same class, is kept and re-bound; any other is
    /// removed. Role entities are never level data, so nothing else could
    /// have put them there.
    pub(super) fn adopt_leftover_roles(
        &mut self,
        world: &mut World,
        roles: &pulsar_traits::WorldRoles,
    ) {
        let mut leftovers: Vec<(Entity, &'static str)> = world
            .query::<&RoleEntity>()
            .map(|(entity, marker)| (entity, marker.role))
            .collect();
        // A query goes archetype by archetype: take them as they were spawned.
        leftovers.sort_by_key(|(entity, _)| entity.bits());
        let me = self.local_player_id();
        let spawns = world.query::<&PlayerSpawn>().map(|(entity, _)| entity);
        for spawn in spawns.collect::<Vec<_>>() {
            if replication::owner_of(world, spawn).is_none() {
                replication::set_owner(world, spawn, Some(me));
            }
        }
        for (entity, role) in leftovers {
            if self
                .role_entities
                .iter()
                .any(|owned| owned.entity == entity)
            {
                continue;
            }
            let wanted = roles
                .usable(role)
                .and_then(|binding| self.resolve_role_class(binding));
            let present = pulsar_class::world::class_instance_of(world, entity)
                .and_then(|instance| self.resolve(&instance));
            let same_class = matches!((&wanted, &present), (Some(w), Some(p)) if w.id == p.id);
            // A player on another machine is not here yet.
            let owner = world.get::<replication::Owner>(entity).map(|owner| owner.0);
            let mine = owner.is_none_or(|owner| owner == self.local_player_id());
            if same_class && mine && self.role_entity(role).is_none() {
                tracing::info!(?role, "Re-binding a role entity left by a previous session");
                let player = crate::roles::is_players(role).then(|| self.local_player_id());
                // One that a saved game brought is nobody's yet.
                replication::set_owner(world, entity, player);
                self.role_entities.push(SessionRole {
                    role,
                    player,
                    entity,
                });
            } else {
                tracing::info!(
                    ?role,
                    "Removing a stale role entity left by a previous session"
                );
                world.despawn_tree(entity);
            }
        }
    }

    /// Stamp the session's role entities that exist now (the character's
    /// spawn is applied at the end of the frame it was queued in).
    pub(super) fn mark_role_entities(&mut self, world: &mut World) {
        for owned in &self.role_entities {
            if self.tracked.contains_key(&owned.entity)
                && world.is_alive(owned.entity)
                && world.get::<RoleEntity>(owned.entity).is_none()
            {
                world.insert(owned.entity, RoleEntity { role: owned.role });
            }
        }
    }

    /// Despawn the entities this session spawned for the roles. They are the
    /// session's: nothing of them may outlive it in a world it borrowed.
    pub(super) fn despawn_role_entities(&mut self, world: &mut World) {
        self.role_hooks.clear();
        self.spawn_point = None;
        self.player_spawn_points.clear();
        self.match_result = None;
        self.forget_players();
        for owned in std::mem::take(&mut self.role_entities) {
            let entity = owned.entity;
            if let Some(tracked) = self.tracked.remove(&entity) {
                if let Some(id) = tracked.instance {
                    self.by_instance.remove(&id);
                }
            }
            if world.is_alive(entity) {
                world.despawn_tree(entity);
            }
        }
    }

    pub(super) fn queue_hook(
        &mut self,
        entity: Entity,
        trait_id: &'static str,
        method: &'static str,
        args: Vec<pulsar_script_vm::Value>,
    ) {
        self.role_hooks.push(RoleHook {
            entity,
            trait_id,
            method,
            args,
        });
    }

    /// Report a contract problem once per session.
    pub(super) fn note_once(&mut self, report: &mut DriverReport, message: String) {
        if self.noted.insert(message.clone()) {
            tracing::warn!("{message}");
            report.failures.push(message);
        }
    }

    /// Call the method `method` of the trait `trait_ref` names on `entity`,
    /// through the one dispatcher (`RuntimeTraits::dispatch`): the entity's
    /// script class's handler and its implementing components' bound methods.
    /// Problems are reported once per session.
    pub fn call_trait(
        &mut self,
        world: &mut World,
        entity: Entity,
        trait_ref: &str,
        method: &str,
        args: &[pulsar_script_vm::Value],
        report: &mut DriverReport,
    ) -> HookOutcome {
        let script = self.tracked.get(&entity).cloned().and_then(|tracked| {
            let instance = tracked.instance?;
            let runtime_class = self.runtime.class_of(&instance)?.to_owned();
            let entry = self.registry.by_id(&tracked.class).cloned()?;
            Some(ScriptTarget {
                entry,
                instance,
                runtime_class,
            })
        });
        let target = DispatchTarget { entity, script };
        let mut problems = Vec::new();
        let outcome = self.traits.dispatch(
            &self.project_root,
            &mut self.runtime,
            world,
            &target,
            trait_ref,
            method,
            args,
            report,
            &mut problems,
        );
        for message in problems {
            self.note_once(report, message);
        }
        outcome
    }

    /// Run the hooks of role entities that began this frame, then finish
    /// the local player's possession once their character is running. While
    /// a pawn is possessed the controller hears `on_input` every frame (from
    /// the frame after possession began).
    pub(super) fn run_role_hooks(&mut self, world: &mut World, report: &mut DriverReport) {
        self.mark_role_entities(world);
        for hook in std::mem::take(&mut self.role_hooks) {
            self.call_trait(
                world,
                hook.entity,
                hook.trait_id,
                hook.method,
                &hook.args,
                report,
            );
        }
        if std::mem::take(&mut self.game_began_pending) {
            self.publish(
                pulsar_events::gamma::Channel::Global,
                pulsar_events::builtin::GameBegan {
                    level: self.level.clone(),
                },
            );
        }
        self.drop_lost_pawns(world, report);
        self.controller_input(world, report);
        self.advance_possession(world, report);
    }
}

#[cfg(test)]
mod player_start_tests {
    use super::{player_start, PLAYER_CHARACTER_ROLE, PLAYER_CONTROLLER_ROLE};
    use pulsar_traits::roles::PLAYER_START_KEY;
    use serde_json::json;

    #[test]
    fn only_the_character_starts_at_the_levels_player_start() {
        let roles = pulsar_traits::WorldRoles::default()
            .with_settings(json!({ (PLAYER_START_KEY): [1.0, 2.5, -3.0] }));
        assert_eq!(
            player_start(&roles, PLAYER_CHARACTER_ROLE),
            [1.0, 2.5, -3.0]
        );
        assert_eq!(player_start(&roles, PLAYER_CONTROLLER_ROLE), [0.0; 3]);
        assert_eq!(
            player_start(&pulsar_traits::WorldRoles::default(), PLAYER_CHARACTER_ROLE),
            [0.0; 3]
        );
    }
}
