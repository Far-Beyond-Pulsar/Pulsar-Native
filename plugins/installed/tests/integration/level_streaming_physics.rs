//! Physics in a level that streams (`docs/public/docs/engine-dev/scene-data/level-streaming.md`):
//! the static colliders of the scenery come and go, and whatever falls, flies
//! or walks has ground under it, wherever the viewer is.

use std::time::{Duration, Instant};

use installed_plugins as _;

use engine_backend::scene::hierarchy_transform::write_transforms;
use engine_backend::scene::level_streaming::layers;
use engine_backend::scene::{SceneWorldExt, Transform};
use glam::DVec3;
use installed_plugins::meshes_plugin::meshes_component::StaticMeshComponent;
use lights_plugin::lights_component::{LightComponent, LightType};
use npcs_plugin::npcs_component::navigation;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use serde_json::{json, Value};

use crate::common::blueprint_game::component;
use crate::common::session::session;

/// Floor tiles are this long, and their top is at 0.
const TILE: f64 = 20.0;

fn at(id: &str, position: [f64; 3], components: Vec<Value>) -> Value {
    json!({
        "id": id, "name": id, "object_type": "Empty",
        "transform": {"position": position, "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]},
        "visible": true, "locked": false, "props": {}, "component_instances": components,
    })
}

fn body(data: Value) -> Value {
    component("RigidBodyComponent", data)
}

fn ball() -> Value {
    component(
        "ColliderComponent",
        json!({ "shape": "Sphere", "radius": 0.5 }),
    )
}

/// Where `id` is; it is in the world.
fn position(game: &TickLoop, id: &str) -> [f64; 3] {
    let store = game.scene_store.read();
    let entity = store.world.entity_for(id).expect(id);
    let position = store
        .world
        .get::<Transform>(entity)
        .unwrap()
        .load()
        .position;
    position
}

fn in_world(game: &TickLoop, id: &str) -> bool {
    game.scene_store.read().world.entity_for(id).is_some()
}

fn tick(game: &mut TickLoop) {
    game.tick_once();
    installed_plugins::physics_plugin::wait_idle(game.session());
}

#[test]
fn what_moves_has_ground_under_it_wherever_it_goes() {
    let _project = session();
    let project = tempfile::tempdir().unwrap();
    // 6 km of floor along x, every other tile with a body that never moves.
    let mut objects: Vec<Value> = (-150..150)
        .map(|n| {
            let half = TILE * 0.5;
            let collider = json!({ "half_extents": [half, 0.5, half] });
            let mut components = vec![component("ColliderComponent", collider)];
            if n % 2 == 0 {
                components.push(body(json!({ "body_type": "Static" })));
            }
            at(
                &format!("tile{n}"),
                [f64::from(n) * TILE, -0.5, 0.0],
                components,
            )
        })
        .collect();
    objects.push(at(
        "resting",
        [-2000.0, 0.5, 0.0],
        vec![ball(), body(json!({}))],
    ));
    let flight = json!({ "linear_velocity": [200.0, 0.0, 0.0], "linear_damping": 0.0 });
    objects.push(at("flying", [600.0, 0.6, 0.0], vec![ball(), body(flight)]));
    objects.push(at(
        "traveller",
        [0.0, 1.0, 5.0],
        vec![ball(), body(json!({}))],
    ));
    objects.push(at(
        "walker",
        [-600.0, 1.0, 0.0],
        vec![component(
            "CharacterControllerComponent",
            json!({ "desired_velocity": [-40.0, 0.0, 0.0] }),
        )],
    ));
    let trigger = json!({ "is_trigger": true });
    objects.push(at(
        "trigger",
        [2500.0, 5.0, 0.0],
        vec![component("ColliderComponent", trigger)],
    ));
    let level = json!({
        "version": "2.3", "objects": objects, "components": {}, "metadata": {},
        "world_settings": {
            "level_streaming": true, "streaming_cell_size": 32.0, "streaming_load_range": 100.0
        },
    });
    std::fs::write(project.path().join("a.level"), level.to_string()).unwrap();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));

    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 0);
    game.request_level("a.level");
    game.process_level_requests().expect("it loads");

    let (_, cells) = game.level_streaming().expect("it streams").cells();
    assert!(cells > 50, "the floor streams: {cells}");
    assert!(in_world(&game, "tile0"), "at the viewer");
    assert!(in_world(&game, "tile-100"), "under the ball at rest");
    assert!(!in_world(&game, "tile100") && !in_world(&game, "tile-60"));
    assert!(in_world(&game, "trigger"), "a trigger stays");

    let start = position(&game, "flying")[0];
    let seconds = 5.0;
    let mut most = 0;
    for step in 0..(seconds / HEADLESS_STEP.as_secs_f64()) as usize {
        if step == 60 {
            // A script puts it a long way off, just above the floor.
            let store = game.scene_store.read();
            let entity = store.world.entity_for("traveller").unwrap();
            let mut there = store.world.get::<Transform>(entity).unwrap().load();
            there.position = [1500.0, 1.0, 5.0];
            write_transforms(&store.world, &[(entity, there)]);
        }
        tick(&mut game);
        for id in ["resting", "flying", "traveller", "walker"] {
            let [x, y, _] = position(&game, id);
            assert!(
                y > 0.2,
                "{id} fell through the floor at {x}: {y} in tick {step}"
            );
        }
        most = most.max(game.level_streaming().unwrap().cells().0);
    }
    let flown = position(&game, "flying")[0] - start;
    assert!(flown > 400.0, "it went far: {flown}");
    let walked = -600.0 - position(&game, "walker")[0];
    assert!(walked > 150.0, "it went far: {walked}");
    assert!((position(&game, "traveller")[0] - 1500.0).abs() < 5.0);
    assert!(
        !in_world(&game, "tile30"),
        "left behind by the one that flew"
    );
    assert!(!in_world(&game, "tile-30"), "left behind by the walker");
    assert!(in_world(&game, "tile0"), "the viewer stayed");
    assert!(
        most < cells / 2,
        "most of the level was out: {most} of {cells}"
    );
}

/// A layer that is unloaded and turned on again is made anew under what stands on
/// it: physics finds the ground there in every tick.
#[test]
fn what_stands_on_a_layer_that_is_reset_stays_up() {
    let _project = session();
    let project = tempfile::tempdir().unwrap();
    let mut objects: Vec<Value> = (-10..10)
        .map(|n| {
            let half = TILE * 0.5;
            let collider = json!({ "half_extents": [half, 0.5, half] });
            let mut tile = at(
                &format!("tile{n}"),
                [f64::from(n) * TILE, -0.5, 0.0],
                vec![component("ColliderComponent", collider)],
            );
            tile["props"] = json!({ "layer": "quest" });
            tile
        })
        .collect();
    objects.push(at("ball", [0.0, 0.5, 0.0], vec![ball(), body(json!({}))]));
    let level = json!({
        "version": "2.3", "objects": objects, "components": {}, "metadata": {},
        "world_settings": { "streaming_cell_size": 32.0, "streaming_load_range": 100.0 },
    });
    let file = project.path().join("a.level");
    std::fs::write(&file, level.to_string()).unwrap();
    let split = level_files::split_into_regions(&file, "a.level", |_| Default::default());
    let ids = split.unwrap().ids;
    let (floor, ball) = (ids["tile0"].as_str(), ids["ball"].as_str());
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));

    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 0);
    game.request_level("a.level");
    game.process_level_requests().expect("it loads");
    assert!(game.level_streaming().is_some(), "it streams");
    for _ in 0..30 {
        tick(&mut game);
    }
    let entity = |game: &TickLoop| game.scene_store.read().world.entity_for(floor);
    let before = entity(&game);
    assert!(before.is_some(), "under the ball");
    {
        let store = game.scene_store.read();
        assert!(layers::unload(&store.world, "quest"));
        assert!(layers::set_on(&store.world, "quest", true));
    }
    let mut ticks_after = 0;
    for n in 0.. {
        assert!(n < 1000, "it never ends");
        tick(&mut game);
        assert!(in_world(&game, floor), "after tick {n}");
        let [_, y, _] = position(&game, ball);
        assert!(y > 0.45, "it fell: {y} in tick {n}");
        if layers::is_ready(&game.scene_store.read().world, "quest") {
            ticks_after += 1;
        }
        if ticks_after == 30 {
            break;
        }
    }
    assert_ne!(entity(&game), before, "it was made anew");
}

/// A level's gameplay, scenery, collision and lights in a layer each: every one
/// comes and goes without the others, in every combination. What a body stands on
/// goes by the collision alone, whatever shows there. What acts by itself, as a
/// trigger does, stays whatever its layer is.
#[test]
fn gameplay_scenery_collision_and_lights_come_and_go_on_their_own() {
    let _project = session();
    let project = tempfile::tempdir().unwrap();
    let cube = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../vendor/meshes/component/primitives/SM_Cube.mesh"
    );
    std::fs::copy(cube, project.path().join("cube.mesh")).unwrap();
    let layered = |id: &str, layer: &str, position: [f64; 3], components: Vec<Value>| {
        let mut object = at(id, position, components);
        object["props"] = json!({ "layer": layer });
        object
    };
    let shown = component("StaticMeshComponent", json!({ "mesh_asset": "cube.mesh" }));
    let floor = json!({ "half_extents": [10.0, 0.5, 10.0] });
    let mut lamp = LightComponent::default();
    lamp.general.light_type = LightType::Point;
    let mut scenery = layered("house", "scenery", [3.0, 0.0, 0.0], vec![shown]);
    scenery["transform"]["scale"] = json!([0.01, 0.01, 0.01]);
    let level = json!({
        "version": "2.3", "components": {}, "metadata": {},
        "objects": [
            layered(
                "bell",
                "gameplay",
                [5.0, 1.0, 0.0],
                vec![component("ImpactSoundComponent", json!({}))],
            ),
            layered(
                "goal",
                "gameplay",
                [50.0, 1.0, 0.0],
                vec![component("ColliderComponent", json!({ "is_trigger": true }))],
            ),
            scenery,
            layered(
                "floor",
                "collision",
                [0.0, -0.5, 0.0],
                vec![component("ColliderComponent", floor)],
            ),
            layered(
                "lamp",
                "lights",
                [0.0, 4.0, 0.0],
                vec![component("LightComponent", serde_json::to_value(&lamp).unwrap())],
            ),
            at("ball", [0.0, 3.0, 0.0], vec![ball(), body(json!({}))]),
        ],
        "world_settings": {
            "level_streaming": true, "streaming_cell_size": 32.0, "streaming_load_range": 100.0
        },
    });
    std::fs::write(project.path().join("a.level"), level.to_string()).unwrap();
    let content = ContentRoot::project(project.path());
    pulsar_game::standalone::prepare_engine(&content).unwrap();
    pulsar_content::set_current(Some(content));
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 0);
    game.set_blocking_level_loads(true);
    game.request_level("a.level");
    game.process_level_requests().expect("it loads");
    assert!(game.level_streaming().is_some(), "it streams");

    let parts = [
        ("gameplay", "bell"),
        ("scenery", "house"),
        ("collision", "floor"),
        ("lights", "lamp"),
    ];
    // Every combination, one layer changed each time, all off among them.
    for n in 0..=16u32 {
        let on = (n ^ (n >> 1)) ^ 0b1111;
        for (bit, (layer, _)) in parts.iter().enumerate() {
            let store = game.scene_store.read();
            assert!(layers::set_on(&store.world, layer, on >> bit & 1 != 0));
        }
        let done = |game: &TickLoop| {
            let store = game.scene_store.read();
            parts.iter().all(|(l, _)| layers::is_ready(&store.world, l))
        };
        for step in 0.. {
            tick(&mut game);
            if done(&game) {
                break;
            }
            assert!(step < 1000, "{on:04b} never comes");
            std::thread::sleep(Duration::from_millis(1));
        }
        for (bit, (layer, id)) in parts.iter().enumerate() {
            let is = in_world(&game, id);
            assert_eq!(is, on >> bit & 1 != 0, "{layer} of {on:04b}");
        }
        assert!(in_world(&game, "goal"), "a trigger stays");
        {
            let store = game.scene_store.read();
            let meshes = store.world.query::<&StaticMeshComponent>().count();
            let lamps = store.world.query::<&LightComponent>().count();
            assert_eq!(meshes, (on >> 1 & 1) as usize, "meshes of {on:04b}");
            assert_eq!(lamps, (on >> 3 & 1) as usize, "lights of {on:04b}");
            let ball = store.world.entity_for("ball").unwrap();
            let mut over = store.world.get::<Transform>(ball).unwrap().load();
            over.position = [0.0, 0.6, 0.0];
            write_transforms(&store.world, &[(ball, over)]);
        }
        for _ in 0..90 {
            tick(&mut game);
        }
        let [_, y, _] = position(&game, "ball");
        let stands = on >> 2 & 1 != 0;
        assert_eq!(y > 0.4, stands, "{on:04b}: the ball is at {y}");
    }
}

/// Streaming takes nothing from what moves. A body that flies low over the
/// floor is where it would be if the whole level were in the world, in every
/// tick. A ball that rolls over the seams of the floor bounces at them, which
/// makes a metre out of a millionth of one, streaming or not: it is compared
/// for its first seams, and stays on the floor to the end.
#[test]
fn what_moves_goes_the_same_way_with_streaming_and_without() {
    let _project = session();
    let go = |streams: bool| {
        let project = tempfile::tempdir().unwrap();
        let mut objects: Vec<Value> = (-60..60)
            .map(|n| {
                let half = TILE * 0.5;
                let collider = json!({ "half_extents": [half, 0.5, half] });
                let floor = vec![component("ColliderComponent", collider)];
                at(&format!("tile{n}"), [f64::from(n) * TILE, -0.5, 0.0], floor)
            })
            .collect();
        let moves = |speed: f64, gravity: f64| {
            body(json!({
                "linear_velocity": [speed, 0.0, 0.0],
                "linear_damping": 0.0,
                "gravity_scale": gravity,
            }))
        };
        let start = -1100.0;
        objects.push(at(
            "rolls",
            [start, 0.55, 0.0],
            vec![ball(), moves(60.0, 1.0)],
        ));
        objects.push(at(
            "flies",
            [start, 1.5, 4.0],
            vec![ball(), moves(120.0, 0.0)],
        ));
        let level = json!({
            "version": "2.3", "objects": objects, "components": {}, "metadata": {},
            "world_settings": {
                "level_streaming": streams,
                "streaming_cell_size": 32.0,
                "streaming_load_range": 100.0
            },
        });
        std::fs::write(project.path().join("a.level"), level.to_string()).unwrap();
        pulsar_content::set_current(Some(ContentRoot::project(project.path())));
        let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 0);
        game.request_level("a.level");
        game.process_level_requests().expect("it loads");
        assert_eq!(game.level_streaming().is_some(), streams);
        let ticks = (10.0 / HEADLESS_STEP.as_secs_f64()) as usize;
        let way = (0..ticks).map(|_| {
            tick(&mut game);
            ["rolls", "flies"].map(|id| position(&game, id))
        });
        way.collect::<Vec<_>>()
    };
    let (whole, streamed) = (go(false), go(true));
    let apart = |step: usize, body: usize| {
        let (is, was): ([f64; 3], [f64; 3]) = (streamed[step][body], whole[step][body]);
        let apart = is.iter().zip(was).map(|(a, b)| (a - b).abs());
        apart.fold(0.0, f64::max)
    };
    for (step, [rolls, flies]) in streamed.iter().enumerate().take(whole.len()) {
        assert!(apart(step, 1) < 1.0e-6, "tick {step}: it flies {flies:?}");
        assert!(
            step > 100 || apart(step, 0) < 1.0e-4,
            "tick {step}: it rolls {rolls:?}"
        );
        assert!(rolls[1] > 0.4, "tick {step}: it fell, {rolls:?}");
    }
    let [rolls, flies] = streamed.last().unwrap();
    assert!(
        flies[0] > 50.0 && rolls[0] > -900.0,
        "they went far: {rolls:?}, {flies:?}"
    );
}

/// A level need not list the material slots of its meshes. Loading fills them
/// in, which is nothing play changed: the object leaves when it is far away.
#[test]
fn a_mesh_whose_slots_the_level_does_not_list_leaves() {
    let _project = session();
    let project = tempfile::tempdir().unwrap();
    let cube = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../vendor/meshes/component/primitives/SM_Cube.mesh"
    );
    std::fs::copy(cube, project.path().join("cube.mesh")).unwrap();
    let mesh = |id: &str, x: f64| {
        let shown = component("StaticMeshComponent", json!({ "mesh_asset": "cube.mesh" }));
        let mut object = at(id, [x, 0.0, 0.0], vec![shown]);
        object["transform"]["scale"] = json!([0.01, 0.01, 0.01]);
        object
    };
    let level = json!({
        "version": "2.3", "components": {}, "metadata": {},
        "objects": [mesh("near", 0.0), mesh("painted", 1.0), mesh("far", 5000.0)],
        "world_settings": {
            "level_streaming": true, "streaming_cell_size": 32.0, "streaming_load_range": 100.0
        },
    });
    std::fs::write(project.path().join("a.level"), level.to_string()).unwrap();
    let content = ContentRoot::project(project.path());
    pulsar_game::standalone::prepare_engine(&content).unwrap();
    pulsar_content::set_current(Some(content));
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 0);
    game.set_blocking_level_loads(true);
    game.request_level("a.level");
    game.process_level_requests().expect("it loads");
    assert!(in_world(&game, "near") && !in_world(&game, "far"));

    let slots = |game: &TickLoop, id: &str| {
        let store = game.scene_store.read();
        let entity = store.world.entity_for(id).unwrap();
        let mesh = pulsar_scene_model::attachments::instances(&store.world, entity)[0];
        let shown = store.world.get::<StaticMeshComponent>(mesh).unwrap();
        shown.material_slots.slots.len()
    };
    for _ in 0..500 {
        if slots(&game, "near") > 0 && slots(&game, "painted") > 0 {
            break;
        }
        tick(&mut game);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(slots(&game, "near") > 0, "loading fills them in");
    {
        let mut store = game.scene_store.write();
        let entity = store.world.entity_for("painted").unwrap();
        let mesh = pulsar_scene_model::attachments::instances(&store.world, entity)[0];
        let mut shown = store.world.get_mut::<StaticMeshComponent>(mesh).unwrap();
        shown.material_slots.slots[0].material_asset = "materials/limestone.mat".into();
        drop(shown);
        store.world.set_asset_focus([5000.0, 0.0, 0.0]);
    }
    for _ in 0..10 {
        tick(&mut game);
    }
    assert!(in_world(&game, "far") && !in_world(&game, "near"));
    // What play changed leaves too, and comes back as it was. A mesh with another
    // value is measured in the background first, and looked at every five seconds.
    for _ in 0..1200 {
        if !in_world(&game, "painted") {
            break;
        }
        tick(&mut game);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(!in_world(&game, "painted"), "it stays for good");
    game.scene_store
        .write()
        .world
        .set_asset_focus([0.0, 0.0, 0.0]);
    for _ in 0..10 {
        tick(&mut game);
    }
    let store = game.scene_store.read();
    let paint = |id: &str| {
        let entity = store.world.entity_for(id).unwrap();
        let mesh = pulsar_scene_model::attachments::instances(&store.world, entity)[0];
        let shown = store.world.get::<StaticMeshComponent>(mesh).unwrap();
        let slot = shown.material_slots.slots.first();
        slot.map(|slot| slot.material_asset.to_string())
    };
    assert_eq!(paint("painted").as_deref(), Some("materials/limestone.mat"));
    assert_ne!(paint("near").as_deref(), Some("materials/limestone.mat"));
}

/// The floor is made of meshes: a collider of what its object shows, one of what
/// is under it, and one that names the file. A body that falls, one that a script
/// puts far away and one that flies have it under them, or stay where they are
/// until it is loaded. Those who walk have a way over a part that came in after
/// the level began.
#[test]
fn a_floor_made_of_meshes_is_solid_when_a_body_gets_there() {
    let _project = session();
    let project = tempfile::tempdir().unwrap();
    let cube = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../vendor/meshes/component/primitives/SM_Cube.mesh"
    );
    // Files of their own: a tile's is loaded when that comes in.
    let far = |n: i32| n.rem_euclid(10);
    for n in 0..10 {
        std::fs::copy(cube, project.path().join(format!("cube{n}.mesh"))).unwrap();
    }
    let content = ContentRoot::project(project.path());
    pulsar_game::standalone::prepare_engine(&content).unwrap();
    pulsar_content::set_current(Some(content));
    let reach = engine_backend::scene::asset_geometry::asset_geometry("cube0.mesh").unwrap();
    let half = reach.vertices[0][1].abs();
    let shown = |n: i32| {
        let mesh = json!({ "mesh_asset": format!("cube{}.mesh", far(n)) });
        component("StaticMeshComponent", mesh)
    };
    let solid = |mesh: Option<String>| {
        let shape = json!({ "shape": "TriangleMesh", "mesh": mesh.unwrap_or_default() });
        component("ColliderComponent", shape)
    };
    let scale = json!([
        10.0 / f64::from(half),
        0.5 / f64::from(half),
        10.0 / f64::from(half)
    ]);
    let mut objects: Vec<Value> = Vec::new();
    for n in -150..150_i32 {
        let id = format!("tile{n}");
        let place = [f64::from(n) * TILE, -0.5, 0.0];
        match n.rem_euclid(3) {
            0 => {
                let mut tile = at(&id, place, vec![solid(None), shown(n)]);
                tile["transform"]["scale"] = scale.clone();
                objects.push(tile);
            }
            1 => {
                objects.push(at(&id, place, vec![solid(None)]));
                let mut part = at(&format!("{id} part"), [0.0; 3], vec![shown(n)]);
                part["parent"] = json!(id);
                part["transform"]["scale"] = scale.clone();
                objects.push(part);
            }
            _ => {
                let file = format!("cube{}.mesh", far(n));
                let mut tile = at(&id, place, vec![solid(Some(file))]);
                tile["transform"]["scale"] = scale.clone();
                objects.push(tile);
            }
        }
    }
    let flight = json!({ "linear_velocity": [100.0, 0.0, 0.0], "linear_damping": 0.0 });
    objects.push(at("flying", [600.0, 0.6, 0.0], vec![ball(), body(flight)]));
    for (n, id) in ["resting0", "resting1", "resting2"].iter().enumerate() {
        let x = -2000.0 + n as f64 * TILE;
        objects.push(at(id, [x, 0.6, 0.0], vec![ball(), body(json!({}))]));
    }
    let hits = vec![ball(), body(json!({}))];
    objects.push(at("traveller", [0.0, 1.0, 5.0], hits));
    let navmesh = json!({ "fits_level": false, "size": [3.0 * TILE, 4.0, 10.0] });
    let navmesh = component("NavmeshComponent", navmesh);
    objects.push(at("navmesh", [-2000.0 + TILE, 0.0, 0.0], vec![navmesh]));
    let level = json!({
        "version": "2.3", "objects": objects, "components": {}, "metadata": {},
        "world_settings": {
            "level_streaming": true, "streaming_cell_size": 32.0, "streaming_load_range": 100.0
        },
    });
    std::fs::write(project.path().join("a.level"), level.to_string()).unwrap();

    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 0);
    game.request_level("a.level");
    game.process_level_requests().expect("it loads");
    let (_, cells) = game.level_streaming().expect("it streams").cells();
    assert!(cells > 50, "the floor streams: {cells}");

    let start = position(&game, "flying")[0];
    let mut traveller = 0.0;
    let mut most = 0;
    for step in 0..400 {
        if step % 100 == 60 {
            // One tile further each time, so that it is on each kind.
            traveller = 1500.0 + f64::from(step);
            let store = game.scene_store.read();
            let entity = store.world.entity_for("traveller").unwrap();
            let mut there = store.world.get::<Transform>(entity).unwrap().load();
            there.position = [(traveller / TILE).round() * TILE, 1.0, 5.0];
            traveller = there.position[0];
            write_transforms(&store.world, &[(entity, there)]);
        }
        tick(&mut game);
        // Real time passes for the files that are read.
        std::thread::sleep(Duration::from_millis(2));
        for id in ["resting0", "resting1", "resting2", "flying", "traveller"] {
            let [x, y, _] = position(&game, id);
            assert!(
                y > 0.4,
                "{id} fell through the floor at {x}: {y} in tick {step}"
            );
        }
        most = most.max(game.level_streaming().unwrap().cells().0);
    }
    for id in ["resting0", "resting1", "resting2", "traveller"] {
        let y = position(&game, id)[1];
        assert!((y - 0.5).abs() < 0.05, "{id} lies on the floor: {y}");
    }
    assert!((position(&game, "traveller")[0] - traveller).abs() < 1.0);
    let flown = position(&game, "flying")[0] - start;
    assert!(flown > 100.0, "it did not wait all the time: {flown}");
    assert!(
        most < cells / 2,
        "most of the level was out: {most} of {cells}"
    );

    let from = DVec3::new(-2000.0, 0.0, 3.0);
    let to = from + DVec3::X * 2.0 * TILE;
    let way = |game: &TickLoop| {
        let store = game.scene_store.read();
        let route = navigation::of(&store.world)?
            .read()
            .route("", from, to)
            .ok()?;
        (!route.partial).then_some(route.length)
    };
    // The tiles are built in real time.
    let end = Instant::now() + Duration::from_secs(40);
    let long = loop {
        if let Some(long) = way(&game) {
            break long;
        }
        assert!(Instant::now() < end, "there is no way over the floor");
        tick(&mut game);
        std::thread::sleep(Duration::from_millis(2));
    };
    assert!(long < 2.0 * TILE + 1.0, "it is straight: {long}");
}

/// A ball hangs on a joint from a fixed one 60 m above, cells apart, with nothing
/// else to keep that one's cell: the joint names `name`, which `anchor` is
/// called.
fn hangs_from_another_cell(name: &str) {
    let _project = session();
    let project = tempfile::tempdir().unwrap();
    let mut objects: Vec<Value> = (-10..10)
        .map(|n| {
            let half = TILE * 0.5;
            let collider = json!({ "half_extents": [half, 0.5, half] });
            let floor = vec![component("ColliderComponent", collider)];
            at(&format!("tile{n}"), [f64::from(n) * TILE, -0.5, 0.0], floor)
        })
        .collect();
    let fixed = body(json!({ "body_type": "Static" }));
    let mut anchor = at("anchor", [-2000.0, 80.0, 0.0], vec![ball(), fixed]);
    anchor["name"] = json!(name);
    objects.push(anchor);
    let joint = component(
        "JointComponent",
        json!({
            "kind": "BallSocket",
            "connected_object": name,
            "anchor": [0.0, 60.0, 0.0],
        }),
    );
    objects.push(at(
        "hanging",
        [-2000.0, 20.0, 0.0],
        vec![ball(), body(json!({})), joint],
    ));
    let level = json!({
        "version": "2.3", "objects": objects, "components": {}, "metadata": {},
        "world_settings": {
            "level_streaming": true, "streaming_cell_size": 32.0, "streaming_load_range": 100.0
        },
    });
    std::fs::write(project.path().join("a.level"), level.to_string()).unwrap();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));

    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 0);
    game.request_level("a.level");
    game.process_level_requests().expect("it loads");
    assert!(game.level_streaming().is_some(), "it streams");
    for step in 0..180 {
        tick(&mut game);
        let [_, y, _] = position(&game, "hanging");
        assert!(
            (y - 20.0).abs() < 0.5,
            "it let go: {y} in tick {step}, the anchor in the world: {}",
            in_world(&game, "anchor")
        );
    }
    assert!(in_world(&game, "anchor"), "the joint holds it here");
}

#[test]
fn a_joint_holds_across_a_cell_edge_to_one_whose_name_is_its_id() {
    hangs_from_another_cell("anchor");
}

/// A joint names its partner by the object's name, as the editor shows it, which
/// need not be its id.
#[test]
fn a_joint_holds_across_a_cell_edge_to_one_named_otherwise_than_its_id() {
    hangs_from_another_cell("Hook");
}
