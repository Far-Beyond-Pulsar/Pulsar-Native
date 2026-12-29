//! Physics in a level that streams (`docs/public/docs/engine-dev/scene-data/level-streaming.md`):
//! the static colliders of the scenery come and go, and whatever falls, flies
//! or walks has ground under it, wherever the viewer is.

#![expect(clippy::disallowed_methods)]

use installed_plugins as _;

use engine_backend::scene::hierarchy_transform::write_transforms;
use engine_backend::scene::level_streaming::layers;
use engine_backend::scene::{SceneWorldExt, Transform};
use installed_plugins::meshes_plugin::meshes_component::StaticMeshComponent;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use serde_json::{json, Value};

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::component;

/// Floor tiles are this long, and their top is at 0.
const TILE: f64 = 20.0;

/// The project that is open is one for the whole process.
static PROJECT: std::sync::Mutex<()> = std::sync::Mutex::new(());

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
    let _project = PROJECT.lock().unwrap_or_else(|failed| failed.into_inner());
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
    let _project = PROJECT.lock().unwrap_or_else(|failed| failed.into_inner());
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

/// Streaming takes nothing from what moves. A body that flies low over the
/// floor is where it would be if the whole level were in the world, in every
/// tick. A ball that rolls over the seams of the floor bounces at them, which
/// makes a metre out of a millionth of one, streaming or not: it is compared
/// for its first seams, and stays on the floor to the end.
#[test]
fn what_moves_goes_the_same_way_with_streaming_and_without() {
    let _project = PROJECT.lock().unwrap_or_else(|failed| failed.into_inner());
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
    let _project = PROJECT.lock().unwrap_or_else(|failed| failed.into_inner());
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
    // What play changed leaves too, and comes back as it was.
    assert!(!in_world(&game, "painted"));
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
