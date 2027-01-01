//! One project's configuration, as the editor reads it and as the packaged
//! game does: the same saved settings, window, game instance and startup level.

#![expect(clippy::disallowed_methods)]

use std::path::Path;

use engine_state::settings::{global_config, NamespaceSchema, ProjectSettings, SchemaEntry};
use pulsar_content::ContentRoot;
use pulsar_game::standalone;
use pulsar_package::{package, PackageOptions};

const OWNER: &str = "both_hosts_test";

fn write(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// What a host goes by, once it has loaded the project's configuration.
fn read(content: &ContentRoot) -> (Vec<String>, Option<String>) {
    let settings = content.settings();
    let mut values: Vec<String> = [
        (OWNER, "greeting"),
        (OWNER, "count"),
        ("rendering", "quality_preset"),
    ]
    .iter()
    .map(|(owner, key)| format!("{:?}", global_config().get("project", owner, key).unwrap()))
    .collect();
    values.push(format!(
        "{} {}x{} {}",
        settings.window_title("game"),
        settings.window.width,
        settings.window.height,
        settings.window.fullscreen
    ));
    values.push(format!("{:?}", settings.game_instance_class()));
    let level = standalone::startup_level(content).and_then(|path| content.relative(&path));
    (values, level)
}

#[test]
fn the_editor_and_the_packaged_game_start_from_the_same_configuration() {
    pulsar_settings::register_all_settings(global_config());
    let test = global_config()
        .register(
            "project",
            OWNER,
            NamespaceSchema::new("Test", "Settings of this test")
                .setting("greeting", SchemaEntry::new("Text", "default"))
                .setting("count", SchemaEntry::new("Count", 1_i64)),
        )
        .unwrap();
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(
        root,
        "Pulsar/project.json",
        r#"{ "name": "Both", "startup_level": "scenes/chosen.level",
             "window": { "title": "Both hosts", "width": 640, "height": 360 } }"#,
    );
    for level in ["default", "chosen"] {
        write(
            root,
            &format!("scenes/{level}.level"),
            r#"{ "version": "1.0", "objects": [] }"#,
        );
    }
    write(
        root,
        &format!(".pulsar/project/{OWNER}.toml"),
        "greeting = \"saved\"\ncount = 7\n",
    );

    // The editor, opening the project.
    ProjectSettings::new(root).unwrap().load_all();
    let editor = read(&ContentRoot::project(root));

    // The packaged game starts on the defaults, as its own process would.
    test.set("greeting", "default").unwrap();
    test.set("count", 1_i64).unwrap();
    let out = tempfile::tempdir().unwrap();
    let packaged = out.path().join("game");
    let mut options = PackageOptions::new(root, &packaged);
    options.loose = true;
    options.skip_build = true;
    package(&options).expect("it packages");
    let content = ContentRoot::open(packaged.join("Content")).expect("its content");
    content.install();
    standalone::prepare_engine(&content).expect("it starts");

    assert!(editor.0[0].contains("saved"), "{editor:?}");
    assert_eq!(editor.1.as_deref(), Some("scenes/chosen.level"));
    assert_eq!(read(&content), editor);
}
