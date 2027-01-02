//! A packaged game gets a plugin's files only while the project has that
//! plugin on. Its own test binary: the active plugin set is one per process.

use std::sync::Arc;

use engine_fs::virtual_fs::{self, EmbeddedFile, FileProvider, FolderSource, InGame};
use engine_fs::virtual_fs::{MemoryFolder, PluginFolder};

const DESCRIPTOR: &str = "id = \"test.assets\"\nname = \"Test assets\"\ndescription = \"A fixture that provides files\"\nenabled_by_default = true\nrequires = []\nroot = \"engine_fs\"\n";

pulsar_plugins::inventory::submit! {
    pulsar_plugins::InstalledPlugin {
        descriptor: DESCRIPTOR,
        root: env!("CARGO_PKG_NAME"),
        build: None,
        cargo: pulsar_plugins::InstalledCargo::EMPTY,
    }
}

const FILES: &[EmbeddedFile] = &[EmbeddedFile {
    path: "templates/one.txt",
    bytes: b"one",
}];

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

#[test]
fn a_disabled_plugins_files_are_left_out_of_the_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    virtual_fs::mount_project(dir.path());
    let shipped = || {
        virtual_fs::plugin_snapshot(dir.path())
            .iter()
            .any(|(path, _)| path == "plugins/Test assets/templates/one.txt")
    };
    assert!(shipped(), "on by default");

    // Nothing enabled: what a project with the plugin turned off resolves to.
    pulsar_plugins::activate(&pulsar_plugins::Resolution::default());
    assert!(!shipped(), "off");

    let mut on = pulsar_plugins::Resolution::default();
    on.enabled.insert("test.assets".to_string());
    pulsar_plugins::activate(&on);
    assert!(shipped(), "back on");
}
