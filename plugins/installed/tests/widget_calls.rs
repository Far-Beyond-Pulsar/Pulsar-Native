//! A Blueprint sets and reads a widget's parameters through the typed nodes
//! the widget offers, and hears its button, in a packaged game run headless
//! (Pulsar-Native#1176). Two objects with the same class stay independent.

use std::sync::{Arc, Mutex};

use installed_plugins as _;

use engine_backend::scene::{attachments, SceneWorldExt};
use installed_plugins::ui_editor_plugin::model::ValueClass;
use installed_plugins::ui_editor_plugin::widget_component::WidgetComponent;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_script_vm::Value as Script;
use serde_json::json;

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{component, level, object, package_loose, write, write_class};

#[path = "common/widget_calls.rs"]
mod widget_calls;

/// `(Percent, Title)` of the widget on `object`, and the script's `(seen,
/// heading)`.
fn state(game: &TickLoop, object: &str) -> (f64, String, f64, String) {
    let store = game.scene_store.read();
    let owner = store.world.entity_for(object).expect("the object");
    let widget = attachments::instances(&store.world, owner)
        .into_iter()
        .find_map(|instance| store.world.get::<WidgetComponent>(instance))
        .expect("a widget component");
    let percent = widget
        .parameter_value("Percent", ValueClass::Float)
        .as_f64()
        .expect("a number");
    let title = widget.parameter_value("Title", ValueClass::Text);
    let driver = game.scripts.as_ref().expect("scripting").lock().unwrap();
    let id = driver.instance_of(owner).expect("its script runs");
    let seen = match driver.runtime().variable(id, "seen") {
        Some(Script::Float(value)) => *value,
        other => panic!("seen: {other:?}"),
    };
    let heading = match driver.runtime().variable(id, "heading") {
        Some(Script::Str(value)) => value.to_string(),
        other => panic!("heading: {other:?}"),
    };
    (
        percent,
        title.as_str().unwrap_or_default().to_owned(),
        seen,
        heading,
    )
}

/// Press the button of the widget on `object`, as the pointer would.
fn click(game: &mut TickLoop, object: &str, event: &str) {
    let mut store = game.scene_store.write();
    let owner = store.world.entity_for(object).expect("the object");
    let instance = attachments::instances(&store.world, owner)
        .into_iter()
        .find(|instance| store.world.get::<WidgetComponent>(*instance).is_some())
        .expect("a widget component");
    pulsar_world_registry::queue_component_event(&mut store.world, instance, event, Vec::new());
}

#[test]
fn a_blueprint_drives_a_widget_through_its_typed_nodes() {
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Widget Calls\"\nengine_version = \"nightly\"\n",
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/a.level", "levels": [] }"#,
    );
    widget_calls::write_widget(root, &widget_calls::widget());
    let offered = widget_calls::offered(root);
    let graph = widget_calls::graph(&offered);
    let event = widget_calls::clicked(&offered);
    write_class(
        root,
        "Hud",
        "9e000000-0000-4000-8000-000000000011",
        &graph.blueprint(&widget_calls::VARIABLES, &[]),
        json!([{
            "slot_id": "9e000000-0000-4000-8000-0000000000a1",
            "class_name": "WidgetComponent", "enabled": true,
            "data": { "widget_asset": widget_calls::WIDGET }
        }]),
    );
    let class = || component("ClassInstance", json!({ "class": "", "class_name": "Hud" }));
    write(
        &root.join("scene/a.level"),
        &level(
            vec![object("first", 0.0), object("second", 1.0)],
            json!({ "first": [class()], "second": [class()] }),
            json!({}),
        ),
    );

    let out = tempfile::tempdir().unwrap();
    package_loose(root, out.path());
    let content = ContentRoot::open(out.path().join("Content")).unwrap();
    content.install();
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.enable_project_scripting().expect("scripting starts");

    let seen: Arc<Mutex<Vec<(f64, String, f64, String)>>> = Arc::default();
    let sink = Arc::clone(&seen);
    let mut tick = 0;
    let report = standalone::run_headless_with(
        &mut game,
        &content,
        40,
        HeadlessHooks {
            after_load: None,
            after_tick: Some(Box::new(move |game: &mut TickLoop, _| {
                tick += 1;
                if tick == 10 {
                    click(game, "first", &event);
                }
                if tick == 40 {
                    *sink.lock().unwrap() = vec![state(game, "first"), state(game, "second")];
                }
            })),
        },
    )
    .expect("the headless run completes");
    assert!(report.problems.is_empty(), "{:?}", report.problems);

    let seen = seen.lock().unwrap();
    assert_eq!(
        seen[0],
        (0.75, "begun".to_owned(), 0.75, "begun".to_owned()),
        "clicked: set and read back"
    );
    assert_eq!(
        seen[1],
        (0.0, "begun".to_owned(), 0.0, String::new()),
        "the other object heard nothing and keeps its own values"
    );
}
