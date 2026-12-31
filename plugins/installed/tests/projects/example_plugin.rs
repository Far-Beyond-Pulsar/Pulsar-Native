//! The example plugin (`plugins/examples/tint`) brings what its page says, and nothing while a
//! project has it off.

use std::collections::BTreeSet;

use tint_example_plugin as _;

const ID: &str = "example.tint";

/// The kinds of what is there of the plugin.
fn brings() -> BTreeSet<&'static str> {
    pulsar_plugins::contributions()
        .into_iter()
        .filter(|it| pulsar_plugins::plugin_of(it.origin).is_some_and(|p| p.id.as_str() == ID))
        .map(|it| it.category)
        .collect()
}

#[test]
fn the_example_plugin_brings_a_class_a_pass_and_an_editor_entry() {
    let all = brings();
    for kind in [
        "component.class",
        "scene.payload",
        "render.features",
        "editor.create_entry",
    ] {
        assert!(all.contains(kind), "no {kind} in {all:?}");
    }
    assert!(ui_level_editor::extend::create_entry("example_screen_tint").is_some());
}

/// What `README.md` of the example says to do with a copy for one project.
fn as_a_projects_own(manifest: &str) -> String {
    let mut table: toml::Table = toml::from_str(manifest).unwrap();
    table.remove("lints");
    table.remove("dev-dependencies");
    let features = table["features"].as_table_mut().unwrap();
    features.remove("editor");
    let library = features["dll"].as_array_mut().unwrap();
    library.retain(|feature| feature.as_str() != Some("editor"));
    library.push("gpu".into());
    let dependencies = table["dependencies"].as_table_mut().unwrap();
    dependencies.remove("ui_level_editor");
    toml::to_string(&table).unwrap()
}

/// A project that has the example as its own plugin takes it into its game. The compile is not
/// part of this: `PULSAR_EXAMPLE_PROJECT=<dir>` keeps the project there, for `cargo check`.
#[test]
fn a_project_can_take_a_copy_of_the_example_as_its_own_plugin() {
    let engine = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let example = engine.join("plugins/examples/tint");
    let temp = tempfile::tempdir().unwrap();
    let project = std::env::var_os("PULSAR_EXAMPLE_PROJECT")
        .map_or_else(|| temp.path().join("game"), std::path::PathBuf::from);
    let copy = project.join("extensions/tint");
    std::fs::create_dir_all(copy.join("src")).unwrap();
    std::fs::write(
        project.join("Pulsar.toml"),
        "[project]\nname = \"Tinted\"\n",
    )
    .unwrap();

    let read = |file: &str| std::fs::read_to_string(example.join(file)).unwrap();
    let write = |file: &str, text: &str| std::fs::write(copy.join(file), text).unwrap();
    write("pulsar-plugin.toml", &read("pulsar-plugin.toml"));
    write("Cargo.toml", &as_a_projects_own(&read("Cargo.toml")));
    for file in ["component.rs", "rendering.rs", "pass.rs", "tint.wgsl"] {
        write(&format!("src/{file}"), &read(&format!("src/{file}")));
    }
    let root = read("src/lib.rs");
    let without_editor = root
        .replace("#[cfg(feature = \"editor\")]\nmod editor;\n", "")
        .replace(
            "    #[cfg(feature = \"editor\")]\n    editor::build(p);\n",
            "",
        );
    assert!(!without_editor.contains("editor::"), "{without_editor}");
    write("src/lib.rs", &without_editor);

    let trust = pulsar_project::local_plugins::TrustStore::at(temp.path().join("trust.json"));
    trust.allow(&project).unwrap();
    let sdk = pulsar_project::EngineSdk::at(&engine).unwrap();
    let options = pulsar_project::SyncOptions::default();
    let report = pulsar_project::sync_trusting(&project, &sdk, options, &trust).unwrap();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    let game = std::fs::read_to_string(project.join(".pulsar/build/game/Cargo.toml")).unwrap();
    assert!(game.contains("tint_example_plugin"), "{game}");
}
