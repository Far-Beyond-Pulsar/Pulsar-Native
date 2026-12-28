//! A pond in a basin of physics colliders, for the tests of fluids with the
//! plugins they meet.

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::ComponentPayload;
use serde_json::json;

/// The solid blocks: a floor at 0 m walled in at 20 m from the middle, and on
/// it a basin 8 m wide with walls 2 m high. The last is one of its walls.
/// Middles and half extents.
pub fn blocks() -> Vec<([f64; 3], [f64; 3])> {
    let mut blocks = vec![([0.0, -0.5, 0.0], [22.0, 0.5, 22.0])];
    let sides = [[-1.0, 0.0], [0.0, 1.0], [0.0, -1.0], [1.0, 0.0]];
    for (away, thick, long) in [(21.0, 1.0, 22.0), (4.5, 0.5, 5.0)] {
        for [x, z] in sides {
            let size = |along: f64| if along == 0.0 { long } else { thick };
            let height = 2.0 * thick;
            blocks.push(([x * away, height, z * away], [size(x), height, size(z)]));
        }
    }
    blocks
}

/// A shut shed on that floor, 4 x 3 m and 3 m high inside, its walls 20 cm
/// thick. Middles and half extents.
#[allow(dead_code)]
pub fn shed() -> Vec<([f64; 3], [f64; 3])> {
    let [x, z] = [-12.0, 13.0];
    vec![
        ([x, 3.1, z], [2.2, 0.1, 1.7]),
        ([x - 2.1, 1.5, z], [0.1, 1.5, 1.7]),
        ([x + 2.1, 1.5, z], [0.1, 1.5, 1.7]),
        ([x, 1.5, z - 1.6], [2.0, 1.5, 0.1]),
        ([x, 1.5, z + 1.6], [2.0, 1.5, 0.1]),
    ]
}

/// Points all over the shed, half a metre from its walls and more.
#[allow(dead_code)]
pub fn in_shed() -> impl Iterator<Item = [f64; 3]> {
    let along = |from: f64, count: i32| (0..count).map(move |index| from + f64::from(index));
    along(-13.5, 4)
        .flat_map(move |x| along(12.0, 3).flat_map(move |z| along(0.5, 3).map(move |y| [x, y, z])))
}

/// An object with one component, as the editor places it.
pub fn place(
    world: &mut World,
    name: &str,
    position: [f64; 3],
    class: &str,
    properties: &[(&str, serde_json::Value)],
) -> Entity {
    let object = world
        .spawn_object(SpawnObject::new(name).with_id(name))
        .unwrap();
    world
        .get_mut::<Transform>(object)
        .unwrap()
        .get_mut()
        .position = position;
    attach(world, object, class, properties);
    object
}

/// One more component on an object.
pub fn attach(
    world: &mut World,
    object: Entity,
    class: &str,
    properties: &[(&str, serde_json::Value)],
) {
    pulsar_world_registry::place_component(
        world,
        object,
        NewInstance::new(class),
        ComponentPayload::Default,
    )
    .unwrap();
    for (property, value) in properties {
        pulsar_world_registry::set_component_property(
            world,
            object,
            class,
            0,
            property,
            value.clone(),
        )
        .unwrap();
    }
}

#[allow(dead_code)] // Not every test file that has this module builds one.
/// The blocks, and the basin filled 1.5 m deep. Returns one of its walls.
pub fn build(world: &mut World) -> Entity {
    build_with(world, &blocks(), [0.0, 1.5, 0.0])
}

/// Solid blocks, and a pond 8 m wide with its surface at `pond`. Returns the
/// last block.
pub fn build_with(world: &mut World, blocks: &[([f64; 3], [f64; 3])], pond: [f64; 3]) -> Entity {
    let mut last = Entity::DANGLING;
    for (index, (middle, half_extents)) in blocks.iter().enumerate() {
        last = place(
            world,
            &format!("Block {index}"),
            *middle,
            "ColliderComponent",
            &[("half_extents", json!(half_extents))],
        );
    }
    place(
        world,
        "Pond",
        pond,
        "FluidBodyComponent",
        &[("size", json!([8.0, 8.0])), ("depth", json!(3.0))],
    );
    last
}
