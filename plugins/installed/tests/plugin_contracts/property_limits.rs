//! What each component declares of its numbers (`#[property(min = .., max =
//! .., step = ..)]`) and what it serializes, over every installed plugin.

use std::path::{Path, PathBuf};

use engine_backend::scene::RuntimeLevel;
use installed_plugins as _;
use pulsar_reflection::{EngineClass, PropertyLimits, REGISTRY};
use pulsar_world_registry::property_limits::{outside, outside_in_data};
use serde_json::Value;

fn classes() -> Vec<(&'static str, Box<dyn EngineClass>)> {
    let names = REGISTRY.get_class_names().into_iter();
    let mut all: Vec<_> = names
        .filter_map(|class| Some((class, REGISTRY.create_instance(class)?)))
        .collect();
    all.sort_by_key(|(class, _)| *class);
    all
}

/// Limits on a type that has none would be a promise nobody keeps.
#[test]
fn limits_are_only_declared_for_numbers() {
    let mut limited = 0;
    let mut wrong = Vec::new();
    for (class, value) in classes() {
        for property in value.get_properties() {
            if property.limits == PropertyLimits::NONE {
                continue;
            }
            limited += 1;
            if !PropertyLimits::apply_to(property.type_info.type_id) {
                wrong.push(format!("{class}.{}", property.name));
            }
        }
    }
    assert!(limited > 500, "only {limited} properties have limits");
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A component just added would otherwise be reported, and its value could not
/// be typed again.
#[test]
fn a_new_component_is_within_its_limits() {
    let mut wrong = Vec::new();
    for (class, value) in classes() {
        let found = outside(class, value.as_ref());
        wrong.extend(found.iter().map(|it| format!("{class}: {it}")));
        for property in value.get_properties() {
            let default = value.property_default(property.name);
            if default.is_some_and(|default| !property.limits.allows(&*default)) {
                wrong.push(format!("{class}.{}: its default", property.name));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// What is shown and not saved, because the game makes it as it runs.
const MADE_IN_PLAY: [&str; 11] = [
    "AnimationComponent.net_montages",
    "VehicleComponent.speed",
    "VehicleComponent.forward_speed",
    "VehicleComponent.rpm",
    "VehicleComponent.gear",
    "VehicleComponent.is_shifting",
    "VehicleComponent.grounded_wheels",
    "VehicleComponent.longitudinal_g",
    "VehicleComponent.lateral_g",
    "VehicleComponent.pedals",
    "VehicleComponent.handbrake_pull",
];
/// What is saved in another way: left out while empty, or its fields among the
/// component's own.
const SAVED_OTHERWISE: [&str; 3] = [
    "AtmosphereComponent.cloud_decks",
    "VoxelTerrainComponent.generator",
    "VoxelTerrainLayersComponent.stack",
];

/// A property the panels show is in what a level and a save hold, under its own
/// name: one that is not is lost when the level is closed.
#[test]
fn a_property_is_serialized_under_its_name() {
    fn has(data: &Value, name: &str) -> bool {
        data.as_object().is_some_and(|fields| {
            fields.contains_key(name) || fields.values().any(|value| has(value, name))
        })
    }
    let mut lost = Vec::new();
    for (class, value) in classes() {
        let Ok(data) = value.to_json() else {
            continue;
        };
        for property in value.get_properties() {
            if !has(&data, property.name) {
                lost.push(format!("{class}.{}", property.name));
            }
        }
    }
    lost.sort_unstable();
    let mut known: Vec<&str> = MADE_IN_PLAY.into_iter().chain(SAVED_OTHERWISE).collect();
    known.sort_unstable();
    assert_eq!(lost, known);
}

/// Every limit is noticed in a file as in the live value, groups of properties
/// included, and no other property is taken for it.
#[test]
fn a_value_outside_a_limit_is_found_in_a_file() {
    let mut checked = 0;
    let mut wrong = Vec::new();
    for (class, value) in classes() {
        for property in value.get_properties() {
            let limits = property.limits;
            let below = match (limits.min, limits.max) {
                (_, Some(max)) => PropertyLimits {
                    min: Some(max + max.abs() + 1.0),
                    ..PropertyLimits::NONE
                },
                _ => continue,
            };
            let mut changed = value.clone_boxed();
            let mut too_much = (property.getter)(changed.as_ref());
            // The limit may be all that the type holds.
            if !below.clamp(&mut *too_much) || limits.allows(&*too_much) {
                continue;
            }
            (property.setter)(changed.as_mut(), too_much);
            let Ok(data) = changed.to_json() else {
                continue;
            };
            checked += 1;
            let live = outside(class, changed.as_ref());
            let in_file = outside_in_data(class, &data);
            if live.len() != 1 || in_file != live {
                wrong.push(format!("{class}.{}: {live:?}, {in_file:?}", property.name));
            }
        }
    }
    assert!(checked > 500, "only {checked} limits were tried");
    assert!(wrong.is_empty(), "{wrong:#?}");
}

fn levels_in(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            levels_in(&path, found);
        } else if path.extension().is_some_and(|it| it == "level") {
            found.push(path);
        }
    }
}

/// The levels that come with the engine are what the limits allow.
#[test]
fn the_levels_of_the_engine_are_within_the_limits() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut levels = Vec::new();
    levels_in(&root.join("assets"), &mut levels);
    assert!(levels.len() > 10, "only {} levels", levels.len());
    let mut wrong = Vec::new();
    for path in levels {
        let level = RuntimeLevel::prepare_for_project(&path).unwrap();
        for (object, records) in level.component_records(&|_| true) {
            for record in records {
                let found = outside_in_data(&record.class_name, &record.data).into_iter();
                let name = path.strip_prefix(&root).unwrap().display();
                wrong.extend(
                    found.map(|it| format!("{name}: {object}, {}: {it}", record.class_name)),
                );
            }
        }
    }
    wrong.sort();
    assert!(wrong.is_empty(), "{wrong:#?}");
}
