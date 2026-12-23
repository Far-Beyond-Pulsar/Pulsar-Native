//! Which objects are the player's and not the level's: the controller, the
//! character, what is under them, and what their scripts spawn while they
//! begin. They go with the player when a level is left, and the next level has
//! new ones, so a level is remembered without them (`tick::saves`).

use std::collections::{HashMap, HashSet};

use engine_backend::scene::SceneWorldExt;
use pulsar_class::replication::{self, PlayerId};
use pulsar_scenedb::{Entity, World};

use super::ScriptDriver;
use crate::save::news::{Place, Places};
use crate::scripting::commands::{queue, CommandScope, WorldCommand};

/// Marks an object the player's own objects spawned when they began: their
/// next ones spawn it again.
pub(crate) struct PlayerSpawn;

fn tree(world: &World, root: Entity) -> impl Iterator<Item = Entity> + '_ {
    std::iter::once(root).chain(world.descendants_of(Some(root)))
}

impl ScriptDriver {
    /// The role whose object `object` is, or is under, and that role's object.
    pub(super) fn role_over(
        &self,
        world: &World,
        object: Entity,
    ) -> Option<(&'static str, Entity)> {
        let roles = self.role_entities();
        std::iter::successors(Some(object), |object| world.parent_of(*object))
            .find_map(|object| roles.iter().find(|(_, entity)| *entity == object).copied())
    }

    /// The scripts that start this frame began: note what the player's own
    /// asked to spawn.
    pub(super) fn mark_player_spawns(&self, world: &mut World, scope: &mut CommandScope) {
        for command in scope.take() {
            if let WorldCommand::Spawn {
                entity,
                by: Some(by),
                ..
            } = &command
            {
                let players = world.get::<PlayerSpawn>(*by).is_some()
                    || self
                        .role_over(world, *by)
                        .is_some_and(|(role, _)| crate::roles::is_players(role));
                if players {
                    world.insert(*entity, PlayerSpawn);
                    // Their weapon is theirs, before its script begins.
                    let owner = replication::owner_of(world, *by);
                    replication::set_owner(world, *entity, owner);
                }
            }
            queue(command);
        }
    }

    /// Every object that is a player's.
    pub(crate) fn player_objects(&self, world: &World) -> HashSet<Entity> {
        self.objects_of_players(world, |_| true)
    }

    /// Those of players on other machines, who find them again when they come
    /// back (`returning`).
    pub(crate) fn remote_player_objects(&self, world: &World) -> HashSet<Entity> {
        let me = self.local_player_id();
        self.objects_of_players(world, |player| player.is_some_and(|player| player != me))
    }

    fn objects_of_players(
        &self,
        world: &World,
        which: impl Fn(Option<PlayerId>) -> bool,
    ) -> HashSet<Entity> {
        self.player_roots(world)
            .filter(|(_, owner)| which(*owner))
            .flat_map(|(root, _)| tree(world, root))
            .collect()
    }

    /// Every object that is a player's, by whose it is.
    pub(super) fn objects_by_player(&self, world: &World) -> HashMap<PlayerId, HashSet<Entity>> {
        let mut all: HashMap<_, HashSet<_>> = HashMap::new();
        for (root, owner) in self.player_roots(world) {
            if let Some(owner) = owner {
                all.entry(owner).or_default().extend(tree(world, root));
            }
        }
        all
    }

    /// Whose the objects of `world` are that are not the level's. The player
    /// at this machine is no guest: what is theirs is the level's too.
    pub(crate) fn places(&self, world: &World) -> Places {
        let me = self.local_player_id();
        let mut places = Places::default();
        for (root, owner) in self.player_roots(world) {
            let Some(player) = owner.filter(|player| *player != me) else {
                continue;
            };
            let who = replication::identity_of(world, player);
            let place = match who.filter(|_| !self.is_returning(player)) {
                Some(who) => {
                    let known = places.players.entry(player);
                    known.or_insert_with(|| who.to_owned());
                    Place::Player(player)
                }
                None => Place::Unrecorded,
            };
            places
                .of
                .extend(tree(world, root).map(|object| (object, place)));
        }
        let session = self.game_instance_objects(world).into_iter();
        places
            .of
            .extend(session.map(|object| (object, Place::Session)));
        places
    }

    /// The controllers, the characters and what they spawned as they began,
    /// each with whose it is.
    fn player_roots<'w>(
        &self,
        world: &'w World,
    ) -> impl Iterator<Item = (Entity, Option<PlayerId>)> + 'w {
        self.role_entities()
            .into_iter()
            .filter(|(role, _)| crate::roles::is_players(role))
            .map(|(_, entity)| entity)
            .chain(world.query::<&PlayerSpawn>().map(|(entity, _)| entity))
            .filter(|entity| world.is_alive(*entity))
            .map(|entity| (entity, replication::owner_of(world, entity)))
    }
}
