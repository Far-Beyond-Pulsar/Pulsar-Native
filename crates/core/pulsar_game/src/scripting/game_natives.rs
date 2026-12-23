//! The `game::` natives every script has: loading a level, the input mode,
//! the frame rate cap, quitting and the game instance.
//!
//! All but the last are requests to the host: like `world::spawn`, a native
//! only queues them on the running driver frame, and the tick loop applies
//! them after the script phase (a level load starts at the next tick). They
//! work the same in a packaged game, in Play-in-Editor and headless (where
//! the input mode changes no cursor).
//!
//! Two parameters carry a `pin_type.<parameter>` attribute: the name of a
//! reflected type whose property editor a node editor offers for the pin's
//! literal value (the level picker, the input mode choice). Scripts see a
//! plain string either way.

use pulsar_scenedb::Entity;
use pulsar_script_vm::{Host, NativeFn, NativeRegistration};

use super::commands::{queue, WorldCommand};
use super::driver::GameInstanceEntity;
use crate::game_control::{HostRequest, InputMode};
use crate::roles::RoleEntity;
use pulsar_traits::builtin::{
    GAME_MODE_ROLE, GAME_STATE_ROLE, PLAYER_CHARACTER_ROLE, PLAYER_CONTROLLER_ROLE,
};

/// Called by [`new_runtime`](super::new_runtime) so the linker keeps this
/// module's registrations in every host that builds the engine's runtime.
pub(super) fn keep_linked() {}

/// Queue `request` on the running driver frame; warn outside one.
pub(crate) fn request(native: &str, request: HostRequest) {
    if !queue(WorldCommand::Host(request)) {
        tracing::warn!("{native} called outside a script driver frame; ignored");
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::load_level")
                .doc(
                    "Switch to a level (project-relative, `scene/menu.level`). It is read while \
                     the current level runs on; then the current level ends completely (its \
                     objects, roles, scripts and physics) and the new one loads a few \
                     milliseconds a frame. The game instance and its widgets stay. A level the \
                     player left earlier is as they left it (Forget Level makes it start over); \
                     loading the current level restarts it. A level that cannot be read leaves \
                     the current one as it is.",
                )
                .attr("category", "Game")
                .attr("display_name", "Load Level")
                .attr("pin_type.level", "LevelPath")
                .params(["level"])
                .build(|level: String| {
                    if level.trim().is_empty() {
                        tracing::warn!("game::load_level: no level was named; nothing loads");
                        return;
                    }
                    request("game::load_level", HostRequest::LoadLevel(level));
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::set_input_mode")
                .doc(
                    "`Game`: gameplay input; a click captures the cursor. `UI`: the cursor is \
                     shown and free, a click does not capture it, and gameplay input (look, \
                     move, actions, the free camera) is not read; widgets get the pointer, and \
                     scripts still hear raw key events. It stays across level loads.",
                )
                .attr("category", "Game")
                .attr("display_name", "Set Input Mode")
                .attr("pin_type.mode", "InputModeName")
                .params(["mode"])
                .build(|mode: String| match InputMode::parse(&mode) {
                    Some(mode) => request("game::set_input_mode", HostRequest::SetInputMode(mode)),
                    None => tracing::warn!(
                        mode = %mode,
                        "game::set_input_mode: the mode is `Game` or `UI`; unchanged"
                    ),
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::set_frame_rate_cap")
                .doc(
                    "Draw at most this many frames a second (an options menu, saving power, \
                     leaving the GPU to a second copy); 0 removes the cap, leaving the \
                     display's vsync. It replaces the project's `Frame Rate Cap` setting until \
                     the game ends. Only a standalone game's windows are capped.",
                )
                .attr("category", "Game")
                .attr("display_name", "Set Frame Rate Cap")
                .params(["fps"])
                .build(|fps: i64| {
                    let fps = u32::try_from(fps.max(0)).unwrap_or(u32::MAX);
                    request("game::set_frame_rate_cap", HostRequest::SetFrameRateCap(fps));
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::quit")
                .doc(
                    "End the game: the window closes, Play-in-Editor stops, a headless run \
                     ends. Every script gets its end_play; the game instance's on_shutdown \
                     runs last.",
                )
                .attr("category", "Game")
                .attr("display_name", "Quit Game")
                .build(|| request("game::quit", HostRequest::Quit))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::instance")
                .doc(
                    "The game instance's entity (send it events, call its trait methods); a \
                     null entity when the project has none.",
                )
                .side_effect_free()
                .attr("category", "Game")
                .attr("display_name", "Get Game Instance")
                .build(|host: &mut Host<'_>| {
                    host.world()
                        .query::<&GameInstanceEntity>()
                        .next()
                        .map_or(Entity::DANGLING, |(entity, _)| entity)
                })
        },
    }
}

/// Queue a gameplay command on the running driver frame; warn outside one.
fn command(native: &str, command: WorldCommand) {
    if !queue(command) {
        tracing::warn!("{native} called outside a script driver frame; ignored");
    }
}

/// The session's object for `role`, or none.
fn role_entity(host: &mut Host<'_>, role: &str) -> Entity {
    host.world()
        .query::<&RoleEntity>()
        .find(|(_, marker)| marker.role == role)
        .map_or(Entity::DANGLING, |(entity, _)| entity)
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::mode")
                .doc(
                    "The level's game mode object (the match rules): send it events or get its components. A null entity \
                     when the level names none, or before it spawned.",
                )
                .side_effect_free()
                .attr("category", "Game")
                .attr("display_name", "Get Game Mode")
                .build(|host: &mut Host<'_>| role_entity(host, GAME_MODE_ROLE))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::state")
                .doc(
                    "The level's game state object (score and other shared state): send it events or get its components. A null entity \
                     when the level names none, or before it spawned.",
                )
                .side_effect_free()
                .attr("category", "Game")
                .attr("display_name", "Get Game State")
                .build(|host: &mut Host<'_>| role_entity(host, GAME_STATE_ROLE))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::controller")
                .doc(
                    "The local player's controller object: send it events or get its components. A null entity \
                     when the level names none, or before it spawned.",
                )
                .side_effect_free()
                .attr("category", "Game")
                .attr("display_name", "Get Player Controller")
                .build(|host: &mut Host<'_>| role_entity(host, PLAYER_CONTROLLER_ROLE))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::player")
                .doc(
                    "The local player's character object: send it events or get its components. A null entity \
                     when the level names none, or before it spawned.",
                )
                .side_effect_free()
                .attr("category", "Game")
                .attr("display_name", "Get Player Character")
                .build(|host: &mut Host<'_>| role_entity(host, PLAYER_CHARACTER_ROLE))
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
                     again. The new one has its class's values, so full health. Delay it from \
                     the game mode, not from the dying character, whose script ends with it.",
                )
                .attr("category", "Game")
                .attr("display_name", "Respawn Player")
                .build(|| command("game::respawn_player", WorldCommand::RespawnPlayer))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::set_spawn_point")
                .doc(
                    "Where the player's character spawns from now on in this level (a \
                     checkpoint), in metres. Loading a level forgets it.",
                )
                .attr("category", "Game")
                .attr("display_name", "Set Spawn Point")
                .params(["x", "y", "z"])
                .build(|x: f64, y: f64, z: f64| {
                    if [x, y, z].iter().all(|v| v.is_finite()) {
                        command(
                            "game::set_spawn_point",
                            WorldCommand::SetSpawnPoint { position: [x, y, z] },
                        );
                    } else {
                        tracing::warn!("game::set_spawn_point: the position is not finite; unchanged");
                    }
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::end_match")
                .doc(
                    "Win or lose: scripts hear On MatchEnded with `won`. Only the first call \
                     counts until the level is loaded again. Nothing stops by itself: show a \
                     screen, set the input mode, or Restart Level.",
                )
                .attr("category", "Game")
                .attr("display_name", "End Match")
                .params(["won"])
                .build(|won: bool| command("game::end_match", WorldCommand::EndMatch { won }))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::restart_level")
                .doc(
                    "Load the level being played again from its file: its objects, roles and \
                     their variables start over. The game instance keeps its own.",
                )
                .attr("category", "Game")
                .attr("display_name", "Restart Level")
                .build(|| request("game::restart_level", HostRequest::RestartLevel))
        },
    }
}
