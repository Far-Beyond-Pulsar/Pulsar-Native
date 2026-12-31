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
use crate::net::{found, standing, FoundGames};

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
                    "Join the multiplayer game at `address`: `host:port`, the join code its host \
                     was given, or what `GamesFound` or `InvitationAccepted` brought. The game goes on as it is until the server answers; then the current level ends and the \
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
            NativeFn::builder("session::remove_player")
                .doc(
                    "On the server of a multiplayer game: have a player leave, by their \
                     number. Their `SessionEnded` event has the `reason` as its error text. \
                     They may join again. A player's machine cannot do this.",
                )
                .attr("category", "Multiplayer")
                .attr("display_name", "Remove Player")
                .params(["player", "reason"])
                .build(|player: i64, reason: String| {
                    let for_good = false;
                    let remove = HostRequest::RemovePlayer { player, reason, for_good };
                    request("session::remove_player", remove);
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("session::refuse_player")
                .doc(
                    "The same as Remove Player, and the server does not let them in again, also \
                     after it restarts, until Allow Player. It knows them by their identity, \
                     which a player who deletes the game's files loses.",
                )
                .attr("category", "Multiplayer")
                .attr("display_name", "Refuse Player")
                .params(["player", "reason"])
                .build(|player: i64, reason: String| {
                    let for_good = true;
                    let remove = HostRequest::RemovePlayer { player, reason, for_good };
                    request("session::refuse_player", remove);
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("session::allow_player")
                .doc(
                    "On the server: let a player in again who was refused, by their identity \
                     (Get Player Identity). In a world on several servers this is said to the \
                     gateways instead.",
                )
                .attr("category", "Multiplayer")
                .attr("display_name", "Allow Player")
                .params(["identity"])
                .build(|identity: String| {
                    request("session::allow_player", HostRequest::AllowPlayer(identity));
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
                    "What players give to Join Game to join the game hosted here without \
                     knowing its address, like `7KQ2-M9XD`. Empty when this game does not \
                     host, when no session service is set up (Project Settings, \
                     Multiplayer), and until the service answered: the event \
                     `JoinCodeChanged` says when that is.",
                )
                .side_effect_free()
                .attr("category", "Multiplayer")
                .attr("display_name", "Get Join Code")
                .build(|host: &mut Host<'_>| {
                    standing(host.world()).code.unwrap_or_default()
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("session::find")
                .doc("Look for games to join, with the project's session service. The event `GamesFound` answers, and `session::found_games` has the games.")
                .attr("category", "Multiplayer")
                .attr("display_name", "Find Games")
                .build(|| request("session::find", HostRequest::FindSessions))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("session::ask")
                .doc("Ask the server at `address` what it is, without joining. The event `ServerAnswered` answers.")
                .attr("category", "Multiplayer")
                .attr("display_name", "Ask Server")
                .params(["address"])
                .build(|address: String| {
                    request("session::ask", HostRequest::AskServer(address));
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("session::found_version")
                .doc("The version of the game's build at the found game at `address`; empty when the service does not say.")
                .side_effect_free()
                .attr("category", "Multiplayer")
                .attr("display_name", "Get Found Game Version")
                .params(["address"])
                .build(|host: &mut Host<'_>, address: String| {
                    let game = found(host.world(), &address);
                    game.map(|game| game.version.clone()).unwrap_or_default()
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("session::invite")
                .doc("Let the player choose friends to invite to this session, in the window of the session service.")
                .attr("category", "Multiplayer")
                .attr("display_name", "Invite Friends")
                .build(|| request("session::invite", HostRequest::InviteFriends))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("session::found_games")
                .doc("The games that the last Find Games found, each as the address that Join Game takes.")
                .side_effect_free()
                .attr("category", "Multiplayer")
                .attr("display_name", "Get Found Games")
                .build(|host: &mut Host<'_>| -> Vec<String> {
                    let mut games = host.world().query::<&FoundGames>();
                    let games = games.next().map(|(_, FoundGames(games))| games);
                    let games = games.into_iter().flatten();
                    games.map(|game| game.address.clone()).collect()
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("session::found_name")
                .doc("What a list calls the found game at `address`, such as its host.")
                .side_effect_free()
                .attr("category", "Multiplayer")
                .attr("display_name", "Get Found Game Name")
                .params(["address"])
                .build(|host: &mut Host<'_>, address: String| {
                    let game = found(host.world(), &address);
                    game.map(|game| game.name.clone()).unwrap_or_default()
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("session::found_level")
                .doc("The level of the found game at `address`.")
                .side_effect_free()
                .attr("category", "Multiplayer")
                .attr("display_name", "Get Found Game Level")
                .params(["address"])
                .build(|host: &mut Host<'_>, address: String| {
                    let game = found(host.world(), &address);
                    game.map(|game| game.level.clone()).unwrap_or_default()
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("session::found_players")
                .doc("How many players are in the found game at `address`.")
                .side_effect_free()
                .attr("category", "Multiplayer")
                .attr("display_name", "Get Found Game Players")
                .params(["address"])
                .build(|host: &mut Host<'_>, address: String| {
                    let game = found(host.world(), &address);
                    game.map(|game| game.players as i64).unwrap_or_default()
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("session::found_max_players")
                .doc("How many players the found game at `address` takes.")
                .side_effect_free()
                .attr("category", "Multiplayer")
                .attr("display_name", "Get Found Game Max Players")
                .params(["address"])
                .build(|host: &mut Host<'_>, address: String| {
                    let game = found(host.world(), &address);
                    game.map(|game| game.max_players as i64).unwrap_or_default()
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("session::found_has_password")
                .doc("Whether joining the found game at `address` takes a password.")
                .side_effect_free()
                .attr("category", "Multiplayer")
                .attr("display_name", "Does Found Game Have Password")
                .params(["address"])
                .build(|host: &mut Host<'_>, address: String| {
                    let game = found(host.world(), &address);
                    game.map(|game| game.password).unwrap_or_default()
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("session::found_ping")
                .doc("Milliseconds to the found game at `address` and back; -1 when that is not known.")
                .side_effect_free()
                .attr("category", "Multiplayer")
                .attr("display_name", "Get Found Game Ping")
                .params(["address"])
                .build(|host: &mut Host<'_>, address: String| {
                    let game = found(host.world(), &address);
                    game.and_then(|game| game.ping_ms).map_or(-1, i64::from)
                })
        },
    }
}
