//! A planet that two servers share while it flies as fast as the Earth and turns:
//! what lies and stands on it goes from one to the other with real physics, and
//! goes on lying and standing there.

use std::time::{Duration, Instant};

use engine_backend::scene::frames::{
    convert, frame_key, frame_of, frame_time, place_of, pose_of, set_pose, FramePose, Place,
    LEVEL_FRAME,
};
use engine_backend::scene::hierarchy_transform::write_transforms;
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::{SceneWorldExt as _, Transform};
use glam::DVec3;
use installed_plugins::voxel_plugin::voxel_component::{
    runtime::wait_for_voxel_worlds, VoxelTerrainComponent, VoxelTerrainLayersComponent,
};
use pulsar_class::replication::Copied;
use pulsar_game::roles::RoleEntity;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::{Entity, World};
use pulsar_traits::builtin::PLAYER_CHARACTER_ROLE;
use serde_json::{json, Value};

use crate::common::blueprint_game::{
    component, level, object, package_loose, write, write_class, Graph,
};
use crate::common::shared_world::Shared;

const WEST: usize = 0;
const EAST: usize = 1;
pub(super) const PLANET: &str = "planet";
pub(super) const RADIUS: f64 = 2000.0;
const AT: [f64; 3] = [10_000.0, 0.0, 0.0];

pub(super) fn on_planet(world: &World, thing: Entity) -> Option<DVec3> {
    let there = convert(
        world,
        place_of(world, thing)?,
        frame_key(PLANET),
        frame_time(world),
    )?;
    Some(there.at)
}

/// The player's character or the crate, if `game` decides about it.
fn find(world: &World, what: &str) -> Option<Entity> {
    let thing = if what == "player" {
        let roles = world.query::<&RoleEntity>();
        let mut players = roles.filter(|(_, it)| it.role == PLAYER_CHARACTER_ROLE);
        players
            .find(|(it, _)| world.get::<Copied>(*it).is_none())?
            .0
    } else {
        world.entity_for(what)?
    };
    world.get::<Copied>(thing).is_none().then_some(thing)
}

/// Where it is on the planet, by the server that has it.
fn place(game: &TickLoop, what: &str) -> Option<DVec3> {
    let world = &game.scene_store.read_traced().world;
    on_planet(world, find(world, what)?)
}

fn put(game: &TickLoop, what: &str, at: DVec3) {
    let world = &game.scene_store.read_traced().world;
    put_on_planet(world, find(world, what).expect("it is here"), at);
}

pub(super) fn put_on_planet(world: &World, thing: Entity, at: DVec3) {
    let frame = frame_key(PLANET);
    let there = convert(world, Place { frame, at }, LEVEL_FRAME, frame_time(world));
    let mut transform = world.get::<Transform>(thing).expect("a place").load();
    transform.position = there.expect("the planet").at.to_array();
    write_transforms(world, &[(thing, transform)]);
}

/// The planet flies `speed` metres a second from now on, and turns.
pub(super) fn start_planet(game: &TickLoop, speed: f64) {
    let world = &mut game.scene_store.write_traced().world;
    let planet = frame_of(world, frame_key(PLANET)).expect("a planet");
    let pose = FramePose {
        velocity: DVec3::new(speed, 0.0, 0.0),
        spin: DVec3::new(0.0, 0.05, 0.0),
        ..pose_of(world, planet).expect("somewhere")
    };
    set_pose(world, planet, pose).expect("it flies");
}

/// Up there, `east` metres from the cut and `z` along it, `above` the ground.
pub(super) fn up(east: f64, z: f64, above: f64) -> DVec3 {
    DVec3::new(east, (RADIUS * RADIUS - east * east - z * z).sqrt(), z).normalize()
        * (RADIUS + above)
}

fn tick(game: &mut TickLoop) {
    game.tick_once();
    // As a dedicated server does.
    let mut store = game.scene_store.write_traced();
    pulsar_world_registry::install_scene_subsystems(&mut store);
    store.simulate();
}

fn until(games: &mut [TickLoop], what: &str, mut done: impl FnMut(&[TickLoop]) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    let mut due = Instant::now();
    while !done(games) {
        if Instant::now() > end {
            let places = ["crate", "player"].map(|it| [0, 1].map(|zone| place(&games[zone], it)));
            panic!("never: {what}: {places:?}");
        }
        games.iter_mut().for_each(tick);
        due += HEADLESS_STEP;
        match due.checked_duration_since(Instant::now()) {
            Some(wait) => std::thread::sleep(wait),
            None => due = Instant::now(),
        }
    }
}

fn planet_level(root: &std::path::Path) {
    let parts = json!([{
        "slot_id": "9e000000-0000-4000-8000-000000000021",
        "class_name": "CharacterControllerComponent", "enabled": true, "data": {}
    }]);
    let graph = Graph::default().blueprint(&[], &["pulsar.PlayerCharacter"]);
    write_planet(root, &graph, parts);
    // Compiles the class.
    let out = tempfile::tempdir().expect("a folder");
    package_loose(root, out.path());
}

/// A project with a planet, a crate on it, and players whose characters are
/// `graph` with `parts`.
pub(super) fn write_planet(root: &std::path::Path, graph: &Value, parts: Value) {
    let id = "9e000000-0000-4000-8000-000000000020";
    write_class(root, "Runner", id, graph, parts);
    let start = DVec3::from(AT) + up(-8.0, 3.0, 1.2);
    let settings = json!({
        "player_character_blueprint": "classes/Runner.class/graph_save.json",
        "player_start": start.to_array(),
    });
    let placed = |id: &str, at: [f64; 3], props: Value| {
        let mut object = object(id, 0.0);
        object["transform"]["position"] = json!(at);
        object["props"] = props;
        object
    };
    let lies = DVec3::from(AT) + up(-8.0, -3.0, 0.3);
    let objects = vec![
        placed(PLANET, AT, json!({ "rigid_frame": true })),
        placed("crate", lies.to_array(), json!({})),
    ];
    let half = json!({ "half_extents": [0.2, 0.2, 0.2] });
    let mut ball = VoxelTerrainComponent::planet(RADIUS);
    ball.gravity = 9.81;
    let layers = json!(VoxelTerrainLayersComponent::flat(0.0));
    let components = json!({
        PLANET: [component("VoxelTerrainComponent", json!(ball)),
                 component("VoxelTerrainLayersComponent", layers),
                 component("ReplicationComponent", json!({}))],
        "crate": [component("RigidBodyComponent", json!({})), component("ColliderComponent", half),
                  component("ReplicationComponent", json!({}))],
    });
    write(
        &root.join("scene/a.level"),
        &level(objects, components, settings),
    );
    let project = r#"{ "startup_level": "scene/a.level", "levels": [] }"#;
    write(&root.join("Pulsar/project.json"), project);
}

#[test]
fn what_stands_on_a_planet_in_flight_goes_from_server_to_server() {
    goes_from_server_to_server(29_780.0);
}

/// So slow that physics gives what is on it its speed.
#[test]
fn what_stands_on_a_slow_planet_goes_from_server_to_server() {
    goes_from_server_to_server(900.0);
}

fn goes_from_server_to_server(speed: f64) {
    /// The ticks of a second, and of the rest before it.
    const SECOND: u32 = 60;
    const REST: u32 = 42;
    let ground = json!({ "x": 0.0, "below": "west", "above": "east" });
    let frames = json!({ PLANET: { "pose": "west", "ground": ground } });
    let world = Shared::with_frames(frames, planet_level);
    let mut gateway = world.gateway();
    let mut games = Vec::from(["west", "east"].map(|zone| world.server(zone)));
    games.push(world.player(&gateway));
    for game in &games {
        let mut store = game.scene_store.write_traced();
        let built = wait_for_voxel_worlds(&mut store.world, Duration::from_secs(60));
        assert!(built, "the ground is not built");
    }
    let things = ["crate", "player"];
    until(&mut games, "both are in the west", |games| {
        assert!(gateway.step());
        things.iter().all(|it| place(&games[WEST], it).is_some())
    });

    start_planet(&games[WEST], speed);
    // They stay where they are for a second, whoever has them. Counted in
    // ticks, and from when they have arrived: a machine with much to do makes
    // few of them in a second of its own, and takes longer to hand them over.
    let mut stay = |games: &mut Vec<TickLoop>, zone: Option<(usize, f64)>, what: &str| {
        let mut ticks = 0;
        until(games, &format!("{what}: they come to rest"), |games| {
            assert!(gateway.step());
            let arrived = zone.is_none_or(|(zone, _)| {
                let there = |it| place(&games[zone], it).is_some();
                let gone = |it| place(&games[1 - zone], it).is_none();
                things.iter().all(|it| there(it) && gone(it))
            });
            ticks = if arrived { ticks + 1 } else { 0 };
            ticks > REST
        });
        let Some((zone, east)) = zone else {
            return;
        };
        let before = things.map(|it| place(&games[zone], it));
        let mut ticks = 0;
        until(games, "a second later", |games| {
            assert!(gateway.step());
            for (it, before) in things.iter().zip(before) {
                let at = place(&games[zone], it);
                let before = before.unwrap_or_else(|| panic!("{what}: no {it}"));
                let at = at.unwrap_or_else(|| panic!("{what}: no {it} any more"));
                assert!(at.distance(before) < 0.1, "{what}: {it} {before} {at}");
                // Where it was put, not a tick of the planet's way from it.
                assert!((at.x - east).abs() < 2.0, "{what}: {it} is at {at}");
                assert!(
                    (at.length() - RADIUS).abs() < 2.0,
                    "{what}: {it} is off: {at}"
                );
            }
            ticks += 1;
            ticks > SECOND
        });
    };
    // Nothing goes along with a planet that is at full speed at once.
    stay(&mut games, None, "on the way");
    put(&games[WEST], "crate", up(-8.0, -3.0, 0.3));
    put(&games[WEST], "player", up(-8.0, 3.0, 1.2));
    stay(&mut games, Some((WEST, -8.0)), "in the west");
    for (from, to, east) in [(WEST, EAST, 8.0), (EAST, WEST, -8.0)] {
        put(&games[from], "crate", up(east, -3.0, 0.3));
        put(&games[from], "player", up(east, 3.0, 1.2));
        stay(
            &mut games,
            Some((to, east)),
            ["back in the west", "in the east"][to],
        );
        assert!(things.iter().all(|it| place(&games[from], it).is_none()));
    }
}
