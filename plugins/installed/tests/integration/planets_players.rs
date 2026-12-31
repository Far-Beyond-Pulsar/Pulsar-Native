//! Two players on a planet that flies as fast as the Earth and turns, over a bad
//! network and with real physics: their own characters are where the server has
//! them, and each sees the other there.

use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use glam::DVec3;
use installed_plugins::voxel_plugin::voxel_component::runtime::wait_for_voxel_worlds;
use pulsar_content::ContentRoot;
use pulsar_game::standalone;
use pulsar_script_vm::Value as Script;
use serde_json::{json, Value};

use super::multiplayer::{runner, Session, CHARACTER, CONTROLLER};
use super::planets_zones::{on_planet, put_on_planet, start_planet, up, write_planet, RADIUS};
use crate::common::blueprint_game::{package_loose, write};
use crate::common::session::session;

const PLAYERS: usize = 2;
/// How fast a character walks, in metres a second.
pub(super) const WALKS: f64 = 4.0;

/// What the players' characters are made of.
pub(super) fn parts() -> Value {
    let slot = |n: u32, class: &str| {
        let id = format!("9e000000-0000-4000-8000-0000000000{n:02x}");
        json!({ "slot_id": id, "class_name": class, "enabled": true, "data": {} })
    };
    json!([slot(0x21, CHARACTER), slot(0x22, CONTROLLER)])
}

/// Where machine `game` has the character of `player`, seen from its planet.
pub(super) fn place(session: &Session, game: usize, player: usize) -> DVec3 {
    let thing = session.seen_by(game, player).expect("everyone is seen");
    let world = &session.games[game].scene_store.read_traced().world;
    on_planet(world, thing).expect("the planet is here")
}

fn run(session: &mut Session, seconds: f64) {
    for _ in 0..(seconds * 60.0) as usize {
        session.tick();
    }
}

#[test]
fn players_walk_on_a_planet_in_flight() {
    let _session = session();
    let (source, out) = (tempfile::tempdir(), tempfile::tempdir());
    let (source, out) = (source.expect("a folder"), out.expect("a folder"));
    let settings = "[project]\nname = \"Planets\"\nengine_version = \"nightly\"\n";
    write(&source.path().join("Pulsar.toml"), settings);
    write_planet(source.path(), &runner(), parts());
    package_loose(source.path(), out.path());
    let content = ContentRoot::open(out.path().join("Content")).expect("it was packaged");
    content.install();
    standalone::prepare_engine(&content).expect("the engine starts");

    let mut session = Session::open(&content, PLAYERS);
    for game in &session.games {
        let mut store = game.scene_store.write_traced();
        let built = wait_for_voxel_worlds(&mut store.world, Duration::from_secs(60));
        assert!(built, "the ground is not built");
    }
    session.tick_until("everyone sees everyone", |s| {
        (1..=PLAYERS).all(|p| (0..=PLAYERS).all(|g| s.seen_by(g, p).is_some()))
    });
    start_planet(&session.games[0], 29_780.0);
    run(&mut session, 1.0);
    // Nothing goes along with a planet that is at full speed at once. Player 2
    // stands on the crate.
    let from = [up(-14.0, 3.0, 1.2), up(-8.0, -3.0, 1.2)];
    for (player, from) in (1..).zip(from) {
        let thing = session.seen_by(0, player).expect("the server has everyone");
        put_on_planet(
            &session.games[0].scene_store.read_traced().world,
            thing,
            from,
        );
    }
    run(&mut session, 1.5);

    let from = [1, 2].map(|player| place(&session, 0, player));
    let corrected = session.corrections();
    for player in 1..=PLAYERS {
        session.set_variable(player, "forward", Script::Float(1.0));
    }
    let mut farthest = 0.0_f64;
    let mut last = [1, 2].map(|player| place(&session, 3 - player, player));
    let mut then = Instant::now();
    for tick in 0..120 {
        session.tick();
        // A tick of a busy machine is a long one.
        let took = std::mem::replace(&mut then, Instant::now()).elapsed();
        for (player, last) in (1..).zip(&mut last) {
            let now = place(&session, 3 - player, player);
            if tick > 30 {
                farthest = farthest.max(now.distance(*last) - WALKS * took.as_secs_f64());
            }
            *last = now;
        }
    }
    let after = session.corrections();
    eprintln!("corrections {corrected:?} {after:?}, {farthest} m too far in one tick");
    for player in 1..=PLAYERS {
        session.set_variable(player, "forward", Script::Float(0.0));
    }
    run(&mut session, 1.0);
    for (player, from) in (1..).zip(from) {
        let there = place(&session, 0, player);
        assert!(
            there.distance(from) > 3.0,
            "{player} walked: {from} {there}"
        );
        let above = there.length() - RADIUS;
        assert!((0.0..2.0).contains(&above), "{player} is {above} m up");
        for game in 1..=PLAYERS {
            let seen = place(&session, game, player);
            let apart = seen.distance(there);
            assert!(apart < 0.05, "{game} has {player} {apart} m away");
        }
    }
    // Others are seen to walk evenly, and nobody is set back while they do.
    assert!(farthest < 0.2, "{farthest} m too far in a tick");
    assert_eq!(corrected[0], after[0]);
    // Player 2 steps off the crate, which gives way a little otherwise here than
    // there.
    assert!(after[1] <= corrected[1] + 2, "{corrected:?} {after:?}");
}
