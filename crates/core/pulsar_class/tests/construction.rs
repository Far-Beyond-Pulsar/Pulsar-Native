//! What a construction hook sets is not saved as an edit of the instance, and
//! the instance's own edits stay on top of it.

use engine_class_derive::{engine_class, register_world_component};
use pulsar_class::construction::ConstructionHook;
use pulsar_class::world::{collect_overrides, expand_from_template, instantiate_class, slot_map};
use pulsar_class::{template, ClassDefinition, ClassInstance, ClassRegistry};
use pulsar_scene_model::SpawnObject;
use pulsar_scenedb::{Entity, World};
use serde_json::json;

#[engine_class(category = "Test", default, clone, debug, serialize, deserialize)]
pub struct BuiltLamp {
    #[property]
    pub intensity: f32,
    #[property]
    pub label: String,
}

#[register_world_component]
impl BuiltLamp {}

fn lamp(world: &World, root: Entity) -> (Entity, BuiltLamp) {
    let (instance, lamp) =
        pulsar_scene_model::attachments::single_enabled_component_of::<BuiltLamp>(world, root)
            .expect("one BuiltLamp")
            .expect("typed BuiltLamp");
    (instance, lamp.clone())
}

/// Doubles the lamp's intensity: run twice on one build it would show.
fn run(world: &mut World, root: Entity, _: &ClassDefinition, _: &ClassInstance) {
    let (instance, mut lamp) = lamp(world, root);
    lamp.intensity *= 2.0;
    world.insert(instance, lamp);
}

fn applies(def: &ClassDefinition) -> bool {
    def.name == "Built"
}

inventory::submit! {
    ConstructionHook { applies, run }
}

#[test]
fn what_construction_sets_is_not_saved_and_edits_stay_on_top() {
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join("src").join("classes").join("Built");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("graph_save.json"), "{}").unwrap();
    let prefab = json!({
        "prefab_version": 1,
        "name": "Built",
        "components": [
            { "class_name": "BuiltLamp", "enabled": true, "data": { "intensity": 3.0, "label": "new" } }
        ]
    });
    std::fs::write(dir.join("prefab.json"), prefab.to_string()).unwrap();
    let registry = ClassRegistry::scan(project.path());
    let entry = registry.entries().first().expect("the class is found");
    let def = entry.load_definition().unwrap();
    let slot = def.prefab.components[0].slot_id.clone();

    let mut world = World::new();
    let placed = instantiate_class(
        &mut world,
        &def,
        ClassInstance::default(),
        SpawnObject::new("a").with_id("a"),
    )
    .unwrap();
    let root = placed.root.expect("placed");
    assert_eq!(lamp(&world, root).1.intensity, 6.0);
    let saved = collect_overrides(&world, root, &def);
    assert!(saved.component_overrides.is_empty(), "{saved:?}");

    // A hand edit is saved alone, and applied after the hook when built again.
    let (instance, mut edited) = lamp(&world, root);
    edited.label = "mine".into();
    world.insert(instance, edited);
    let saved = collect_overrides(&world, root, &def);
    assert_eq!(saved.component_overrides[&slot], json!({ "label": "mine" }));
    pulsar_class::world::store_class_instance(&mut world, root, &saved);
    expand_from_template(&mut world, root, &template(&def));
    let built = lamp(&world, root).1;
    assert_eq!((built.intensity, built.label.as_str()), (6.0, "mine"));
    assert!(slot_map(&world, root).contains_key(&slot));
    assert_eq!(
        collect_overrides(&world, root, &def).component_overrides[&slot],
        json!({ "label": "mine" })
    );
}
