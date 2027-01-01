//! What a multiplayer server tells its clients about an object.
//!
//! An object is replicated when its class has a replicated variable, or when
//! it has a [`ReplicationComponent`], or when what it is says so
//! ([`Replicated`]); the component decides where they speak too.
//! What is replicated, and how, is `pulsar_game::net`. See
//! `docs/public/docs/engine-dev/multiplayer/multiplayer-game.md`.

use std::collections::{HashMap, HashSet};

use engine_class_derive::{engine_class, register_world_component};
use pulsar_reflection::Reflectable;
use pulsar_scene_model::{attachments, SceneWorldExt};
use pulsar_scenedb::{Entity, World};
use serde::{Deserialize, Serialize};

mod log;
mod saved;
mod shared;
mod state;

pub use log::{logs, Entries, Heads, ReplicatedLogRegistration, MAX_PIECE};
pub use saved::{saved_log, SavedLogRegistration};
pub use shared::{shared_states, SharedStateRegistration};
pub use state::{is_same_everywhere, states, ReplicatedStateRegistration};

/// Which players have an object.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflectable)]
pub enum SeenBy {
    /// Players near it, within the project's relevance radius.
    #[default]
    Nearby,
    /// Every player, wherever they are. For the few objects that matter
    /// everywhere: it costs bytes for everyone.
    Everyone,
}

/// In a multiplayer game, says whether players have this object and who does:
/// where it is, its replicated variables and the replicated properties of its
/// components.
#[engine_class(category = "Gameplay", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct ReplicationComponent {
    /// Off: the server keeps this object to itself, whatever its class says.
    #[property]
    pub replicated: bool,
    /// Which players have it.
    #[property]
    pub seen_by: SeenBy,
}

impl Default for ReplicationComponent {
    // Added to an object to replicate it.
    fn default() -> Self {
        Self {
            replicated: true,
            seen_by: SeenBy::default(),
        }
    }
}

#[register_world_component]
impl ReplicationComponent {}

/// What `object`'s [`ReplicationComponent`] says, if it has an enabled one.
pub fn rule(world: &World, object: Entity) -> Option<ReplicationComponent> {
    attachments::enabled_components_of::<ReplicationComponent>(world, object)
        .into_iter()
        .next()
        .map(|(_, rule)| rule.clone())
}

/// Marks an object that players near it have, whatever its class says: what
/// brings life to an object (an AI, say) puts it there, so that nobody has to
/// set it up. A [`ReplicationComponent`] on the object has the last word.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Replicated;

/// Marks an object made while playing as a copy of the level's object with
/// this stable id, with all that is in it (their ids:
/// [`copied_child_id`](crate::copied_child_id)). Players make it from the
/// level, which they have too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyOf(pub String);

/// The number a session gives a player. The one who plays in a game without a
/// network, or in the one that hosts, is 0.
pub type PlayerId = i64;

/// The player an object belongs to, with everything under it. They alone get
/// its owner-only variables, and may call its events that run on the server.
/// The server decides it; a player is told of what is theirs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner(pub PlayerId);

/// The player `object` belongs to: its own [`Owner`] or the nearest one above
/// it. `None`: the server's.
pub fn owner_of(world: &World, object: Entity) -> Option<PlayerId> {
    std::iter::successors(Some(object), |object| world.parent_of(*object))
        .find_map(|object| world.get::<Owner>(object).map(|owner| owner.0))
}

/// Give `object` to `owner`, or back to the server.
pub fn set_owner(world: &mut World, object: Entity, owner: Option<PlayerId>) {
    if !world.is_alive(object) || world.get::<Owner>(object).map(|o| o.0) == owner {
        return;
    }
    match owner {
        Some(player) => world.insert(object, Owner(player)),
        None => {
            world.remove::<Owner>(object);
        }
    }
}

/// On a copy of an object that another server of the same world has, just
/// across the edge of this one's part. What happens to it is decided there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Copied;

/// Marks the world of a multiplayer client, on an entity of its own: a copy
/// of the server's, which decides what happens.
#[derive(Clone, Copy, Debug)]
struct MirrorsServer {
    /// Who plays here.
    player: PlayerId,
}

/// Make `world` a copy of a server's, in which `player` plays:
/// [`has_authority`] is false in it.
pub fn mirror_server(world: &mut World, player: PlayerId) {
    let marker = world.query::<&MirrorsServer>().next().map(|(at, _)| at);
    let marker = marker.unwrap_or_else(|| world.spawn());
    world.insert(marker, MirrorsServer { player });
}

/// Undo [`mirror_server`]: this game decides what happens in `world` again.
pub fn decide_here(world: &mut World) {
    let markers: Vec<_> = world.query::<&MirrorsServer>().map(|(at, _)| at).collect();
    for marker in markers {
        world.despawn(marker);
    }
}

/// The player at this machine.
pub fn local_player(world: &World) -> PlayerId {
    world
        .query::<&MirrorsServer>()
        .next()
        .map_or(0, |(_, mirror)| mirror.player)
}

/// Whether this game decides what happens in `world`: a server's or a lone
/// game's does, a multiplayer client's shows what its server decided.
pub fn has_authority(world: &World) -> bool {
    world.query::<&MirrorsServer>().next().is_none()
}

/// Marks the world of a server that has a part of it only, on an entity of its
/// own.
#[derive(Clone, Copy, Debug)]
struct SharedOut;

/// `world` is one server's of several that have a part of it each:
/// [`is_shared_out`] is true in it.
pub fn share_out(world: &mut World) {
    if !is_shared_out(world) {
        let marker = world.spawn();
        world.insert(marker, SharedOut);
    }
}

/// Whether other servers decide what happens in other parts of `world`, and
/// have what is everywhere as this one has it. False on a player's machine.
pub fn is_shared_out(world: &World) -> bool {
    world.query::<&SharedOut>().next().is_some()
}

/// Who the players of a session are from one session to the next, on an entity
/// of its own.
#[derive(Clone, Debug, Default)]
struct Identities {
    names: HashMap<PlayerId, String>,
    /// Those who have what they had when they played before.
    returned: HashSet<PlayerId>,
}

fn identities<R>(world: &mut World, change: impl FnOnce(&mut Identities) -> R) -> Option<R> {
    let known = world.query::<&Identities>().next().map(|(at, _)| at);
    let at = known.unwrap_or_else(|| {
        let at = world.spawn();
        world.insert(at, Identities::default());
        at
    });
    let mut identities = world.get_mut::<Identities>(at)?;
    Some(change(&mut identities))
}

/// `player` is the one known as `identity` (`None`: they left).
pub fn set_identity(world: &mut World, player: PlayerId, identity: Option<String>) {
    identities(world, |identities| match identity {
        Some(identity) => {
            identities.names.insert(player, identity);
        }
        None => {
            identities.names.remove(&player);
            identities.returned.remove(&player);
        }
    });
}

/// Whether `player` joined the level with what they had when they played it
/// before.
pub fn set_returned(world: &mut World, player: PlayerId, returned: bool) {
    if returned != has_returned(world, player) {
        identities(world, |identities| {
            if returned {
                identities.returned.insert(player);
            } else {
                identities.returned.remove(&player);
            }
        });
    }
}

/// See [`set_returned`]. The server knows it.
pub fn has_returned(world: &World, player: PlayerId) -> bool {
    let mut identities = world.query::<&Identities>();
    identities
        .next()
        .is_some_and(|(_, identities)| identities.returned.contains(&player))
}

/// What stays the same about `player` the next time they play. The server
/// knows everyone's, a player's machine its own; `None` in a game without a
/// network.
pub fn identity_of(world: &World, player: PlayerId) -> Option<&str> {
    let (_, identities) = world.query::<&Identities>().next()?;
    identities.names.get(&player).map(String::as_str)
}

/// The player on another machine who is `identity`.
pub fn player_of(world: &World, identity: &str) -> Option<PlayerId> {
    let (_, identities) = world.query::<&Identities>().next()?;
    let mut names = identities.names.iter();
    names
        .find(|(_, name)| *name == identity)
        .map(|(player, _)| *player)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_scene_model::SpawnObject;

    #[test]
    fn a_mirror_decides_nothing() {
        let mut world = World::new();
        assert!(has_authority(&world));
        assert_eq!(local_player(&world), 0);
        mirror_server(&mut world, 3);
        mirror_server(&mut world, 4);
        assert!(!has_authority(&world));
        assert_eq!(local_player(&world), 4);
        assert_eq!(world.query::<&MirrorsServer>().count(), 1);
    }

    #[test]
    fn a_player_is_known_until_they_leave() {
        let mut world = World::new();
        assert_eq!(identity_of(&world, 1), None);
        set_identity(&mut world, 1, Some("ann".into()));
        set_identity(&mut world, 2, Some("bob".into()));
        assert_eq!(identity_of(&world, 1), Some("ann"));
        set_returned(&mut world, 1, true);
        assert!(has_returned(&world, 1) && !has_returned(&world, 2));
        set_identity(&mut world, 1, None);
        assert_eq!(identity_of(&world, 1), None);
        assert!(
            !has_returned(&world, 1),
            "the number is another player's next"
        );
        assert_eq!(identity_of(&world, 2), Some("bob"));
        assert_eq!(world.query::<&Identities>().count(), 1);
    }

    #[test]
    fn what_is_under_an_object_has_its_owner() {
        let mut world = World::new();
        let pawn = world.spawn_object(SpawnObject::new("pawn")).unwrap();
        let hand = SpawnObject::new("hand").with_parent(Some(pawn));
        let hand = world.spawn_object(hand).unwrap();
        assert_eq!(owner_of(&world, hand), None);
        set_owner(&mut world, pawn, Some(7));
        assert_eq!(owner_of(&world, hand), Some(7));
        set_owner(&mut world, hand, Some(8));
        assert_eq!(owner_of(&world, hand), Some(8));
        assert_eq!(owner_of(&world, pawn), Some(7));
        set_owner(&mut world, hand, None);
        set_owner(&mut world, pawn, None);
        assert_eq!(owner_of(&world, hand), None);
    }

    #[test]
    fn an_enabled_component_is_the_rule() {
        let mut world = World::new();
        let object = world.spawn_object(SpawnObject::new("door")).unwrap();
        assert!(rule(&world, object).is_none());
        let component = pulsar_world_registry::attach_value(
            &mut world,
            object,
            ReplicationComponent::default(),
        )
        .unwrap();
        let found = rule(&world, object).expect("it has one");
        assert!(found.replicated && found.seen_by == SeenBy::Nearby);
        attachments::set_enabled(&mut world, component, false);
        assert!(
            rule(&world, object).is_none(),
            "a disabled one says nothing"
        );
    }
}
