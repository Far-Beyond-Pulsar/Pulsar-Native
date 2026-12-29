//! A Blueprint that uses a widget's nodes, in a project with the UI plugin
//! disabled: the graph loads and saves with its nodes as they were, and the
//! compile says which plugin it needs (Pulsar-Native#1176). A removed
//! parameter is a compile error naming the widget. One test binary: the
//! plugin set is process-wide.

#![expect(clippy::disallowed_methods)]

use installed_plugins as _;

use installed_plugins::blueprint_editor_plugin::io::formats::{
    deserialize_blueprint, serialize_blueprint_with_header, strip_header_comments, BlueprintAsset,
};
use installed_plugins::ui_editor_plugin::model::ValueClass;
use pulsar_language::LanguageRegistry;
use serde_json::{json, Value};

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{write, write_class};

#[path = "common/widget_calls.rs"]
mod widget_calls;

/// The compile problems of the project's Blueprints.
fn problems(root: &std::path::Path) -> String {
    let runtime = pulsar_game::scripting::new_runtime();
    let component_events: Vec<_> = pulsar_world_registry::component_event_registrations()
        .map(|r| plugin_editor_api::ComponentEventMetadata {
            component_class: r.class_name.to_owned(),
            event: (r.declaration)(),
        })
        .collect();
    LanguageRegistry::current()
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
        .collect::<Vec<_>>()
        .join("\n")
}

fn nodes(asset: &BlueprintAsset) -> Value {
    serde_json::to_value(&asset.main_graph.nodes).unwrap()
}

#[test]
fn widget_nodes_survive_without_their_plugin_and_say_why_they_fail() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let toml = |ui: bool| {
        format!(
            "[project]\nname = \"Absent\"\nengine_version = \"nightly\"\n\
             [plugins]\n\"pulsar.ui\" = {ui}\n"
        )
    };
    write(&root.join("Pulsar.toml"), &toml(true));
    pulsar_plugins::activate_project(root, engine_state::project_plugins(root));
    let mut widget = widget_calls::widget();
    widget_calls::write_widget(root, &widget);
    let graph =
        widget_calls::graph(&widget_calls::offered(root)).blueprint(&widget_calls::VARIABLES, &[]);
    write_class(
        root,
        "Hud",
        "9e000000-0000-4000-8000-000000000012",
        &graph,
        json!([{
            "slot_id": "9e000000-0000-4000-8000-0000000000a2",
            "class_name": "WidgetComponent", "enabled": true,
            "data": { "widget_asset": widget_calls::WIDGET }
        }]),
    );
    assert_eq!(problems(root), "", "it compiles with the plugin");

    // The parameter is renamed: nothing to fix.
    widget.parameters[0].name = "Fill".into();
    widget_calls::write_widget(root, &widget);
    engine_fs::events::emit(
        root.join(widget_calls::WIDGET),
        engine_fs::events::FsChangeKind::Modified,
    );
    assert_eq!(problems(root), "", "a rename keeps the nodes");

    // Retyped, then removed: an error naming the widget.
    for change in ["retyped", "removed"] {
        if change == "retyped" {
            widget.parameters[0].class = ValueClass::Int;
        } else {
            let id = widget.parameters[0].id;
            widget.remove_parameter(id);
        }
        widget_calls::write_widget(root, &widget);
        engine_fs::events::emit(
            root.join(widget_calls::WIDGET),
            engine_fs::events::FsChangeKind::Modified,
        );
        let all = problems(root);
        assert!(all.contains("Set Percent"), "{change}: {all}");
        assert!(all.contains(widget_calls::WIDGET), "{change}: {all}");
    }

    // Disabled: the file is left alone, loads and saves with its nodes, and
    // the problem names the plugin.
    write(&root.join("Pulsar.toml"), &toml(false));
    pulsar_plugins::activate_project(root, engine_state::project_plugins(root));
    assert!(!pulsar_plugins::is_enabled("pulsar.ui"));
    let path = root.join("classes/Hud.class/graph_save.json");
    let saved = std::fs::read_to_string(&path).unwrap();
    let asset = deserialize_blueprint(&strip_header_comments(&saved)).expect("it loads");
    let again = serialize_blueprint_with_header(&asset).expect("it saves");
    let again = deserialize_blueprint(&strip_header_comments(&again)).expect("it loads again");
    assert_eq!(nodes(&again), nodes(&asset));
    let calls = nodes(&asset)
        .as_object()
        .unwrap()
        .values()
        .filter(|node| {
            node["node_type"]
                .as_str()
                .is_some_and(|t| t.starts_with("asset_call::"))
                && node["properties"]["name"].is_string()
        })
        .count();
    assert_eq!(calls, 4);

    let all = problems(root);
    pulsar_plugins::deactivate();
    assert!(
        all.contains("WidgetComponent") && all.contains("pulsar.ui") && all.contains("disabled"),
        "{all}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
}
