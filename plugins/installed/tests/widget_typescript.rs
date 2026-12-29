//! A TypeScript class hears a widget's button and drives its parameters, in a
//! packaged game run headless (Pulsar-Native#1176): the `@ownComponent` field
//! is filled by the engine and `@onComponent` listens on it. A test binary of
//! its own: the installed content is the process's.

#![expect(clippy::disallowed_methods)]

use std::sync::{Arc, Mutex};

use installed_plugins as _;

use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use serde_json::json;

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{component, level, object, package_loose, write};

#[path = "common/widget_calls.rs"]
mod widget_calls;

fn class_source(clicked: &str) -> String {
    format!(
        r#"export default class Menu extends ScriptClass {{
    @ownComponent hud!: WidgetComponent;
    seen: number = 0;
    heading: string = "";

    begin_play(): void {{
        this.hud.set_text("Title", "begun");
    }}

    @onComponent("hud", "{clicked}")
    on_play(): void {{
        this.hud.set_number("Percent", 0.75);
        this.seen = this.hud.get_number("Percent");
        this.heading = this.hud.get_text("Title");
    }}
}}
"#
    )
}

#[test]
fn a_typescript_class_drives_the_widget_on_its_object() {
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Widget TypeScript\"\nengine_version = \"nightly\"\n",
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/a.level", "levels": [] }"#,
    );
    widget_calls::write_widget(root, &widget_calls::widget());
    let event = widget_calls::clicked(&widget_calls::offered(root));
    let class_dir = root.join("src/classes/Menu");
    write(
        &class_dir.join("class.json"),
        &json!({ "class_id": "9e000000-0000-4000-8000-000000000013" }).to_string(),
    );
    write(&class_dir.join("class.ts"), &class_source(&event));
    write(
        &class_dir.join("prefab.json"),
        &json!({ "prefab_version": 1, "name": "Menu", "components": [{
            "slot_id": "9e000000-0000-4000-8000-0000000000a3",
            "class_name": "WidgetComponent", "enabled": true,
            "data": { "widget_asset": widget_calls::WIDGET }
        }] })
        .to_string(),
    );
    let class = || {
        component(
            "ClassInstance",
            json!({ "class": "", "class_name": "Menu" }),
        )
    };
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
                    widget_calls::click(game, "first", &event);
                }
                if tick == 40 {
                    *sink.lock().unwrap() = vec![
                        widget_calls::state(game, "first"),
                        widget_calls::state(game, "second"),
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
        (0.75, "begun".to_owned(), 0.75, "begun".to_owned())
    );
    assert_eq!(seen[1], (0.0, "begun".to_owned(), 0.0, String::new()));
}
