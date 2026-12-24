//! A vehicle is built on four other plugins: it places their components, and
//! does not run without any one of them.

use pulsar_plugins::{Problem, ProjectPlugins};

use installed_plugins as _;

const VEHICLES: &str = "pulsar.vehicles";

/// `pulsar.vehicles` in a project that disables `provider`: absent, for want
/// of `contract`, and the project is told so. (The resolver names the first
/// contract a plugin lacks.)
fn needs(provider: &str, contract: &str) {
    let project = ProjectPlugins::default().with(&[provider], false);
    let resolution = pulsar_plugins::resolve(pulsar_plugins::installed(), &project);
    assert!(!resolution.is_enabled(VEHICLES));
    let ours = |problem: &&Problem| problem.consumer() == Some(VEHICLES);
    let problems: Vec<String> = resolution
        .problems
        .iter()
        .filter(ours)
        .map(ToString::to_string)
        .collect();
    let named = format!(
        "plugin {VEHICLES} needs contract {contract}, provided by {provider}, which the project \
         disables; {VEHICLES} is disabled"
    );
    assert_eq!(problems, [named]);
}

#[test]
fn a_vehicle_needs_physics() {
    needs("pulsar.physics", "pulsar.physics.classes");
}

#[test]
fn a_vehicle_needs_meshes() {
    needs("pulsar.meshes", "pulsar.meshes.classes");
}

#[test]
fn a_vehicle_needs_audio() {
    needs("pulsar.audio", "pulsar.audio.classes");
}

#[test]
fn a_vehicle_needs_input() {
    needs("pulsar.input", "pulsar.input.classes");
}

#[test]
fn a_vehicle_is_placed_with_what_it_is_built_from() {
    let resolution =
        pulsar_plugins::resolve(pulsar_plugins::installed(), &ProjectPlugins::default());
    assert!(resolution.is_enabled(VEHICLES));

    use vehicles_plugin::vehicles_component::{MEMBERS, VEHICLE_CLASS_NAME};
    let class = pulsar_world_registry::world_component(VEHICLE_CLASS_NAME).unwrap();
    assert_eq!(class.requires, MEMBERS);
    let problems = pulsar_world_registry::class_problems();
    assert!(problems.is_empty(), "{problems:?}");
}
