//! The `session::` natives every script has: hosting, joining and leaving a
//! multiplayer session, and asking how it stands.
//!
//! Hosting, joining and leaving are requests to the host, like
//! `game::load_level`: they happen after the script phase, and
//! `SessionStarted` / `SessionEnded` say how it went. These events reach the
//! level that is played and the game instance; the level usually changes right
//! after, so a game handles them in its game instance.

use pulsar_script_vm::{Host, NativeFn, NativeRegistration};

use super::game_natives::request;
use crate::game_control::HostRequest;
use crate::net::standing;

/// Called by [`new_runtime`](super::new_runtime) so the linker keeps this
/// module's registrations in every host that builds the engine's runtime.
pub(super) fn keep_linked() {}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("session::host")
                .doc(
                    "Host a multiplayer game: listen for players on `port` (0 for the \
                     project's) and start `level` (empty to start the level being played \
                     over). An empty `password` lets anyone join. The event `SessionStarted` \
                     says whether it worked, with an error text that is empty when it did.",
                )
                .attr("category", "Multiplayer")
                .attr("display_name", "Host Game")
                .attr("pin_type.level", "LevelPath")
                .params(["port", "password", "level"])
                .build(|port: i64, password: String, level: String| {
                    let Ok(port) = u16::try_from(port) else {
                        tracing::warn!(port, "session::host: a port is 0 to 65535");
                        return;
                    };
                    request("session::host", HostRequest::HostSession { port, password, level });
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("session::join")
                .doc(
                    "Join the multiplayer game at `address` (`host:port`, or the join code its \
                     host was given). The game goes on as it is until the server answers; then the current level ends and the \
                     server's loads. The event `SessionStarted` says whether it worked, with \
                     an error text that is empty when it did.",
                )
                .attr("category", "Multiplayer")
                .attr("display_name", "Join Game")
                .params(["address", "password"])
                .build(|address: String, password: String| {
                    if address.trim().is_empty() {
                        tracing::warn!("session::join: no address was given");
                        return;
                    }
                    let address = address.trim().to_owned();
                    request("session::join", HostRequest::JoinSession { address, password });
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("session::leave")
                .doc(
                    "Leave the multiplayer game, or stop hosting it, and go on alone in \
                     `level` (a main menu; empty to start the level being played over). Also \
                     gives up a join that has not been answered. The event `SessionEnded` \
                     follows, with an empty reason.",
                )
                .attr("category", "Multiplayer")
                .attr("display_name", "Leave Game")
                .attr("pin_type.level", "LevelPath")
                .params(["level"])
                .build(|level: String| {
                    request("session::leave", HostRequest::LeaveSession(level));
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("session::state")
                .doc(
                    "How the multiplayer session stands: `offline`, `hosting`, `joining`, \
                     `joined` or `lost` (the server is gone: leave to go on alone).",
                )
                .side_effect_free()
                .attr("category", "Multiplayer")
                .attr("display_name", "Get Session State")
                .build(|host: &mut Host<'_>| standing(host.world()).state.word().to_owned())
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("session::remote_players")
                .doc(
                    "On a server, how many players on other machines have joined; 0 elsewhere.",
                )
                .side_effect_free()
                .attr("category", "Multiplayer")
                .attr("display_name", "Get Remote Player Count")
                .build(|host: &mut Host<'_>| standing(host.world()).remote_players as i64)
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("session::join_code")
                .doc(
                    "The code that players in other homes give to Join Game to join the game \
                     hosted here, like `7KQ2-M9XD`. Empty when this game does not host, when the \
                     project has no relay (Project Settings, Multiplayer), and until the relay \
                     answered: the event `JoinCodeChanged` says when that is.",
                )
                .side_effect_free()
                .attr("category", "Multiplayer")
                .attr("display_name", "Get Join Code")
                .build(|host: &mut Host<'_>| {
                    let code = standing(host.world()).code;
                    code.map(|code| code.to_string()).unwrap_or_default()
                })
        },
    }
}
