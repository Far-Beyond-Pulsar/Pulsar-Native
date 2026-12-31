//! Two servers share a planet that flies as fast as the Earth and turns, and
//! players of a gateway are on it, with real physics: who walks from the ground of
//! one server to that of the other notices nothing, and neither does who watches.

use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use installed_plugins::voxel_plugin::voxel_component::runtime::wait_for_voxel_worlds;
use pulsar_class::replication::Copied;
use pulsar_game::net::Gateway;
use pulsar_script_vm::Value as Script;
use pulsar_world_registry::SessionKind;
use serde_json::json;

use super::multiplayer::{runner, Session};
use super::planets_players::{parts, place, WALKS};
use super::planets_zones::{put_on_planet, start_planet, up, write_planet, PLANET, RADIUS};
use crate::common::blueprint_game::package_loose;
use crate::common::shared_world::Shared;

const WEST: usize = 0;
const WALKER: usize = 1;
const WATCHER: usize = 2;
const EAST: usize = 3;

/// The server that decides about the character of `player`.
fn server_of(session: &Session, player: usize) -> Option<usize> {
    [WEST, EAST].into_iter().find(|server| {
        let Some(thing) = session.seen_by(*server, player) else {
            return false;
        };
        let world = &session.games[*server].scene_store.read_traced().world;
        world.get::<Copied>(thing).is_none()
    })
}

fn run(session: &mut Session, gateway: &mut Gateway, seconds: f64) {
    for _ in 0..(seconds * 60.0) as usize {
        assert!(gateway.step());
        session.tick();
    }
}

#[test]
fn a_player_walks_from_server_to_server_on_a_planet_in_flight() {
    // Characters walk to where z is less.
    let ground = json!({ "z": 0.0, "below": "east", "above": "west" });
    let frames = json!({ PLANET: { "pose": "west", "ground": ground } });
    let world = Shared::with_frames(frames, |root| {
        write_planet(root, &runner(), parts());
        // Compiles the class.
        let out = tempfile::tempdir().expect("a folder");
        package_loose(root, out.path());
    });
    let mut gateway = world.gateway();
    let west = world.server("west");
    let players = [WALKER, WATCHER].map(|_| {
        let mut game = world.player(&gateway);
        game.set_session_kind(SessionKind::Standalone);
        game
    });
    let games = [west].into_iter().chain(players);
    let games = games.chain([world.server("east")]);
    let mut session = Session::of(games.collect());
    let end = Instant::now() + Duration::from_secs(30);
    let is_there = |s: &Session| {
        let sees = |game| {
            [WALKER, WATCHER]
                .iter()
                .all(|p| s.seen_by(game, *p).is_some())
        };
        [WEST, WALKER, WATCHER].into_iter().all(sees)
    };
    while !is_there(&session) {
        assert!(Instant::now() < end, "everyone sees everyone");
        run(&mut session, &mut gateway, 0.1);
    }
    for game in &session.games {
        let mut store = game.scene_store.write_traced();
        let built = wait_for_voxel_worlds(&mut store.world, Duration::from_secs(60));
        assert!(built, "the ground is not built");
    }
    start_planet(&session.games[WEST], 29_780.0);
    run(&mut session, &mut gateway, 1.0);
    // Nothing goes along with a planet that is at full speed at once.
    for (player, from) in [(WALKER, up(-4.0, 3.0, 1.2)), (WATCHER, up(-8.0, -3.0, 1.2))] {
        let server = server_of(&session, player).expect("one has them");
        let thing = session.seen_by(server, player).expect("it does");
        let world = &session.games[server].scene_store.read_traced().world;
        put_on_planet(world, thing, from);
    }
    run(&mut session, &mut gateway, 1.5);
    for (player, server) in [(WALKER, WEST), (WATCHER, EAST)] {
        assert_eq!(server_of(&session, player), Some(server));
    }
    let from = place(&session, WALKER, WALKER);
    let watcher = place(&session, WALKER, WATCHER);
    let corrected = session.corrections();
    session.set_variable(WALKER, "forward", Script::Float(1.0));

    // How far they jump, on their own machine and on the other's.
    let mut farthest = [0.0_f64; 2];
    let machines = [WALKER, WATCHER];
    let mut last = machines.map(|game| place(&session, game, WALKER));
    let mut then = Instant::now();
    for tick in 0..150 {
        run(&mut session, &mut gateway, 1.0 / 60.0);
        let took = std::mem::replace(&mut then, Instant::now()).elapsed();
        for ((game, last), farthest) in machines.iter().zip(&mut last).zip(&mut farthest) {
            let now = place(&session, *game, WALKER);
            if tick > 30 {
                *farthest = farthest.max(now.distance(*last) - WALKS * took.as_secs_f64());
            }
            *last = now;
        }
        let beside = place(&session, WALKER, WATCHER).distance(watcher);
        assert!(beside < 0.05, "who stands is {beside} m off");
    }
    session.set_variable(WALKER, "forward", Script::Float(0.0));
    run(&mut session, &mut gateway, 1.0);
    let after = session.corrections();
    let at = place(&session, WALKER, WALKER);
    eprintln!("from {from} to {at}, corrections {corrected:?} {after:?}, {farthest:?} m too far");
    assert_eq!(server_of(&session, WATCHER), Some(EAST));
    assert_eq!(server_of(&session, WALKER), Some(EAST), "{from} {at}");
    let there = place(&session, EAST, WALKER);
    assert!((0.0..2.0).contains(&(there.length() - RADIUS)), "{there}");
    for game in machines {
        let apart = place(&session, game, WALKER).distance(there);
        assert!(apart < 0.05, "{game} has them {apart} m away");
    }
    assert_eq!(corrected[..2], after[..2], "nobody is set back");
    assert!(farthest[0] < 0.1, "{farthest:?}");
    // The other machine hears nothing of them for a moment as they cross.
    assert!(farthest[1] < 0.4, "{farthest:?}");
}
