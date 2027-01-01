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
use pulsar_script_vm::{Host, NativeFn, NativeRegistration, ScriptError};

use super::commands::{queue, WorldCommand};
use super::driver::match_state::MatchClock;
use super::driver::GameInstanceEntity;
use super::graphics_natives::control;
use crate::game_control::{HostRequest, InputMode};
use pulsar_traits::builtin::{GAME_MODE_ROLE, GAME_STATE_ROLE};
use pulsar_world_registry::pulsar_scene_model::presentation;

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
            NativeFn::builder("game::set_spectating")
                .doc(
                    "Make the player here a spectator: a free camera takes over from where \
                     they look (WASD, Space and Shift move, the mouse looks) and their \
                     character hears no input. Off again, they look through the character. \
                     A level load ends it.",
                )
                .attr("category", "Game")
                .attr("display_name", "Set Spectating")
                .params(["spectating"])
                .build(|spectating: bool| {
                    request(
                        "game::set_spectating",
                        HostRequest::SetSpectating(spectating),
                    )
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::set_cursor_free")
                .doc(
                    "For a game whose player points with the mouse: while on, a click in the \
                     `Game` input mode neither hides nor captures the cursor, and `MouseMoved` \
                     carries its position. It stays across level loads.",
                )
                .attr("category", "Game")
                .attr("display_name", "Set Cursor Free")
                .params(["free"])
                .build(|free: bool| {
                    request("game::set_cursor_free", HostRequest::SetCursorFree(free));
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::set_cursor_held")
                .doc(
                    "For the length of a drag (orbiting a camera): while on, the cursor is \
                     hidden and held where it is, and `MouseMoved` goes on with `dx` and `dy`. \
                     It is let go when the window's focus changes, on Escape, on a \
                     switch to the `UI` input mode and when a level loads.",
                )
                .attr("category", "Game")
                .attr("display_name", "Set Cursor Held")
                .params(["held"])
                .build(|held: bool| {
                    request("game::set_cursor_held", HostRequest::SetCursorHeld(held));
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
            NativeFn::builder("game::set_paused")
                .doc(
                    "Pause the game, or go on. While paused, game time stands still: physics, \
                     animation, timers and `wait` do not move, `tick` gets a delta of 0, and \
                     input actions that do not work while paused are silent. Menus, events and \
                     saving go on (show the menu and set the input mode to `UI` yourself). A \
                     level load ends the pause. A client of a multiplayer game cannot pause it.",
                )
                .attr("category", "Game")
                .attr("display_name", "Set Game Paused")
                .params(["paused"])
                .build(|host: &mut Host<'_>, paused: bool| -> Result<(), ScriptError> {
                    if !pulsar_class::replication::has_authority(host.world()) {
                        tracing::warn!("game::set_paused: only the server can pause the game");
                        return Ok(());
                    }
                    presentation::of(host.world_mut()?).set_game_paused(paused);
                    Ok(())
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::is_paused")
                .doc("Whether the game is paused (`game::set_paused`).")
                .side_effect_free()
                .attr("category", "Game")
                .attr("display_name", "Is Game Paused")
                .build(|host: &mut Host<'_>| {
                    presentation::get(host.world()).is_some_and(|p| p.game_paused())
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::set_time_scale")
                .doc(
                    "Run game time at this factor: 1 is normal, 0.5 half speed, 2 twice as \
                     fast. Physics, animation, timers, Delay, `tick`'s delta, cutscenes and \
                     the pitch of sounds follow it; voice chat, play time in saves and level \
                     streaming do not. It is kept from 0.0001 to 100, so 0 or less is nearly \
                     still (use Set Game Paused to stop), and a value that is not a finite \
                     number gives 1. A level load sets it back to 1. It multiplies with a \
                     cutscene's time dilation. A client of a multiplayer game cannot set it, \
                     and a server does not send it to clients.",
                )
                .attr("category", "Game")
                .attr("display_name", "Set Time Scale")
                .params(["scale"])
                .build(|host: &mut Host<'_>, scale: f64| -> Result<(), ScriptError> {
                    if !pulsar_class::replication::has_authority(host.world()) {
                        tracing::warn!(
                            "game::set_time_scale: only the server can set the time scale"
                        );
                        return Ok(());
                    }
                    presentation::of(host.world_mut()?).set_game_time_scale(scale as f32);
                    Ok(())
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::time_scale")
                .doc(
                    "The factor `game::set_time_scale` set, 1 until then. A cutscene's time \
                     dilation is not part of it.",
                )
                .side_effect_free()
                .attr("category", "Game")
                .attr("display_name", "Get Time Scale")
                .build(|host: &mut Host<'_>| {
                    presentation::get(host.world())
                        .map_or(1.0, |p| f64::from(p.game_time_scale()))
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
            NativeFn::builder("game::load_progress")
                .doc(
                    "How much of the level that was asked for is loaded, from 0 to 1. It is 1 \
                     while no level is on its way. A game instance hears of every change in On \
                     Loading Progress, also while nothing else runs.",
                )
                .side_effect_free()
                .attr("category", "Game")
                .attr("display_name", "Get Load Progress")
                .build(|host: &mut Host<'_>| f64::from(control(host).load_progress()))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::is_loading")
                .doc(
                    "Whether a level that was asked for is on its way, also while the level \
                     before it is still played.",
                )
                .side_effect_free()
                .attr("category", "Game")
                .attr("display_name", "Is Loading Level")
                .build(|host: &mut Host<'_>| control(host).is_loading())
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

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::has_authority")
                .doc(
                    "Whether this copy of the game decides what happens: true on the server \
                     and in a game without a network, false on a player's machine that joined \
                     a server. Scripts run on both; branch on this so that rules (damage, \
                     score, spawning) run once, on the server, and players see the result \
                     through replicated variables.",
                )
                .side_effect_free()
                .attr("category", "Game")
                .attr("display_name", "Has Authority")
                .build(|host: &mut Host<'_>| {
                    pulsar_class::replication::has_authority(host.world())
                })
        },
    }
}

/// Queue a gameplay command on the running driver frame; warn outside one.
pub(super) fn command(native: &str, command: WorldCommand) {
    if !queue(command) {
        tracing::warn!("{native} called outside a script driver frame; ignored");
    }
}

fn match_clock(host: &Host<'_>) -> Option<MatchClock> {
    host.world()
        .query::<&MatchClock>()
        .next()
        .map(|(_, clock)| clock.clone())
}

/// The session's object for `role`, or none.
fn role_entity(host: &mut Host<'_>, role: &str) -> Entity {
    super::player_natives::role_entity(host.world(), role, None)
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
            NativeFn::builder("game::set_player_spawn_point")
                .doc(
                    "Where one player's character spawns from now on in this level (their own \
                     checkpoint), in metres. It comes before Set Spawn Point. The server decides \
                     this. Loading a level forgets it.",
                )
                .attr("category", "Players")
                .attr("display_name", "Set Player Spawn Point")
                .params(["player", "x", "y", "z"])
                .build(|player: i64, x: f64, y: f64, z: f64| {
                    if [x, y, z].iter().all(|v| v.is_finite()) {
                        command(
                            "game::set_player_spawn_point",
                            WorldCommand::SetPlayerSpawnPoint {
                                player,
                                position: [x, y, z],
                            },
                        );
                    } else {
                        tracing::warn!(
                            "game::set_player_spawn_point: the position is not finite; unchanged"
                        );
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
            NativeFn::builder("game::set_match_phase")
                .doc(
                    "Move the match to another phase, by a name of your own such as waiting, \
                     warmup or overtime. A match starts in playing, and End Match moves it to \
                     over. Scripts on every machine hear On MatchPhaseChanged. The server \
                     decides this, and the level needs a game mode. A phase stops nothing and \
                     does not reset Get Match Time.",
                )
                .attr("category", "Game")
                .attr("display_name", "Set Match Phase")
                .params(["phase"])
                .build(|phase: String| {
                    command("game::set_match_phase", WorldCommand::SetMatchPhase { phase })
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::match_phase")
                .doc(
                    "The match's phase: playing until Set Match Phase or End Match says \
                     otherwise. Empty in a level with no game mode, and on a client before \
                     the server told it.",
                )
                .side_effect_free()
                .attr("category", "Game")
                .attr("display_name", "Get Match Phase")
                .build(|host: &mut Host<'_>| -> String {
                    match_clock(host).map_or_else(String::new, |clock| clock.phase)
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::match_phase_time")
                .doc(
                    "Seconds since the match's phase began; 0 in a level with no game mode. \
                     Use it for a warmup or overtime countdown.",
                )
                .side_effect_free()
                .attr("category", "Game")
                .attr("display_name", "Get Match Phase Time")
                .build(|host: &mut Host<'_>| -> f64 {
                    let now = host.time;
                    match_clock(host).map_or(0.0, |clock| clock.phase_elapsed(now))
                })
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

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::match_time")
                .doc(
                    "Seconds since the level's game mode started, stopping when the match \
                     ends; 0 in a level with no game mode.",
                )
                .side_effect_free()
                .attr("category", "Game")
                .attr("display_name", "Get Match Time")
                .build(|host: &mut Host<'_>| -> f64 {
                    let now = host.time;
                    match_clock(host).map_or(0.0, |clock| clock.elapsed(now))
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::match_over")
                .doc(
                    "Whether End Match was called in this level.",
                )
                .side_effect_free()
                .attr("category", "Game")
                .attr("display_name", "Is Match Over")
                .build(|host: &mut Host<'_>| -> bool {
                    match_clock(host).is_some_and(|clock| clock.ended.is_some())
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::match_won")
                .doc(
                    "True once the match ended in a win; false while it runs and after a loss.",
                )
                .side_effect_free()
                .attr("category", "Game")
                .attr("display_name", "Was Match Won")
                .build(|host: &mut Host<'_>| -> bool {
                    match_clock(host)
                        .and_then(|clock| clock.ended)
                        .is_some_and(|(_, won)| won)
                })
        },
    }
}

#[cfg(test)]
mod tests {
    use pulsar_scenedb::World;
    use pulsar_script_vm::{NativeRegistry, Value};

    use super::*;

    fn call(world: &mut World, name: &str, args: &mut [Value]) -> Value {
        let registry = NativeRegistry::with_engine_natives();
        let me = world.spawn();
        let native = registry.get(name).expect("registered");
        native
            .call(&mut Host::new(world, me), args)
            .expect("the call works")
    }

    fn factor(world: &World) -> f32 {
        presentation::get(world).map_or(1.0, |p| p.time_scale())
    }

    #[test]
    fn a_script_sets_and_reads_the_time_scale() {
        let mut world = World::new();
        assert_eq!(
            call(&mut world, "game::time_scale", &mut []),
            Value::Float(1.0)
        );
        call(
            &mut world,
            "game::set_time_scale",
            &mut [Value::Float(0.25)],
        );
        assert_eq!(factor(&world), 0.25);
        assert_eq!(
            call(&mut world, "game::time_scale", &mut []),
            Value::Float(0.25)
        );
        call(
            &mut world,
            "game::set_time_scale",
            &mut [Value::Float(-1.0)],
        );
        assert_eq!(factor(&world), presentation::MIN_TIME_SCALE);
        call(
            &mut world,
            "game::set_time_scale",
            &mut [Value::Float(f64::NAN)],
        );
        assert_eq!(factor(&world), 1.0);
    }

    #[test]
    fn a_client_cannot_set_the_time_scale() {
        let mut world = World::new();
        pulsar_class::replication::mirror_server(&mut world, 1);
        call(&mut world, "game::set_time_scale", &mut [Value::Float(0.5)]);
        assert_eq!(factor(&world), 1.0);
    }
}
