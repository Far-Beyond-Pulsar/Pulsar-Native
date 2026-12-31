//! Overrides of a placed class that no longer fit it: found, kept by a save
//! and moved.

use pulsar_class::world::{collect_overrides, instantiate_class};
use pulsar_class::{
    conflicts, move_override, template, ClassDefinition, ClassInstance, ClassRegistry,
    ClassVariable, ClassVariables, Misfit, OverridePlace, VariableKind,
};
use pulsar_scene_model::SpawnObject;
use pulsar_scenedb::World;
use serde_json::{json, Value};

/// A class with two `TestLamp` components.
fn lamp_class(project: &std::path::Path) -> ClassDefinition {
    let dir = project.join("src/classes/Lamp");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("graph_save.json"), "{}").unwrap();
    let lamp = |label: &str| {
        json!({ "class_name": "TestLamp", "enabled": true,
                "data": { "intensity": 1.0, "label": label } })
    };
    let prefab =
        json!({ "prefab_version": 1, "name": "Lamp", "components": [lamp("a"), lamp("b")] });
    std::fs::write(dir.join("prefab.json"), prefab.to_string()).unwrap();
    let registry = ClassRegistry::scan(project);
    registry.by_name("Lamp").unwrap().load_definition().unwrap()
}

fn instance(variables: Value, components: Value) -> ClassInstance {
    ClassInstance::from_json(&json!({
        "variable_overrides": variables, "component_overrides": components }))
    .unwrap()
}

fn variables(list: &[(&str, VariableKind)]) -> ClassVariables {
    let list = list.iter().map(|(name, kind)| ClassVariable {
        name: name.to_string(),
        id: Some(format!("id-{name}")),
        kind: kind.clone(),
        default: Value::Null,
    });
    ClassVariables {
        list: list.collect(),
        compiled: true,
    }
}

fn whole(slot_id: &str) -> OverridePlace {
    OverridePlace::Slot {
        slot_id: slot_id.to_string(),
        path: None,
    }
}

fn property(slot_id: &str, path: &str) -> OverridePlace {
    OverridePlace::Slot {
        slot_id: slot_id.to_string(),
        path: Some(path.to_string()),
    }
}

#[test]
fn a_variable_that_is_gone_or_of_another_type_is_a_conflict() {
    let project = tempfile::tempdir().unwrap();
    let class = template(&lamp_class(project.path()));
    let mut instance = instance(
        json!({ "pace": 4.5, "count": "many", "id-count": 3, "power": 2 }),
        json!({}),
    );
    let mut known = variables(&[
        ("speed", VariableKind::Float),
        ("count", VariableKind::Int),
        ("power", VariableKind::Float),
        ("title", VariableKind::String),
    ]);

    let found = conflicts(&class, &instance, &known);
    let found: Vec<_> = found
        .iter()
        .map(|it| (it.place.clone(), it.misfit, it.targets.clone()))
        .collect();
    let variable = |name: &str| OverridePlace::Variable(name.into());
    assert_eq!(
        found,
        [
            (
                variable("count"),
                Misfit::VariableType,
                vec!["title".to_string()]
            ),
            (
                variable("pace"),
                Misfit::VariableGone,
                vec!["speed".to_string()]
            ),
        ]
    );

    // One with a value of its own is not written over.
    assert!(!move_override(
        &class,
        &mut instance,
        &variable("pace"),
        "power"
    ));
    assert!(move_override(
        &class,
        &mut instance,
        &variable("pace"),
        "speed"
    ));
    assert_eq!(instance.variable_overrides["speed"], json!(4.5));
    assert!(!instance.variable_overrides.contains_key("pace"));

    known.compiled = false;
    assert!(
        conflicts(&class, &instance, &known).is_empty(),
        "nobody knows"
    );
}

#[test]
fn the_overrides_of_a_component_that_is_gone_move_to_one_that_takes_them() {
    let project = tempfile::tempdir().unwrap();
    let def = lamp_class(project.path());
    let class = template(&def);
    let slots: Vec<String> = def
        .prefab
        .components
        .iter()
        .map(|c| c.slot_id.clone())
        .collect();
    let mut instance = instance(
        json!({}),
        json!({
            "lost": { "intensity": 9.0 },
            "of another class": { "radius": 3.0 },
            "removed": { "__removed": true },
            slots[0].as_str(): { "label": "mine" },
        }),
    );
    let found = conflicts(&class, &instance, &variables(&[]));
    let found: Vec<_> = found
        .iter()
        .map(|it| (it.place.clone(), it.misfit, it.targets.clone()))
        .collect();
    assert_eq!(
        found,
        [
            (whole("lost"), Misfit::ComponentGone, vec![slots[1].clone()]),
            (whole("of another class"), Misfit::ComponentGone, Vec::new()),
        ]
    );
    let mut to =
        |from: &str, target: &str| move_override(&class, &mut instance, &whole(from), target);
    assert!(!to("lost", &slots[0]), "it has its own");
    assert!(!to("of another class", &slots[1]), "it has no radius");
    assert!(to("lost", &slots[1]));
    assert_eq!(
        instance.component_overrides[&slots[1]],
        json!({ "intensity": 9.0 })
    );
}

#[test]
fn a_property_that_is_gone_or_refuses_its_value_is_a_conflict() {
    let project = tempfile::tempdir().unwrap();
    let def = lamp_class(project.path());
    let slots: Vec<String> = def
        .prefab
        .components
        .iter()
        .map(|c| c.slot_id.clone())
        .collect();
    let instance = instance(
        json!({}),
        json!({
            slots[0].as_str(): { "intensity": 5.0, "flicker": 0.5 },
            slots[1].as_str(): { "intensity": "bright", "label": "mine" },
        }),
    );
    let misfits = |instance: &ClassInstance| {
        let mut found: Vec<_> = conflicts(&template(&def), instance, &variables(&[]))
            .into_iter()
            .map(|it| (it.misfit, it.place, it.value))
            .collect();
        found.sort_by(|a, b| a.0.cmp(&b.0));
        found
    };
    let expected = [
        (
            Misfit::PropertyGone,
            property(&slots[0], "flicker"),
            json!(0.5),
        ),
        (
            Misfit::PropertyType,
            property(&slots[1], "intensity"),
            json!("bright"),
        ),
    ];
    assert_eq!(misfits(&instance), expected);

    // Built, and collected as a save does: neither is lost, twice.
    let mut world = World::new();
    let root = instantiate_class(&mut world, &def, instance, SpawnObject::new("a"))
        .unwrap()
        .root();
    let saved = collect_overrides(&world, root, &def);
    assert_eq!(misfits(&saved), expected);
    assert_eq!(
        saved.component_overrides[&slots[0]],
        json!({ "intensity": 5.0, "flicker": 0.5 })
    );
    pulsar_class::world::store_class_instance(&mut world, root, &saved);
    assert_eq!(
        collect_overrides(&world, root, &def).to_value(),
        saved.to_value()
    );
}

#[test]
fn applying_everything_to_the_class_leaves_what_does_not_fit() {
    let project = tempfile::tempdir().unwrap();
    let def = lamp_class(project.path());
    let slots: Vec<String> = def
        .prefab
        .components
        .iter()
        .map(|c| c.slot_id.clone())
        .collect();
    let mut instance = instance(
        json!({ "pace": 4.5 }),
        json!({
            slots[0].as_str(): { "intensity": 5.0, "flicker": 0.5 },
            slots[1].as_str(): { "flicker": 0.5 },
            "lost": { "intensity": 9.0 },
        }),
    );
    let all = pulsar_class::ApplySelection::All;
    let plan = pulsar_class::apply::plan(&def, &instance, &[], &all).unwrap();
    let data = |index: usize| &plan.change.to[index].data;
    assert_eq!(data(0)["intensity"], json!(5.0));
    assert!(data(0).get("flicker").is_none());
    assert_eq!(plan.change.to[1], plan.change.from[1]);

    plan.strip(&mut instance);
    assert_eq!(
        serde_json::to_value(&instance.component_overrides).unwrap(),
        json!({
            slots[0].as_str(): { "flicker": 0.5 },
            slots[1].as_str(): { "flicker": 0.5 },
            "lost": { "intensity": 9.0 },
        })
    );
    assert_eq!(instance.variable_overrides["pace"], json!(4.5));
}
