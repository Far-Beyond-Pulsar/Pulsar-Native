//! The classes that ship with plugins and examples are saved in the current
//! form. A plugin's files cannot be written from a project or a packaged game,
//! so an old one is migrated again at every load, and says so each time.

#![expect(clippy::disallowed_methods)]

use std::path::{Path, PathBuf};

// Every installed plugin is linked, so that each component's migrations run.
use installed_plugins as _;

fn prefab_folders(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name != "target") {
                prefab_folders(&path, out);
            }
        } else if entry.file_name() == pulsar_class::PREFAB_FILE {
            out.push(dir.to_path_buf());
        }
    }
}

#[test]
fn every_shipped_prefab_is_in_the_current_form() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut folders = Vec::new();
    prefab_folders(&root.join("plugins/vendor"), &mut folders);
    prefab_folders(&root.join("assets"), &mut folders);
    assert!(folders.len() > 5, "only {} prefabs found", folders.len());
    let old: Vec<String> = folders
        .iter()
        .filter_map(|folder| {
            let shown = folder.strip_prefix(&root).unwrap_or(folder).display();
            match pulsar_class::PrefabAsset::read_migrated(folder) {
                Ok(load) if !load.needs_repair() => None,
                Ok(load) => Some(format!("{shown}: {:?} {:?}", load.migrated, load.aliases)),
                Err(error) => Some(format!("{shown}: {error}")),
            }
        })
        .collect();
    assert!(old.is_empty(), "{}", old.join("\n"));
}
