//! The `game::` natives about the players: who plays, whose an object is and
//! what somebody controls. Players go by a number: 0 is who plays in a game
//! without a network or in the one that hosts, the others have the number the
//! server gave them.

use pulsar_class::replication::{self, Owner, PlayerId};
use pulsar_scenedb::{Entity, World};
use pulsar_script_vm::{Host, NativeFn, NativeRegistration, ScriptError};
use pulsar_traits::builtin::{PLAYER_CHARACTER_ROLE, PLAYER_CONTROLLER_ROLE};

use super::commands::WorldCommand;
use super::game_natives::command;
use crate::roles::RoleEntity;

/// Called by [`new_runtime`](super::new_runtime) so the linker keeps this
/// module's registrations in every host that builds the engine's runtime.
pub(super) fn keep_linked() {}

/// What [`game::owner_of`](self) says of an object that is no player's.
const NOBODY: PlayerId = -1;

/// The session's object for `role`, of a controller or a character that of
/// `player` (`None`: the one at this machine), or none.
pub(super) fn role_entity(world: &World, role: &str, player: Option<PlayerId>) -> Entity {
    let player = player.unwrap_or_else(|| replication::local_player(world));
    let players = crate::roles::is_players(role);
    let theirs = |entity| {
        let owner = world.get::<Owner>(entity);
        owner.is_none_or(|owner| owner.0 == player)
    };
    world
        .query::<&RoleEntity>()
        .find(|(entity, marker)| marker.role == role && (!players || theirs(*entity)))
        .map_or(Entity::DANGLING, |(entity, _)| entity)
}

/// The player whose object runs `host`'s script.
fn asking(host: &Host<'_>) -> Option<PlayerId> {
    replication::owner_of(host.world(), host.bound_entity()?)
}

/// `entity`, or the calling object when none is given: a node with nothing
/// connected to it is about the object its graph is of.
fn or_this(host: &Host<'_>, entity: Entity) -> Entity {
    if entity == Entity::DANGLING {
        host.entity
    } else {
        entity
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::controller")
                .doc(
                    "The local player's controller object: send it events or get its \
                     components. A null entity when the level names none, or before it spawned.",
                )
                .side_effect_free()
                .attr("category", "Game")
                .attr("display_name", "Get Player Controller")
                .build(|host: &mut Host<'_>| role_entity(host.world(), PLAYER_CONTROLLER_ROLE, None))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::player")
                .doc(
                    "The local player's character object: send it events or get its components. \
                     A null entity when the level names none, or before it spawned, and always \
                     on a dedicated server, where nobody plays.",
                )
                .side_effect_free()
                .attr("category", "Game")
                .attr("display_name", "Get Player Character")
                .build(|host: &mut Host<'_>| role_entity(host.world(), PLAYER_CHARACTER_ROLE, None))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::controller_of")
                .doc(
                    "The controller object of a player. In a multiplayer game the server has \
                     everyone's, a player's machine only its own. A null entity when there is \
                     none.",
                )
                .side_effect_free()
                .attr("category", "Players")
                .attr("display_name", "Get Controller of Player")
                .params(["player"])
                .build(|host: &mut Host<'_>, player: i64| {
                    role_entity(host.world(), PLAYER_CONTROLLER_ROLE, Some(player))
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::character_of")
                .doc(
                    "The character object of a player. In a multiplayer game the server has \
                     everyone's, a player's machine only its own. A null entity when there is \
                     none.",
                )
                .side_effect_free()
                .attr("category", "Players")
                .attr("display_name", "Get Character of Player")
                .params(["player"])
                .build(|host: &mut Host<'_>, player: i64| {
                    role_entity(host.world(), PLAYER_CHARACTER_ROLE, Some(player))
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::local_player")
                .doc(
                    "The number of the player at this machine: 0 in a game without a network \
                     and in the one that hosts, else what the server gave them.",
                )
                .side_effect_free()
                .attr("category", "Players")
                .attr("display_name", "Get Local Player")
                .build(|host: &mut Host<'_>| replication::local_player(host.world()))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::player_identity")
                .doc(
                    "What stays the same about a player from one session to the next, unlike \
                     their number: 32 letters and digits that only their machine can show. Keep \
                     what you store about a player under it. In a multiplayer game the server \
                     knows everyone's, a player's machine only its own. Empty for nobody and in \
                     a game without a network.",
                )
                .side_effect_free()
                .attr("category", "Players")
                .attr("display_name", "Get Player Identity")
                .params(["player"])
                .build(|host: &mut Host<'_>, player: i64| {
                    let identity = replication::identity_of(host.world(), player);
                    identity.unwrap_or_default().to_owned()
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::has_played_before")
                .doc(
                    "Whether a player joined with what they had when they played this level \
                     before: their character, what it carries, where it was. Ask it before you \
                     give a player what everyone starts with. The server knows it, a player's \
                     machine does not.",
                )
                .side_effect_free()
                .attr("category", "Players")
                .attr("display_name", "Has Played Before")
                .params(["player"])
                .build(|host: &mut Host<'_>, player: i64| {
                    replication::has_returned(host.world(), player)
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::owner_of")
                .doc(
                    "The number of the player an object belongs to (it or an object above it), \
                     or -1 when it is no player's. With none given it is about the calling \
                     object. A player's machine knows only of what is theirs.",
                )
                .side_effect_free()
                .attr("category", "Players")
                .attr("display_name", "Get Owner")
                .params(["entity"])
                .build(|host: &mut Host<'_>, entity: Entity| {
                    let entity = or_this(host, entity);
                    replication::owner_of(host.world(), entity).unwrap_or(NOBODY)
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::is_mine")
                .doc(
                    "Whether an object belongs to the player at this machine: true for their \
                     own character. With none given it is about the calling object. Branch on \
                     this for what only they see or hear.",
                )
                .side_effect_free()
                .attr("category", "Players")
                .attr("display_name", "Is Mine")
                .params(["entity"])
                .build(|host: &mut Host<'_>, entity: Entity| {
                    let entity = or_this(host, entity);
                    let world = host.world();
                    replication::owner_of(world, entity) == Some(replication::local_player(world))
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::set_owner")
                .doc(
                    "Give an object, with everything under it, to a player (-1: to nobody). \
                     They get its owner-only variables and may call its events that run on the \
                     server. The server decides this; elsewhere it does nothing.",
                )
                .attr("category", "Players")
                .attr("display_name", "Set Owner")
                .params(["entity", "player"])
                .build(|host: &mut Host<'_>, entity: Entity, player: i64| {
                    if replication::has_authority(host.world()) {
                        let owner = (player != NOBODY).then_some(player);
                        replication::set_owner(host.world_mut()?, entity, owner);
                    }
                    Ok::<_, ScriptError>(())
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::respawn_player")
                .doc(
                    "Destroy the player's character, if it is still there, and spawn a new one \
                     at the spawn point (Set Spawn Point, else the level's start), possessed \
                     again. The new one has its class's values, so full health. The player is \
                     the one the calling object belongs to, else the local one. Delay it from \
                     the game mode, not from the dying character, whose script ends with it. In \
                     a multiplayer game the server does it.",
                )
                .attr("category", "Game")
                .attr("display_name", "Respawn Player")
                .build(|host: &mut Host<'_>| {
                    let player = asking(host);
                    command("game::respawn_player", WorldCommand::RespawnPlayer { player });
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::respawn")
                .doc(
                    "Respawn Player, for the player with this number.",
                )
                .attr("category", "Players")
                .attr("display_name", "Respawn a Player")
                .params(["player"])
                .build(|player: i64| {
                    let player = Some(player);
                    command("game::respawn", WorldCommand::RespawnPlayer { player });
                })
        },
    }
}
