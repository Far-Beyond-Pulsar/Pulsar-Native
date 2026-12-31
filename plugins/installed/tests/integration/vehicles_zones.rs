//! A car that drives over the edge between two servers' ground goes on in the
//! other zone as it went.
//!
//! A driver is not tested: a vehicle has no seat. Who drives one is whom its
//! object belongs to, and a player goes to another zone with their character,
//! not with what they drive.

use std::path::Path;
use std::time::{Duration, Instant};

use engine_backend::scene::hierarchy_transform::world_transform_of;
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use installed_plugins as _;
use installed_plugins::vehicles_plugin::vehicles_component::VehicleComponent;
use pulsar_class::replication::Copied;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_world_registry::pulsar_scene_model::attachments;
use serde_json::{json, Value};

use crate::common::blueprint_game::{component, level, object, write};
use crate::common::shared_world::Shared;

const WEST: usize = 0;
const EAST: usize = 1;

fn write_level(root: &Path) {
    let examples =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor/vehicles/examples_assets/examples");
    for folder in ["vehicles", "wheels", "engines"] {
        for file in std::fs::read_dir(examples.join(folder)).unwrap().flatten() {
            let text = std::fs::read_to_string(file.path()).unwrap();
            let to = root.join("examples").join(folder).join(file.file_name());
            write(&to, &text);
        }
    }
    let ground = json!({ "half_extents": [300.0, 0.5, 300.0] });
    let mut car = object("car", 0.0);
    car["transform"]["position"] = json!([-40.0, 0.0, 0.0]);
    // Ahead is east.
    car["transform"]["rotation"] = json!([0.0, -90.0, 0.0]);
    let asset = json!({
        "vehicle_asset": "examples/vehicles/hatchback.vehicle",
        "throttle": 0.5,
    });
    let components = json!({
        "ground": [component("ColliderComponent", ground)],
        "car": [
            component("VehicleComponent", asset),
            component("RigidBodyComponent", json!({})),
            component("ReplicationComponent", json!({})),
        ],
    });
    let objects: Vec<Value> = vec![object("ground", -0.5), car];
    let text = level(objects, components, json!({}));
    write(&root.join("scene/a.level"), &text);
}

/// What a zone that decides about the car has of it.
#[derive(Clone, Copy, Debug)]
struct Car {
    x: f64,
    live: bool,
    speed: f32,
    gear: i32,
    throttle: f32,
}

fn car(game: &TickLoop) -> Option<Car> {
    let store = game.scene_store.read_traced();
    let object = store.world.entity_for("car")?;
    if store.world.get::<Copied>(object).is_some() {
        return None;
    }
    let x = world_transform_of(&store.world, object)?.position[0];
    let mut parts = attachments::instances(&store.world, object).into_iter();
    let vehicle = parts.find_map(|part| store.world.get::<VehicleComponent>(part))?;
    Some(Car {
        x,
        live: vehicle.kept.live.is_some(),
        speed: vehicle.forward_speed,
        gear: vehicle.gear,
        throttle: vehicle.throttle,
    })
}

/// Tick `games` in real time, which the network is, until `done`.
fn until(games: &mut [TickLoop], what: &str, mut done: impl FnMut(&[TickLoop]) -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    let mut due = Instant::now();
    while !done(games) {
        assert!(
            Instant::now() < end,
            "never: {what}: {:?}, {:?}",
            car(&games[WEST]),
            car(&games[EAST])
        );
        for game in games.iter_mut() {
            game.tick_once();
        }
        due += HEADLESS_STEP;
        match due.checked_duration_since(Instant::now()) {
            Some(wait) => std::thread::sleep(wait),
            None => due = Instant::now(),
        }
    }
}

#[test]
fn a_car_that_drives_into_the_next_zone_drives_on_there() {
    let world = Shared::new(write_level);
    let mut games = ["west", "east"].map(|zone| world.server(zone));

    let mut before = None;
    until(&mut games, "the car is in the east", |games| {
        let (west, east) = (car(&games[WEST]), car(&games[EAST]));
        assert!(
            west.is_none() || east.is_none(),
            "both have it: {west:?}, {east:?}"
        );
        if let Some(west) = west.filter(|car| car.live) {
            before = Some(west);
        }
        east.is_some()
    });
    let before = before.expect("it drove in the west");
    assert!(before.speed > 5.0 && before.gear >= 1, "{before:?}");

    until(&mut games, "it is driven there", |games| {
        car(&games[EAST]).is_some_and(|car| car.live)
    });
    // The readouts are those of the last tick.
    let mut ticks = 0;
    until(&mut games, "a few ticks more", |_| {
        ticks += 1;
        ticks > 5
    });
    let after = car(&games[EAST]).expect("it stays");
    assert!(
        after.speed > before.speed * 0.7,
        "it lost its speed: {before:?}, {after:?}"
    );
    assert!(after.gear >= 1, "{after:?}");
    assert_eq!(after.throttle, 0.5);
    until(&mut games, "it drives on", |games| {
        car(&games[EAST]).is_some_and(|car| car.x > 40.0)
    });
    assert!(car(&games[WEST]).is_none());
}
