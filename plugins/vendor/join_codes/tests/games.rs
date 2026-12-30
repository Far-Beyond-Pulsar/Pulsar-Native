//! Two games that have this plugin, as a project links it, and a relay on this
//! machine.

use std::net::UdpSocket;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use editor_task_queue::{ThreadRole, ThreadSpec};
use join_codes::{Limits, Switchboard};
// Links the plugin.
use join_codes_plugin as _;
use pulsar_core::TickMode;
use pulsar_game::net::NetRole;
use pulsar_game::tick::TickLoop;

fn game() -> TickLoop {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    TickLoop::new(TickMode::default(), 0)
}

fn run_until(games: &mut [TickLoop], what: &str, done: impl Fn(&[TickLoop]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(games) {
        assert!(Instant::now() < deadline, "timed out: {what}");
        for game in games.iter_mut() {
            game.tick_once();
        }
        std::thread::sleep(Duration::from_millis(3));
    }
}

#[test]
fn a_game_is_joined_by_its_code() {
    let mut socket: UdpSocket = pulsar_net::game::bind(([127, 0, 0, 1], 0).into()).unwrap();
    let relay = socket.local_addr().unwrap().to_string();
    // SAFETY: this binary has one test, and no other thread runs yet.
    unsafe { std::env::set_var("PULSAR_JOIN_RELAY", &relay) };
    let over = Arc::new(AtomicBool::new(false));
    let stop = over.clone();
    let serving =
        editor_task_queue::spawn_thread(ThreadSpec::new("relay", ThreadRole::Io), move || {
            let mut board = Switchboard::new(Limits::default()).unwrap();
            let started = Instant::now();
            while !stop.load(Ordering::Relaxed) {
                board.poll(&mut socket, started.elapsed().as_micros() as u64);
                std::thread::sleep(Duration::from_millis(1));
            }
            board.load()
        })
        .unwrap();

    let mut games = vec![game(), game()];
    games[0]
        .host(([127, 0, 0, 1], 0).into(), Some("secret"))
        .unwrap();
    run_until(&mut games[..1], "the host has a code", |g| {
        g[0].join_code().is_some()
    });
    let code = games[0].join_code().unwrap().to_lowercase();
    games[1].connect(&code, Some("secret")).unwrap();
    assert_eq!(games[1].net_role(), NetRole::Client);
    run_until(&mut games, "the player is in the game", |g| {
        g.iter().all(|game| game.net_status().peers == 1)
    });

    over.store(true, Ordering::Relaxed);
    assert_eq!(serving.join().unwrap().games, 1);
}
