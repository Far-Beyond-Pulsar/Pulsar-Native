//! The `two_zones` sample in `assets/examples`, run as it is with its own
//! `zones.json`: two zone servers, a gateway and a player. What stands in a
//! zone is that zone's, what crosses the border goes to the other one, and at
//! no time do both have it.

use std::path::Path;
use std::time::{Duration, Instant};

use engine_backend::scene::hierarchy_transform::world_transform_of;
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use installed_plugins as _;
use installed_plugins::input_plugin::keys;
use pulsar_class::replication::Copied;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_traits::builtin::PLAYER_CHARACTER_ROLE;

use crate::common::blueprint_game::package_loose;
use crate::common::shared_world::Shared;

/// The zones of the sample's map, in the order of `games`.
const NORTH: usize = 0;
const SOUTH: usize = 1;
const PLAYER: usize = 2;

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            // Not what an editor session left behind.
            if entry.file_name() != "target" {
                copy(&entry.path(), &target);
            }
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// How far north or south the zone `game` has `id`, if it is its own.
fn held(game: &TickLoop, id: &str) -> Option<f64> {
    let store = game.scene_store.read_traced();
    let object = store.world.entity_for(id)?;
    if store.world.get::<Copied>(object).is_some() {
        return None;
    }
    Some(world_transform_of(&store.world, object)?.position[2].into())
}

/// How far north or south the zone `game` has the player's character.
fn character(game: &TickLoop) -> Option<f64> {
    let store = game.scene_store.read_traced();
    let world = &store.world;
    let roles = world.query::<&pulsar_game::roles::RoleEntity>();
    let mut own = roles.filter(|(_, it)| it.role == PLAYER_CHARACTER_ROLE);
    let (character, _) = own.find(|(it, _)| world.get::<Copied>(*it).is_none())?;
    Some(world_transform_of(world, character)?.position[2].into())
}

fn key(id: &str) -> i64 {
    match keys::catalog().get(id).expect("a known key").source {
        keys::Source::Keyboard(code) => code,
        other => panic!("not a keyboard key: {other:?}"),
    }
}

#[test]
fn two_zones_sample_hands_over_a_drone_and_a_player() {
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/examples/two_zones");
    let zones = std::fs::read_to_string(sample.join("zones.json")).expect("the zones");
    let zones = serde_json::from_str(&zones).expect("json");
    let world = Shared::open(zones, "scene/default.level", |root| {
        copy(&sample, root);
        // Compiles the player's class.
        let out = tempfile::tempdir().expect("a folder");
        package_loose(root, out.path());
    });
    let mut gateway = world.gateway();
    let mut games = Vec::from(["north", "south"].map(|zone| world.server(zone)));
    games.push(world.player(&gateway));

    // Real time, which the network is. Nothing is ever in both zones.
    let mut until = |games: &mut Vec<TickLoop>, what: &str, done: &dyn Fn(&[TickLoop]) -> bool| {
        let end = Instant::now() + Duration::from_secs(60);
        let mut due = Instant::now();
        while !done(games) {
            assert!(Instant::now() < end, "never: {what}");
            assert!(gateway.step());
            for game in games.iter_mut() {
                game.tick_once();
            }
            for id in ["drone", "crate"] {
                let both = held(&games[NORTH], id).is_some() && held(&games[SOUTH], id).is_some();
                assert!(!both, "both zones have the {id}");
            }
            let both = character(&games[NORTH]).is_some() && character(&games[SOUTH]).is_some();
            assert!(!both, "both zones have the player");
            due += HEADLESS_STEP;
            match due.checked_duration_since(Instant::now()) {
                Some(wait) => std::thread::sleep(wait),
                None => due = Instant::now(),
            }
        }
    };

    until(&mut games, "each zone has what stands in it", &|games| {
        held(&games[SOUTH], "drone").is_some()
            && held(&games[NORTH], "crate").is_some()
            && character(&games[SOUTH]).is_some()
    });
    until(&mut games, "the drone is the north's", &|games| {
        held(&games[NORTH], "drone").is_some_and(|z| z < -4.0)
    });
    assert!(held(&games[SOUTH], "drone").is_none());

    games[PLAYER].publish_input(pulsar_events::builtin::KeyDown {
        key: key("Keyboard.KeyW"),
    });
    until(&mut games, "the player is the north's", &|games| {
        character(&games[NORTH]).is_some()
    });
    games[PLAYER].publish_input(pulsar_events::builtin::KeyUp {
        key: key("Keyboard.KeyW"),
    });
    let at = character(&games[NORTH]).expect("here");
    assert!(at < 0.0, "north of the border: {at}");
}
