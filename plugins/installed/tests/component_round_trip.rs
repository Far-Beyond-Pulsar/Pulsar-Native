//! Every registered component class through the level file: each property is
//! given a value that is not its default, the level is saved to a file, loaded
//! into a new scene, and compared.
//!
//! The values are made from the properties themselves, so a new class or
//! property is covered without a change here. A property whose value cannot be
//! made this way (a type with no JSON form, a list or option of a shape none of
//! the offered values has) is printed, not failed: `--nocapture` shows them.
//!
//! `cargo test -p installed_plugins --test component_round_trip -- --nocapture`

use std::any::Any;
use std::collections::BTreeMap;

use engine_backend::scene::{new_scene, ObjectType, SceneWorldExt as _};
use pulsar_reflection::{PropertyMetadata, TypeStructure, RUNTIME_TYPE_REGISTRY};
use serde_json::{json, Value};
use ui_level_editor::scene_edit::{components, level_io, objects, SceneObjectData};

// Every installed plugin is linked, as the editor links them.
use installed_plugins as _;

/// What a running game writes and a level does not keep: readouts, and what a
/// server tells the players' machines.
const WRITTEN_BY_THE_GAME: [(&str, &[&str]); 2] = [
    ("AnimationComponent", &["net_montages"]),
    (
        "VehicleComponent",
        &[
            "speed",
            "forward_speed",
            "rpm",
            "gear",
            "is_shifting",
            "grounded_wheels",
            "lateral_g",
            "longitudinal_g",
            "pedals",
            "handbrake_pull",
        ],
    ),
];

fn written_by_the_game(class_name: &str, property: &str) -> bool {
    WRITTEN_BY_THE_GAME
        .iter()
        .any(|(class, names)| *class == class_name && names.contains(&property))
}

fn object() -> SceneObjectData {
    SceneObjectData {
        id: String::new(),
        name: "Round trip".to_string(),
        object_type: ObjectType::Empty,
        transform: Default::default(),
        visible: true,
        locked: false,
        parent: None,
        children: Vec::new(),
        scene_path: String::new(),
        props: Default::default(),
        component_instances: None,
    }
}

/// The JSON pointers of every leaf of `value`.
fn leaves(value: &Value, at: String, found: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                let key = key.replace('~', "~0").replace('/', "~1");
                leaves(value, format!("{at}/{key}"), found);
            }
        }
        Value::Array(list) => {
            for (index, value) in list.iter().enumerate() {
                leaves(value, format!("{at}/{index}"), found);
            }
        }
        _ => found.push(at),
    }
}

/// Values to try in place of `leaf`, the first that the type accepts winning.
fn others(leaf: &Value) -> Vec<Value> {
    match leaf {
        Value::Bool(flag) => vec![json!(!flag)],
        Value::Number(number) => match (number.as_u64(), number.as_i64()) {
            (Some(n), _) => vec![json!(n.wrapping_add(1)), json!(n.saturating_sub(1))],
            (None, Some(n)) => vec![json!(n + 1)],
            (None, None) => vec![json!(number.as_f64().unwrap_or(0.0) + 0.25)],
        },
        Value::String(text) => vec![json!(format!("{text}_round_trip"))],
        _ => Vec::new(),
    }
}

/// The property's value as JSON, or `None` for a type without a JSON form.
fn read(class: &dyn pulsar_reflection::EngineClass, property: &PropertyMetadata) -> Option<Value> {
    let value: Box<dyn Any> = (property.getter)(class);
    RUNTIME_TYPE_REGISTRY
        .serialize_json_for_any(value.as_ref())
        .ok()
}

/// A value of the property's type that differs from `current`.
fn changed(property: &PropertyMetadata, current: &Value) -> Option<Value> {
    let decodes = |value: &Value| {
        RUNTIME_TYPE_REGISTRY
            .deserialize_json_for_type(property.type_info, value.clone())
            .is_ok()
    };
    if let TypeStructure::Enum { variants } = &property.type_info.structure {
        return (variants.iter().enumerate())
            .flat_map(|(index, name)| [json!(name), json!(index)])
            .find(|value| {
                RUNTIME_TYPE_REGISTRY
                    .deserialize_json_for_type(property.type_info, value.clone())
                    .ok()
                    .and_then(|typed| {
                        RUNTIME_TYPE_REGISTRY
                            .serialize_json_for_any(typed.as_ref())
                            .ok()
                    })
                    .is_some_and(|written| written != *current)
            });
    }
    // Change every leaf the type still accepts.
    let mut result = current.clone();
    let mut pointers = Vec::new();
    leaves(current, String::new(), &mut pointers);
    for pointer in pointers {
        let Some(leaf) = result.pointer(&pointer).cloned() else {
            continue;
        };
        for other in others(&leaf) {
            let mut candidate = result.clone();
            if let Some(slot) = candidate.pointer_mut(&pointer) {
                *slot = other;
            }
            if decodes(&candidate) {
                result = candidate;
                break;
            }
        }
    }
    if result != *current {
        return Some(result);
    }
    // An empty list, an unset value or a name out of a fixed set has no leaf
    // to change: offer values until the type takes one.
    filled(current)
        .into_iter()
        .find(|candidate| decodes(candidate))
}

/// Values to try where `current` is empty, unset or a name.
fn filled(current: &Value) -> Vec<Value> {
    let one = || {
        [
            json!({}),
            json!("Stone"),
            json!(1),
            json!(1.5),
            json!([1.0, 2.0]),
            json!([1.0, 2.0, 3.0]),
            json!([1.0, 2.0, 3.0, 1.0]),
        ]
    };
    match current {
        Value::Array(list) if list.is_empty() => one().map(|item| json!([item])).to_vec(),
        Value::Null => one().to_vec(),
        Value::String(text) => ["Stone", "Grass", "Sand"]
            .iter()
            .filter(|name| **name != text.as_str())
            .map(|name| json!(name))
            .collect(),
        _ => Vec::new(),
    }
}

/// Every property of the component instance at `index`, as JSON.
fn properties(
    world: &pulsar_scenedb::World,
    class_name: &str,
    id: &str,
    index: usize,
) -> Option<BTreeMap<&'static str, Value>> {
    let instance = components::instance_at(world, id, index)?;
    let class =
        pulsar_world_registry::get_world_component_as_engine_class(class_name, world, instance)?;
    Some(
        class
            .get_properties()
            .iter()
            .filter_map(|property| Some((property.name, read(class, property)?)))
            .collect(),
    )
}

/// Returns how many properties of `class_name` got another value.
fn round_trip(class_name: &str, directory: &std::path::Path, failures: &mut Vec<String>) -> usize {
    let Some(registration) = pulsar_world_registry::world_component(class_name) else {
        failures.push(format!("{class_name}: listed but not registered"));
        return 0;
    };
    let mut value = (registration.default_value)();
    let mut count = 0;
    {
        let any: &mut dyn Any = &mut *value;
        let Some(class) = (registration.value_as_engine_class_mut)(any) else {
            failures.push(format!("{class_name}: its default is not of its class"));
            return 0;
        };
        for property in class.get_properties() {
            if written_by_the_game(class_name, property.name) {
                continue;
            }
            let Some(current) = read(class, &property) else {
                println!(
                    "not changed: {class_name}.{} has no JSON form",
                    property.name
                );
                continue;
            };
            let Some(typed) = changed(&property, &current).and_then(|other| {
                RUNTIME_TYPE_REGISTRY
                    .deserialize_json_for_type(property.type_info, other)
                    .ok()
            }) else {
                println!("not changed: {class_name}.{} from {current}", property.name);
                continue;
            };
            (property.setter)(class, typed);
            (registration.property_written)(class, Some(property.name));
            if read(class, &property) != Some(current) {
                count += 1;
            }
        }
    }

    let mut scene = new_scene();
    let id = objects::add_object(&mut scene.world, object(), None);
    let Some(index) =
        components::add_component_value(&mut scene.world, &id, class_name, Some(value))
    else {
        failures.push(format!("{class_name}: could not be added to an object"));
        return 0;
    };
    let path = directory.join(format!("{class_name}.level"));
    if let Err(error) = level_io::save_to_file(&scene.world, &path) {
        failures.push(format!("{class_name}: save failed: {error}"));
        return count;
    }
    let mut loaded = new_scene();
    if let Err(error) = level_io::load_from_file(&mut loaded.world, &path) {
        failures.push(format!("{class_name}: load failed: {error}"));
        return count;
    }
    if loaded.world.entity_for(&id).is_none() {
        failures.push(format!("{class_name}: the object is gone after loading"));
        return count;
    }
    if let Some(data) = components::unresolved_payload(&loaded.world, &id, index) {
        failures.push(format!(
            "{class_name}: its saved data does not decode: {data}"
        ));
        return count;
    }

    let records = |world: &pulsar_scenedb::World| {
        let mut records = serde_json::to_value(components::get_components(world, &id)).unwrap();
        // Loading an object of a class makes this record anew, and nothing looks
        // it up by its id. Every other component keeps its id.
        if class_name == pulsar_class::CLASS_INSTANCE {
            for record in records.as_array_mut().unwrap() {
                record["data"]
                    .as_object_mut()
                    .unwrap()
                    .remove("__instance_id");
            }
        }
        records
    };
    let (before, after) = (records(&scene.world), records(&loaded.world));
    if before != after {
        failures.push(format!(
            "{class_name}: the records differ\n  saved:  {before}\n  loaded: {after}"
        ));
    }
    // Also the properties the class does not write to the record.
    let before = properties(&scene.world, class_name, &id, index);
    let after = properties(&loaded.world, class_name, &id, index);
    match (before, after) {
        (Some(before), Some(after)) => {
            for (name, value) in &before {
                if after.get(name) != Some(value) {
                    failures.push(format!(
                        "{class_name}.{name}: saved {value}, loaded {:?}",
                        after.get(name)
                    ));
                }
            }
        }
        _ => failures.push(format!("{class_name}: no live value to compare")),
    }
    count
}

#[test]
fn every_component_keeps_its_values_through_the_level_file() {
    let directory = tempfile::tempdir().unwrap();
    let mut classes: Vec<_> = pulsar_world_registry::registered_world_component_classes().collect();
    classes.sort_unstable();
    assert!(!classes.is_empty(), "no component classes are registered");

    let mut failures = Vec::new();
    let mut count = 0;
    for class_name in classes {
        count += round_trip(class_name, directory.path(), &mut failures);
    }
    assert!(count > 0, "no property could be given another value");
    assert!(
        failures.is_empty(),
        "{} values did not survive saving and loading:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
