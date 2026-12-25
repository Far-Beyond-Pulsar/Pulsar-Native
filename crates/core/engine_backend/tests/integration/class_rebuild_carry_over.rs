//! Rebuilding a class instance keeps what its components hold beyond their
//! data (`carry_over`), each slot's on the slot's new component.

use engine_backend::scene::classes::{rebuild_class_instance, CarriedSlots};
use engine_backend::scene::SpawnObject;
use engine_class_derive::{engine_class, register_world_component};
use pulsar_class::world::{generated_children, instantiate_class};
use pulsar_class::{ClassInstance, ClassRegistry};
use pulsar_scene_model::attachments;
use pulsar_scenedb::{Entity, World};
use serde_json::json;

#[engine_class(
    category = "Test",
    default,
    clone,
    debug,
    serialize,
    deserialize,
    no_register
)]
pub struct CarrySlot {
    #[property]
    pub value: f32,
    #[serde(skip)]
    pub unsaved: u32,
}

#[register_world_component(carry_over = keep_unsaved)]
impl CarrySlot {}

fn keep_unsaved(previous: &CarrySlot, next: &mut CarrySlot) {
    next.unsaved = previous.unsaved;
}

/// The object's one `CarrySlot` instance entity (a class root also holds the `ClassInstance` record).
fn slot_of(world: &World, object: Entity) -> Entity {
    attachments::instances(world, object)
        .into_iter()
        .find(|&instance| world.get::<CarrySlot>(instance).is_some())
        .unwrap()
}

fn held(world: &World, object: Entity) -> (f32, u32) {
    let slot = world.get::<CarrySlot>(slot_of(world, object)).unwrap();
    (slot.value, slot.unsaved)
}

#[test]
fn a_rebuilt_class_instance_carries_each_slot_over() {
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join("src").join("classes").join("Carrier");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("graph_save.json"), "{}").unwrap();
    // Two slots of one class: the first on the root, the second on a child.
    let prefab = json!({
        "prefab_version": 1,
        "name": "Carrier",
        "components": [
            { "class_name": "CarrySlot", "enabled": true, "data": { "value": 1.0 } },
            { "class_name": "CarrySlot", "enabled": true, "data": { "value": 2.0 } }
        ],
        "blueprint_class": { "class_path": "", "variable_defaults": {} }
    });
    std::fs::write(dir.join("prefab.json"), prefab.to_string()).unwrap();
    let registry = ClassRegistry::scan(project.path());
    let def = registry
        .by_name("Carrier")
        .unwrap()
        .load_definition()
        .unwrap();

    let mut world = World::new();
    let spawn = |world: &mut World, id: &str| {
        instantiate_class(
            world,
            &def,
            ClassInstance::default(),
            SpawnObject::new(id).with_id(id),
        )
        .unwrap()
        .root()
    };
    let root = spawn(&mut world, "a");
    let other = spawn(&mut world, "b");
    let child = generated_children(&world, root)[0];
    for (object, unsaved) in [(root, 10), (child, 20)] {
        let slot = slot_of(&world, object);
        world.get_mut::<CarrySlot>(slot).unwrap().unsaved = unsaved;
    }

    let rebuilt = rebuild_class_instance(&mut world, root, &registry).unwrap();

    assert_eq!(rebuilt[0], root);
    assert_eq!(held(&world, root), (1.0, 10));
    assert_eq!(held(&world, rebuilt[1]), (2.0, 20));
    // Another instance of the class takes nothing.
    assert_eq!(held(&world, other), (1.0, 0));

    // Taken before the instance is torn down (an undo history's delete), and handed to the one
    // built in its place, the child's included.
    let taken = CarriedSlots::of(&world, root);
    for object in [rebuilt[1], root] {
        let slot = slot_of(&world, object);
        world.get_mut::<CarrySlot>(slot).unwrap().unsaved = 0;
    }
    taken.carry_into(&mut world, &rebuilt);
    assert_eq!(held(&world, root), (1.0, 10));
    assert_eq!(held(&world, rebuilt[1]), (2.0, 20));
}
