//! Loading the project's own plugins into the editor: nothing before the user
//! allowed them, and only those that can be a library of this editor.

use std::path::{Path, PathBuf};

use crate::common::write;
use pulsar_plugins::{PluginDescriptor, ProjectPlugins};
use pulsar_project::local_plugins::editor::{self, BuildTarget, LoadState, SourceCheckout};
use pulsar_project::local_plugins::TrustStore;

fn plugin(project: &Path, folder: &str, id: &str, library: bool) {
    let package = format!("{folder}_plugin");
    let dir = project.join("extensions").join(folder);
    write(
        &dir.join("pulsar-plugin.toml"),
        &format!("id = \"{id}\"\nname = \"{folder}\"\nroot = \"{package}\"\n"),
    );
    let setup = if library {
        "\n[lib]\ncrate-type = [\"cdylib\", \"rlib\"]\n\n[features]\ndll = []\n"
    } else {
        ""
    };
    write(
        &dir.join("Cargo.toml"),
        &format!(
            "[package]\nname = \"{package}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{setup}"
        ),
    );
    write(&dir.join("src/lib.rs"), "");
}

fn fixture() -> (tempfile::TempDir, PathBuf, TrustStore) {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("game");
    std::fs::create_dir_all(&project).unwrap();
    let trust = TrustStore::at(dir.path().join("appdata/trust.json"));
    (dir, project, trust)
}

fn engine_plugin() -> PluginDescriptor {
    PluginDescriptor::parse(
        "id = \"pulsar.builtin\"\nname = \"Builtin\"\nroot = \"builtin_plugin\"\n",
    )
    .unwrap()
}

#[test]
fn nothing_is_built_for_the_editor_until_the_project_is_allowed() {
    let (_dir, project, trust) = fixture();
    plugin(&project, "spinner", "game.spinner", true);
    let plan = |trust: &TrustStore| editor::plan(&project, trust, &[], &ProjectPlugins::default());

    assert_eq!(plan(&trust), None);
    trust.allow(&project).unwrap();
    let allowed = plan(&trust).expect("allowed");
    assert_eq!(allowed.build.len(), 1);
    assert_eq!(allowed.build[0].id, "game.spinner");
    assert_eq!(allowed.build[0].root, "spinner_plugin");
    assert!(allowed.refused.is_empty());
    trust.revoke(&project).unwrap();
    assert_eq!(plan(&trust), None);
}

#[test]
fn allowing_one_project_allows_no_other() {
    let (dir, project, trust) = fixture();
    let other = dir.path().join("other");
    plugin(&project, "spinner", "game.spinner", true);
    plugin(&other, "spinner", "game.spinner", true);
    trust.allow(&project).unwrap();
    assert_eq!(
        editor::plan(&other, &trust, &[], &ProjectPlugins::default()),
        None
    );
}

#[test]
fn a_disabled_taken_or_unready_plugin_is_not_built() {
    let (_dir, project, trust) = fixture();
    plugin(&project, "off", "game.off", true);
    plugin(&project, "taken", "pulsar.builtin", true);
    plugin(&project, "game_only", "game.only", false);
    trust.allow(&project).unwrap();

    let listed = ProjectPlugins::default().with(&["game.off"], false);
    let plan = editor::plan(&project, &trust, &[engine_plugin()], &listed).unwrap();
    assert!(plan.build.is_empty(), "{:?}", plan.build);
    let refused: Vec<(&str, &str)> = plan
        .refused
        .iter()
        .map(|refused| (refused.id.as_str(), refused.why.as_str()))
        .collect();
    assert_eq!(refused.len(), 2, "{refused:?}");
    assert!(refused[0].0 == "game.only" && refused[0].1.contains("cdylib"));
    assert!(refused[1].0 == "pulsar.builtin" && refused[1].1.contains("already part"));
}

#[test]
fn a_plugin_is_claimed_once_until_it_fails() {
    let (_dir, project, _trust) = fixture();
    assert!(editor::claim(
        &project,
        "game.spinner",
        "extensions/spinner"
    ));
    assert!(!editor::claim(
        &project,
        "game.spinner",
        "extensions/spinner"
    ));
    editor::set_status(
        &project,
        "game.spinner",
        "extensions/spinner",
        LoadState::Failed("no".into()),
    );
    assert!(editor::claim(
        &project,
        "game.spinner",
        "extensions/spinner"
    ));
    editor::set_status(
        &project,
        "game.spinner",
        "extensions/spinner",
        LoadState::Loaded,
    );
    assert!(!editor::claim(
        &project,
        "game.spinner",
        "extensions/spinner"
    ));
}

#[test]
fn the_build_matches_the_editors_target_directory_and_profile() {
    let target = BuildTarget::of_executable(Path::new("/t/release/pulsar_engine")).unwrap();
    assert_eq!(target.dir, Path::new("/t"));
    assert!(target.release);
    assert!(
        !BuildTarget::of_executable(Path::new("/t/debug/pulsar_engine"))
            .unwrap()
            .release
    );
    assert!(BuildTarget::of_executable(Path::new("/opt/pulsar/pulsar_engine")).is_err());
}

#[test]
fn only_an_engine_checkout_builds_plugin_libraries() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(SourceCheckout::at(dir.path()), None);
    write(&dir.path().join("Cargo.toml"), "[workspace]\n");
    write(&dir.path().join("tools/plugin_builder/Cargo.toml"), "");
    assert!(SourceCheckout::at(dir.path()).is_some());
}
