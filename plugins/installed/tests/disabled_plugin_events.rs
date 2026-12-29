//! A project that disables the gameplay plugin has none of its events or
//! nodes, and a Blueprint that uses one says which plugin it needs. A test
//! binary of its own: the plugin set is process-wide.

#![expect(clippy::disallowed_methods)]

use installed_plugins as _;

use pulsar_language::LanguageRegistry;
use serde_json::json;

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{write, write_class, Graph};

const EVENTS: [&str; 5] = [
    "HealthChanged",
    "Died",
    "ScoreChanged",
    "InteractionFocusChanged",
    "Interacted",
];

/// What scripts are offered of the gameplay plugin's.
fn offered() -> Vec<String> {
    pulsar_world_registry::component_event_registrations()
        .map(|r| (r.declaration)().name)
        .filter(|name| EVENTS.contains(&name.as_str()))
        .collect()
}

#[test]
fn without_the_gameplay_plugin_its_events_are_gone_and_named() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"No Gameplay\"\nengine_version = \"nightly\"\n\
         [plugins]\n\"pulsar.gameplay\" = false\n",
    );
    let mut graph = Graph::default();
    graph.global_event("died", "event::on::Died", &[]);
    graph.native(
        "points",
        "ScoreComponent::add_points",
        json!({ "points": 1 }),
        &[("self", "component"), ("points", "i64")],
    );
    graph.then("died", "Body", "points");
    write_class(
        root,
        "Rules",
        "9e000000-0000-4000-8000-000000000001",
        &graph.blueprint(&[], &[]),
        json!([]),
    );

    // Enabled: all five are on offer, and the palette's source is this list.
    pulsar_plugins::deactivate();
    assert_eq!(offered().len(), EVENTS.len(), "{:?}", offered());
    for builtin in pulsar_events::builtin::builtin_events() {
        assert!(!EVENTS.contains(&builtin.0.name.as_str()), "not the core's");
    }

    pulsar_plugins::activate_project(root, engine_state::project_plugins(root));
    assert!(!pulsar_plugins::is_enabled("pulsar.gameplay"));
    assert_eq!(offered(), Vec::<String>::new());
    let runtime = pulsar_game::scripting::new_runtime();
    assert!(runtime
        .natives()
        .get("ScoreComponent::add_points")
        .is_none());

    let component_events: Vec<_> = pulsar_world_registry::component_event_registrations()
        .map(|r| plugin_editor_api::ComponentEventMetadata {
            component_class: r.class_name.to_owned(),
            event: (r.declaration)(),
        })
        .collect();
    let messages: Vec<String> = LanguageRegistry::current()
        .compilers()
        .into_iter()
        .filter(|(language, _)| language.id == "blueprint")
        .flat_map(|(_, compiler)| {
            compiler.compile_project_with_component_events(
                root,
                runtime.natives(),
                &component_events,
            )
        })
        .map(|diagnostic| diagnostic.message)
        .collect();
    pulsar_plugins::deactivate();
    let all = messages.join("\n");
    assert!(
        all.contains("Died") && all.contains("pulsar.gameplay"),
        "{all}"
    );
    assert!(all.contains("disabled"), "{all}");
}
