//! The Rust reference of the First Person Blueprint sample
//! (`assets/examples/first_person_blueprint/rust_reference`) plays the same
//! level to the end. A program of its own: its classes are linked into it, and
//! have the names other tests give their Blueprints.

#![expect(clippy::disallowed_methods)]

mod common;

// A generated game names this crate `pulsar`.
extern crate pulsar_game as pulsar;

#[path = "../../../assets/examples/first_person_blueprint/rust_reference/classes.rs"]
mod classes;

use std::path::Path;

use serde_json::Value;

/// Put the Rust classes in the place of the Blueprint ones in `project`.
fn use_rust_classes(project: &Path) {
    std::fs::remove_dir_all(project.join("classes")).unwrap();
    pulsar_game::class::export(project).unwrap();
    let level = project.join("scene/default.level");
    let mut scene: Value = serde_json::from_slice(&std::fs::read(&level).unwrap()).unwrap();
    let linked = pulsar_game::class::classes();
    let components = scene["components"].as_object_mut().unwrap();
    for list in components.values_mut() {
        for component in list.as_array_mut().unwrap() {
            if component["class_name"] == "ClassInstance" {
                let name = component["data"]["class_name"].as_str().unwrap().to_owned();
                let class = linked.iter().find(|class| class.name == name).unwrap();
                component["data"]["class"] = class.class_id().to_string().into();
            }
        }
    }
    std::fs::write(level, scene.to_string()).unwrap();
}

#[test]
fn the_rust_reference_plays_the_first_person_level_to_the_end() {
    common::sample_play::play_first_person("first_person_blueprint", use_rust_classes);
}
