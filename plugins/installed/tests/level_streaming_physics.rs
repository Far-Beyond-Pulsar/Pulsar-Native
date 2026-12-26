//! Physics in a level that streams (`docs/public/docs/engine-dev/scene-data/level-streaming.md`):
//! the static colliders of the scenery come and go, and whatever falls, flies
//! or walks has ground under it, wherever the viewer is.

use installed_plugins as _;

use engine_backend::scene::hierarchy_transform::write_transforms;
use engine_backend::scene::{SceneWorldExt, Transform};
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use serde_json::{json, Value};

#[path = "common/blueprint_game.rs"]
#[allow(dead_code)]
mod blueprint_game;
use blueprint_game::component;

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
