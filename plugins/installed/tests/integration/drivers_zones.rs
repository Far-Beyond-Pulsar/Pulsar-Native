//! A player drives a car from one server's ground to the next one's, and
//! drives on there.

use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use pulsar_class::replication::{local_player, owner_of, set_owner, Copied, PlayerId};
use pulsar_game::roles::RoleEntity;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::{Entity, World};
use pulsar_traits::builtin::PLAYER_CHARACTER_ROLE;
use pulsar_world_registry::pulsar_scene_model::hierarchy_transform::write_transforms;
use pulsar_world_registry::pulsar_scene_model::Transform;
use serde_json::json;

use super::vehicles_multiplayer::{at, drives, look, press, write_examples};
use crate::common::blueprint_game::{
    component, level, object, package_loose, write, write_class, Graph,
};
use crate::common::shared_world::Shared;

const WEST: usize = 0;
const EAST: usize = 1;
const PLAYER: usize = 2;
const CAR: &str = "car";
/// Where the driver sits in it.
const SEAT: [f64; 3] = [0.0, 1.0, 0.0];

fn write_level(root: &std::path::Path) {
    write_examples(root);
    let graph = Graph::default().blueprint(&[], &["pulsar.PlayerCharacter"]);
    let id = "9e000000-0000-4000-8000-000000000030";
    write_class(root, "Driver", id, &graph, json!([]));
    let ground = json!({ "half_extents": [300.0, 0.5, 300.0] });
    let mut car = object(CAR, 0.0);
    car["transform"]["position"] = json!([-20.0, 0.0, 0.0]);
    // Ahead is east.
    car["transform"]["rotation"] = json!([0.0, -90.0, 0.0]);
    let asset = json!({ "vehicle_asset": "examples/vehicles/hatchback.vehicle" });
    let components = json!({
        "ground": [component("ColliderComponent", ground)],
        CAR: [
            component("VehicleComponent", asset),
            component("RigidBodyComponent", json!({})),
            component("ReplicationComponent", json!({})),
        ],
    });
    let settings = json!({
        "player_character_blueprint": "classes/Driver.class/graph_save.json",
        "player_start": [-20.0, 0.5, 5.0],
    });
    let text = level(vec![object("ground", -0.5), car], components, settings);
    write(&root.join("scene/a.level"), &text);
    let project = r#"{ "startup_level": "scene/a.level", "levels": [] }"#;
    write(&root.join("Pulsar/project.json"), project);
    // Compiles the class.
    let out = tempfile::tempdir().expect("a folder");
    package_loose(root, out.path());
}

/// Look at `object` in the zone that decides about it.
fn decided<R>(
    game: &TickLoop,
    object: impl FnOnce(&World) -> Option<Entity>,
    look: impl FnOnce(&World, Entity) -> R,
) -> Option<R> {
    let store = game.scene_store.read_traced();
    let object = object(&store.world)?;
    let is_here = store.world.get::<Copied>(object).is_none();
    is_here.then(|| look(&store.world, object))
}

fn car(world: &World) -> Option<Entity> {
    world.entity_for(CAR)
}

fn character(world: &World) -> Option<Entity> {
    let mut roles = world.query::<&RoleEntity>();
    let theirs = roles.find(|(_, it)| it.role == PLAYER_CHARACTER_ROLE)?;
    Some(theirs.0)
}

fn owner(game: &TickLoop) -> Option<Option<PlayerId>> {
    decided(game, car, owner_of)
}

/// `sits`: the character is put into the car, and otherwise stays where it is.
fn drive_into_the_next_zone(sits: bool) {
    let world = Shared::new(write_level);
    let mut gateway = world.gateway();
    let mut games = Vec::from(["west", "east"].map(|zone| world.server(zone)));
    games.push(world.player(&gateway));
    let mut until = |games: &mut [TickLoop], what: &str, done: &dyn Fn(&[TickLoop]) -> bool| {
        let end = Instant::now() + Duration::from_secs(30);
        let mut due = Instant::now();
        while !done(games) {
            assert!(gateway.step());
            if Instant::now() > end {
                let owners = [WEST, EAST].map(|zone| owner(&games[zone]));
                let place = at(&games[PLAYER], CAR);
                panic!("never: {what}: owned by {owners:?}, seen at {place}");
            }
            for game in games.iter_mut() {
                game.tick_once();
            }
            due += HEADLESS_STEP;
            match due.checked_duration_since(Instant::now()) {
                Some(wait) => std::thread::sleep(wait),
                None => due = Instant::now(),
            }
        }
    };
    until(&mut games, "the player and the car are there", &|games| {
        drives(&games[WEST], CAR)
            && drives(&games[PLAYER], CAR)
            && decided(&games[WEST], character, |_, _| ()).is_some()
    });
    let player = local_player(&games[PLAYER].scene_store.read_traced().world);
    {
        let mut store = games[WEST].scene_store.write_traced();
        let car = car(&store.world).expect("it is there");
        set_owner(&mut store.world, car, Some(player));
        if sits {
            let driver = character(&store.world).expect("it is there");
            store.world.reparent(driver, Some(car)).expect("it may");
            let place = store.world.get::<Transform>(driver).map(|it| it.load());
            let mut place = place.expect("it is placed");
            place.position = SEAT;
            write_transforms(&store.world, &[(driver, place)]);
        }
    }
    let is_mine = |games: &[TickLoop]| {
        let store = games[PLAYER].scene_store.read_traced();
        car(&store.world).and_then(|car| owner_of(&store.world, car)) == Some(player)
    };
    until(&mut games, "the player hears it is theirs", &is_mine);
    // As the player's script does in each frame.
    let goes = |games: &[TickLoop]| press(&games[PLAYER], CAR, |car| car.throttle = 0.6);
    until(&mut games, "the car is in the east", &|games| {
        goes(games);
        owner(&games[EAST]).is_some()
    });
    assert_eq!(owner(&games[EAST]), Some(Some(player)));
    until(&mut games, "it is driven on", &|games| {
        assert!(is_mine(games), "at {}", at(&games[PLAYER], CAR));
        goes(games);
        at(&games[EAST], CAR).x > 30.0
    });
    assert!(owner(&games[WEST]).is_none());
    if sits {
        until(&mut games, "the driver is in the east too", &|games| {
            decided(&games[EAST], character, |_, _| ()).is_some()
        });
        let seat = decided(&games[EAST], character, |world, driver| {
            let place = world.get::<Transform>(driver).map(|it| it.load().position);
            (world.parent_of(driver) == car(world), place)
        });
        assert_eq!(seat, Some((true, Some(SEAT))));
    }
    // It does what its driver asks there.
    until(&mut games, "it stops for its driver", &|games| {
        press(&games[PLAYER], CAR, |car| {
            car.throttle = 0.0;
            car.brake = 1.0;
        });
        look(&games[EAST], CAR, |car| car.forward_speed.abs() < 0.1)
    });
    until(&mut games, "the player sees that", &|games| {
        at(&games[PLAYER], CAR).distance(at(&games[EAST], CAR)) < 0.1
    });
}

#[test]
fn who_sits_in_a_car_drives_it_into_the_next_zone_and_on() {
    drive_into_the_next_zone(true);
}

#[test]
fn a_car_goes_on_for_its_driver_who_is_not_in_it() {
    drive_into_the_next_zone(false);
}
