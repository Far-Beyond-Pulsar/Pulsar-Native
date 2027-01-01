use std::path::Path;

use engine_backend::scene::pick::{PickRegistration, PickShape, RayTest};
use engine_backend::scene::{SpawnObject, TransformValue};
use glam::Vec3;

use super::*;

/// A test kind: a floor 10 across whose top is at its origin.
struct Floor;

inventory::submit! {
    PickRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "test.surface_tool_floor",
        shape: |world, object| {
            world.get::<Floor>(object)?;
            Some(PickShape::Custom {
                min: Vec3::new(-5.0, -1.0, -5.0),
                max: Vec3::new(5.0, 0.0, 5.0),
            })
        },
        hit: Some(|world, object, ray| {
            world.get::<Floor>(object)?;
            let t = -ray.origin.y / ray.direction.y;
            let at = ray.origin + ray.direction * t;
            let on = at.x.abs() <= 5.0 && at.z.abs() <= 5.0;
            Some(RayTest::Done(on.then_some(t)))
        }),
        triangles: None,
        sub_objects: None,
    }
}

/// A test kind: one triangle from its origin up to a metre above, in a pick box
/// that is larger.
struct Flag;

inventory::submit! {
    PickRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "test.surface_tool_flag",
        shape: |world, object| {
            world.get::<Flag>(object)?;
            let half = Vec3::splat(2.0);
            Some(PickShape::Box { min: -half, max: half })
        },
        hit: None,
        triangles: Some(|world, wanted, visit| {
            for (object, _) in world.query::<&Flag>() {
                if wanted(object) && !visit(object, [Vec3::ZERO, Vec3::X, Vec3::Y]) {
                    return;
                }
            }
        }),
        sub_objects: None,
    }
}

/// A never-saved level with a floor at height 1 and a flag at height 5.
fn level() -> StateArc {
    let state: StateArc = Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
    sessions::register_editor(&state);
    {
        let state = state.read();
        let mut world = state.scene.world_mut();
        let mut place = |id: &str, y: f64| {
            let transform = TransformValue {
                position: [0.0, y, 0.0],
                ..Default::default()
            };
            let spec = SpawnObject::new(id).with_id(id).with_transform(transform);
            world.spawn_object(spec).unwrap()
        };
        let floor = place("floor", 1.0);
        let flag = place("flag", 5.0);
        world.insert(floor, Floor);
        world.insert(flag, Flag);
    }
    state
}

fn call(args: Value) -> Result<Value, String> {
    execute_ai_tool(Path::new(""), "level_editor_find_surface", args)
        .map_err(|error| error.to_string())
}

fn near(value: &Value, expected: [f64; 3]) {
    for (axis, expected) in expected.into_iter().enumerate() {
        let got = value[axis].as_f64().unwrap();
        assert!((got - expected).abs() < 1e-4, "{value} for {expected:?}");
    }
}

#[test]
fn the_ground_below_points_is_found_or_said_to_be_absent() {
    let _registry = sessions::registry_lock();
    let state = level();

    let found = call(json!({ "points": [[2.0, 10.0, 0.0], [50.0, 10.0, 0.0]] })).unwrap();
    let hit = &found["points"][0]["hit"];
    near(&hit["position"], [2.0, 1.0, 0.0]);
    near(&hit["normal"], [0.0, 1.0, 0.0]);
    assert_eq!(hit["object"]["id"], "floor");
    assert_eq!(hit["basis"], "drawn");
    assert_eq!(found["points"][1]["hit"], Value::Null);
    assert_eq!(found["points"][1].get("not_loaded"), None);

    let through = call(json!({ "points": [[2.0, 10.0, 0.0]], "ignore_ids": ["floor"] })).unwrap();
    assert_eq!(through["points"][0]["hit"], Value::Null);
    let up = call(json!({ "points": [[2.0, -3.0, 0.0]], "direction": [0.0, 2.0, 0.0] })).unwrap();
    near(&up["points"][0]["hit"]["position"], [2.0, 1.0, 0.0]);
    near(&up["points"][0]["hit"]["normal"], [0.0, -1.0, 0.0]);

    sessions::unregister_editor(&state);
}

#[test]
fn bounds_are_of_the_triangles_where_there_are_any() {
    let _registry = sessions::registry_lock();
    let state = level();

    let found = call(json!({ "bounds_of": ["flag", "floor"] })).unwrap();
    let flag = &found["bounds"][0];
    near(&flag["min"], [0.0, 5.0, 0.0]);
    near(&flag["max"], [1.0, 6.0, 0.0]);
    assert_eq!(flag["basis"], "triangles");
    let floor = &found["bounds"][1];
    near(&floor["size"], [10.0, 1.0, 10.0]);
    assert_eq!(floor["basis"], "boxes");
    assert_eq!(found.get("points"), None);

    // A shape without triangles on the same object counts by its box.
    {
        let state = state.read();
        let mut world = state.scene.world_mut();
        let flag = world.entity_for("flag").unwrap();
        world.insert(flag, Floor);
    }
    let both = call(json!({ "bounds_of": ["flag"] })).unwrap();
    near(&both["bounds"][0]["min"], [-5.0, 4.0, -5.0]);
    near(&both["bounds"][0]["max"], [5.0, 6.0, 5.0]);
    assert_eq!(both["bounds"][0]["basis"], "boxes");

    sessions::unregister_editor(&state);
}

#[test]
fn a_call_that_cannot_be_answered_says_why() {
    let _registry = sessions::registry_lock();
    let state = level();

    let refused = |args| call(args).unwrap_err();
    assert!(refused(json!({})).contains("Pass `points`"));
    let flat = refused(json!({ "points": [[0.0, 0.0, 0.0]], "direction": [0.0, 0.0, 0.0] }));
    assert!(flat.contains("direction"), "{flat}");
    let many = vec![[0.0; 3]; MAX_POINTS + 1];
    assert!(refused(json!({ "points": many })).contains("At most"));
    for args in [
        json!({ "bounds_of": ["gone"] }),
        json!({ "points": [[0.0, 0.0, 0.0]], "ignore_ids": ["gone"] }),
    ] {
        let error = refused(args);
        assert!(error.contains("No object with id 'gone'"), "{error}");
    }

    sessions::unregister_editor(&state);
}
