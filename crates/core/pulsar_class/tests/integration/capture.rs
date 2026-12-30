//! Making a class's prefab from objects in a world.

use pulsar_class::world::{
    attach_components, component_records, generated_children, instantiate_class,
};
use pulsar_class::{capture_prefab, CaptureError, ClassDefinition, ClassInstance, PrefabAsset};
use pulsar_scene_model::{
    ComponentInstance, Name, SceneWorldExt, SpawnObject, Transform, TransformValue,
};
use pulsar_scenedb::{Entity, World};
use serde_json::json;

fn object(
    world: &mut World,
    name: &str,
    parent: Option<Entity>,
    position: [f64; 3],
    lamps: &[&str],
) -> Entity {
    let mut spawn = SpawnObject::new(name)
        .with_id(name)
        .with_transform(TransformValue {
            position,
            ..Default::default()
        });
    spawn.parent = parent;
    let entity = world.spawn_object(spawn).unwrap();
    let records = lamps
        .iter()
        .map(|label| ComponentInstance {
            class_name: "TestLamp".into(),
            enabled: true,
            data: json!({ "intensity": 1.0, "label": label }),
        })
        .collect();
    attach_components(world, entity, records);
    entity
}

fn definition(prefab: PrefabAsset) -> ClassDefinition {
    ClassDefinition {
        id: "captured".into(),
        name: "Captured".into(),
        prefab,
        ..Default::default()
    }
}

fn labels(world: &World, entity: Entity) -> Vec<String> {
    component_records(world, entity)
        .into_iter()
        .filter(|record| record.class_name == "TestLamp")
        .map(|record| record.data["label"].as_str().unwrap().to_string())
        .collect()
}

fn position(world: &World, entity: Entity) -> [f64; 3] {
    world.get::<Transform>(entity).unwrap().load().position
}

#[test]
fn an_instance_of_a_captured_object_has_its_components_and_children() {
    let mut world = World::new();
    let table = object(&mut world, "table", None, [5.0, 0.0, 0.0], &["top"]);
    let folder = object(&mut world, "folder", Some(table), [1.0, 0.0, 0.0], &[]);
    object(
        &mut world,
        "leg",
        Some(folder),
        [0.0, 2.0, 0.0],
        &["a", "b"],
    );

    let captured = capture_prefab(&world, &[table]).unwrap();
    assert_eq!(captured.dropped, 1, "the folder");
    assert_eq!(captured.transform.position, [5.0, 0.0, 0.0]);
    assert_eq!(captured.parent, None);

    let mut placed = World::new();
    let root = instantiate_class(
        &mut placed,
        &definition(captured.prefab),
        ClassInstance::default(),
        SpawnObject::new("copy").with_id("copy"),
    )
    .unwrap()
    .root();

    assert_eq!(labels(&placed, root), ["top"]);
    let children = generated_children(&placed, root);
    assert_eq!(
        children.len(),
        1,
        "the leg's two components share an object"
    );
    assert_eq!(labels(&placed, children[0]), ["a", "b"]);
    assert_eq!(placed.get::<Name>(children[0]).unwrap().0, "leg");
    assert_eq!(position(&placed, children[0]), [1.0, 2.0, 0.0]);
}

#[test]
fn several_objects_go_under_a_root_in_their_middle() {
    let mut world = World::new();
    let left = object(&mut world, "left", None, [0.0, 0.0, 0.0], &["l"]);
    let right = object(&mut world, "right", None, [4.0, 0.0, 0.0], &["r"]);

    let captured = capture_prefab(&world, &[left, right]).unwrap();
    assert_eq!(captured.transform.position, [2.0, 0.0, 0.0]);

    let mut placed = World::new();
    let root = instantiate_class(
        &mut placed,
        &definition(captured.prefab),
        ClassInstance::default(),
        SpawnObject::new("copy").with_id("copy"),
    )
    .unwrap()
    .root();

    assert!(labels(&placed, root).is_empty());
    let positions: Vec<_> = generated_children(&placed, root)
        .into_iter()
        .map(|child| position(&placed, child))
        .collect();
    assert_eq!(positions, [[-2.0, 0.0, 0.0], [2.0, 0.0, 0.0]]);
}

#[test]
fn nothing_and_placed_classes_are_refused() {
    let mut world = World::new();
    let empty = object(&mut world, "empty", None, [0.0; 3], &[]);
    assert_eq!(
        capture_prefab(&world, &[empty]).unwrap_err(),
        CaptureError::Empty
    );

    let lamp = object(&mut world, "lamp", None, [0.0; 3], &["x"]);
    let captured = capture_prefab(&world, &[lamp]).unwrap();
    let root = instantiate_class(
        &mut world,
        &definition(captured.prefab),
        ClassInstance::default(),
        SpawnObject::new("instance").with_id("instance"),
    )
    .unwrap()
    .root();
    assert_eq!(
        capture_prefab(&world, &[root]).unwrap_err(),
        CaptureError::ContainsClass
    );
}
