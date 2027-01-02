//! Classes a plugin provides are the project's, except those of its
//! `examples/` tree. A plugin's files reach a project through its mounted
//! folder (`<project>/plugins/<name>/`, `engine_fs`); a `plugins/` folder on
//! disk is hidden behind it, so the fixture provides them as a plugin does.

#![expect(clippy::disallowed_methods)]

use std::path::Path;
use std::sync::Arc;

use engine_fs::virtual_fs::{
    EmbeddedFile, FileProvider, FolderSource, InGame, MemoryFolder, PluginFolder,
};
use pulsar_class::{find_class_dirs, project_root_of_class_dir};

// A fixture plugin whose root is this test crate, so `origin!()` here is its
// origin.
const DESCRIPTOR: &str = "id = \"test.classes\"\nname = \"Class fixture\"\ndescription = \"A fixture that provides classes\"\nenabled_by_default = true\nrequires = []\nroot = \"pulsar_class\"\n";

pulsar_plugins::inventory::submit! {
    pulsar_plugins::InstalledPlugin {
        descriptor: DESCRIPTOR,
        root: env!("CARGO_PKG_NAME"),
        build: None,
        cargo: pulsar_plugins::InstalledCargo::EMPTY,
    }
}

const FILES: &[EmbeddedFile] = &[
    EmbeddedFile {
        path: "classes/PluginClass.class/graph_save.json",
        bytes: b"{}",
    },
    EmbeddedFile {
        path: "examples/basic/Example.class/graph_save.json",
        bytes: b"{}",
    },
];

fn open(folder: PluginFolder) -> Arc<dyn FolderSource> {
    Arc::new(MemoryFolder::with_files(folder, FILES))
}

pulsar_plugins::inventory::submit! {
    FileProvider {
        origin: pulsar_plugins::origin!(),
        open,
        in_game: InGame::Snapshot,
    }
}

// No plugin is activated here: a test language claims the class marker.
pulsar_language::submit_test_language!("test.blueprint", ["graph_save.json"]);

#[test]
fn scan_excludes_plugin_example_classes_but_keeps_plugin_content() {
    let root = tempfile::tempdir().unwrap();
    let project_class = root.path().join("src/classes/Player.class");
    std::fs::create_dir_all(&project_class).unwrap();
    std::fs::write(project_class.join("graph_save.json"), "{}").unwrap();

    let found = find_class_dirs(root.path());
    let in_plugin = |path: &str| root.path().join("plugins/Class fixture").join(path);
    let has = |path: &Path| found.iter().any(|dir| dir == path);
    assert!(
        !has(&in_plugin("examples/basic/Example.class")),
        "{found:?}"
    );
    assert!(has(&in_plugin("classes/PluginClass.class")), "{found:?}");
    assert!(has(&project_class), "{found:?}");
    // The project has no marker file: a plugin class is still this project's.
    assert_eq!(
        project_root_of_class_dir(&in_plugin("classes/PluginClass.class")).as_deref(),
        Some(root.path())
    );
}
