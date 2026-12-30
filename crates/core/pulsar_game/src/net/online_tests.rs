//! Games that join by a code, through a relay on this machine.

use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use editor_task_queue::{ThreadRole, ThreadSpec};
use engine_backend::scene::lock::SceneLockExt as _;
use pulsar_content::ContentRoot;
use pulsar_net::relay::{Limits, Switchboard};

use super::tests::{game, run_until, write_level};
use super::{standing, SessionState, Standing};
use crate::tick::TickLoop;

/// A relay that serves until it is dropped.
struct Relay {
    address: String,
    stop: Arc<AtomicBool>,
    serving: Option<std::thread::JoinHandle<()>>,
}

impl Relay {
    fn start() -> Self {
        let mut socket = pulsar_net::game::bind(([127, 0, 0, 1], 0).into()).expect("a socket");
        let address = socket.local_addr().expect("bound").to_string();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let spec = ThreadSpec::new("test relay", ThreadRole::Io);
        let serving = editor_task_queue::spawn_thread(spec, move || {
            let mut board = Switchboard::new(Limits::default()).expect("entropy");
            let started = Instant::now();
            while !stopped.load(Ordering::Relaxed) {
                board.poll(&mut socket, started.elapsed().as_micros() as u64);
                std::thread::sleep(Duration::from_millis(1));
            }
        })
        .expect("a thread");
        Self {
            address,
            stop,
            serving: Some(serving),
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(serving) = self.serving.take() {
            let _ = serving.join();
        }
    }
}

fn stands(game: &TickLoop) -> Standing {
    standing(&game.scene_store.read_traced().world)
}

fn free_port() -> u16 {
    let socket = UdpSocket::bind("127.0.0.1:0").and_then(|socket| socket.local_addr());
    socket.expect("a port").port()
}

#[test]
fn a_game_is_joined_by_its_code() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().expect("a folder");
    write_level(project.path(), "menu.level", 1.0);
    write_level(project.path(), "arena.level", 2.0);
    let before = pulsar_content::current();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));
    let relay = Relay::start();
    let in_menu = || {
        let mut game = game();
        game.set_relay(relay.address.clone());
        game.request_level("menu.level");
        game.tick_once();
        game
    };

    let mut games = vec![in_menu(), in_menu()];
    let port = free_port();
    games[0].host_session(port, "secret", "arena.level");
    run_until(&mut games, "the host has a code", |g| {
        stands(&g[0]).code.is_some()
    });
    let code = games[0].join_code().expect("it has one").to_string();

    // As a player may type it.
    games[1].join_session(&code.to_lowercase(), "secret", None);
    assert_eq!(stands(&games[1]).state, SessionState::Joining);
    run_until(&mut games, "the player is in the host's level", |g| {
        stands(&g[1]).state == SessionState::Joined && g[1].current_level() == Some("arena.level")
    });
    assert_eq!(stands(&games[1]).code, None, "only a host has one");
    run_until(&mut games, "the host counts them", |g| {
        stands(&g[0]).remote_players == 1
    });

    // Who knows the address needs no code.
    games.push(in_menu());
    games[2].join_session(&format!("127.0.0.1:{port}"), "secret", None);
    run_until(&mut games, "a player joins by address too", |g| {
        stands(&g[2]).state == SessionState::Joined
    });

    // The code ends with the session.
    games[0].leave_session("menu.level");
    assert_eq!(stands(&games[0]).code, None);
    games[1].leave_session("menu.level");
    games[1].join_session(&code, "secret", None);
    run_until(&mut games, "nobody has that code", |g| {
        stands(&g[1]).state == SessionState::Offline
    });
    pulsar_content::set_current(before);
}

#[test]
fn without_a_relay_there_are_no_codes() {
    let mut game = game();
    game.set_relay(String::new());
    assert_eq!(game.relay(), None);
    game.join_session("7KQ2-M9XD", "", None);
    assert_eq!(stands(&game).state, SessionState::Offline);
    let error = game.connect("7KQ2-M9XD", None).expect_err("no relay");
    assert!(error.contains("need a relay"), "{error}");
}
