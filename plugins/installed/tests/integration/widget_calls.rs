//! A Blueprint sets and reads a widget's parameters through the typed nodes
//! the widget offers, and hears its button, in a packaged game run headless
//! (Pulsar-Native#1176). Two objects with the same class stay independent.

use std::sync::{Arc, Mutex};

use installed_plugins as _;

use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use serde_json::json;

use crate::blueprint_game::{component, level, object, package_loose, write, write_class};

#[test]
fn a_blueprint_drives_a_widget_through_its_typed_nodes() {
    let _session = crate::session::session();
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
    crate::widget_nodes::write_widget(root, &crate::widget_nodes::widget());
    let offered = crate::widget_nodes::offered(root);
    let graph = crate::widget_nodes::graph(&offered);
    let event = crate::widget_nodes::clicked(&offered);
    write_class(
        root,
        "Hud",
        "9e000000-0000-4000-8000-000000000011",
        &graph.blueprint(&crate::widget_nodes::VARIABLES, &[]),
        json!([{
            "slot_id": "9e000000-0000-4000-8000-0000000000a1",
            "class_name": "WidgetComponent", "enabled": true,
            "data": { "widget_asset": crate::widget_nodes::WIDGET }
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
                    crate::widget_nodes::click(game, "first", &event);
                }
                if tick == 40 {
                    *sink.lock().unwrap() = vec![
                        crate::widget_nodes::state(game, "first"),
                        crate::widget_nodes::state(game, "second"),
                    ];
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
