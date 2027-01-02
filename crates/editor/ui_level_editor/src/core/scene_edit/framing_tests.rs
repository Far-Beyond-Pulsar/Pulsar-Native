use engine_backend::scene::pick::PickShape;
use engine_backend::scene::{SpawnObject, TransformValue};
use glam::Vec3;

use super::*;

/// A test kind that draws a cube of this half side.
pub(crate) struct Cube(pub(crate) f32);

inventory::submit! {
    engine_backend::scene::pick::PickRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "test.framing_cube",
        shape: |world, object| {
            let half = Vec3::splat(world.get::<Cube>(object)?.0);
            Some(PickShape::Box { min: -half, max: half })
        },
        hit: None,
        triangles: None,
        sub_objects: None,
    }
}

fn place(world: &mut World, position: [f64; 3], parent: Option<Entity>) -> Entity {
    let transform = TransformValue {
        position,
        ..Default::default()
    };
    let spec = SpawnObject::new("object")
        .with_parent(parent)
        .with_transform(transform);
    world.spawn_object(spec).unwrap()
}

/// How far the camera stands from `centre` to see `entity`, looking down -Z.
fn distance(world: &World, entity: Entity, centre: DVec3) -> f64 {
    let at = viewpoint(world, entity, DVec3::NEG_Z, DEFAULT_FOV_Y);
    assert!((at.x - centre.x).abs() < 1e-3, "{at}");
    assert!((at.y - centre.y).abs() < 1e-3, "{at}");
    at.z - centre.z
}

#[test]
fn the_distance_follows_the_size_of_what_is_drawn() {
    // A 5 cm cube, a 200 m one and a planet of 6,000 km, each a long way out.
    let at = [2.0e7, 5.0, -3.0e7];
    for half in [0.025_f32, 100.0, 6.0e6] {
        let mut world = World::new();
        let object = place(&mut world, at, None);
        world.insert(object, Cube(half));
        let radius = f64::from(half) * 3.0_f64.sqrt();
        let distance = distance(&world, object, DVec3::from_array(at));
        assert!(distance > radius, "inside it: {distance} for {radius}");
        assert!(distance - radius < 5_001.0, "too far to draw: {distance}");
        if half < 1.0 {
            assert!(distance < 0.5, "a speck: {distance}");
        }
        if half == 100.0 {
            assert!(distance > 2.6 * radius, "does not fit: {distance}");
        }
    }
}

#[test]
fn what_is_under_an_object_is_framed_with_it() {
    let mut world = World::new();
    let folder = place(&mut world, [0.0; 3], None);
    for x in [-10.0, 30.0] {
        let child = place(&mut world, [x, 0.0, 0.0], Some(folder));
        world.insert(child, Cube(1.0));
    }
    assert!(distance(&world, folder, DVec3::new(10.0, 0.0, 0.0)) > 21.0);
}

#[test]
fn an_object_that_draws_nothing_keeps_the_fixed_distance() {
    let mut world = World::new();
    let empty = place(&mut world, [3.0, 0.0, 0.0], None);
    assert_eq!(distance(&world, empty, DVec3::new(3.0, 0.0, 0.0)), 8.0);
}

#[test]
fn a_request_keeps_the_view_direction_and_names_a_gone_object() {
    let mut world = World::new();
    let object = place(&mut world, [3.0, 0.0, 0.0], None);
    let id = world.stable_id_of(object).unwrap().to_string();
    let (reply, _answer) = std::sync::mpsc::channel();
    let mut request = FramingRequest { object: id, reply };
    let camera = EditorCameraState {
        position: [50.0, 0.0, 0.0],
        yaw: std::f32::consts::FRAC_PI_2,
        pitch: 0.0,
    };
    let to = frame_request(&world, &request, camera, DEFAULT_FOV_Y).unwrap();
    assert!((to.yaw - camera.yaw).abs() < 1e-6, "{to:?}");
    // Looking along +X, so 8 back from the object.
    assert!((to.position[0] + 5.0).abs() < 1e-3, "{to:?}");

    request.object = "gone".into();
    let error = frame_request(&world, &request, camera, DEFAULT_FOV_Y).unwrap_err();
    assert!(error.contains("gone"), "{error}");
}
