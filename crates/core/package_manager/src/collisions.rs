//! One name and one id each, across the project and its packages.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_fs::virtual_fs;
use engine_fs::UNINDEXED_DIRS;

use crate::content::CLASS_FILE;
use crate::local;
use crate::project::{local_entries, read_optional, Files};
use crate::snapshot::{asset_table, class_id, class_name, join, Snapshot};
use crate::{refused, Result};

/// A class's name and id, and an asset's id, are one thing's in a project. A
/// copy in a package is refused here, before the registry could meet both.
///
/// `going` is the folder of a `path` package this change takes out of the
/// project: what it holds is not counted.
pub(crate) fn check_collisions(
    project: &Path,
    snapshots: &BTreeMap<String, Arc<Snapshot>>,
    going: Option<&str>,
) -> Result<()> {
    let going = going.map(|path| join(project, path));
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    let mut ids: BTreeMap<String, String> = BTreeMap::new();
    let mut assets: BTreeMap<String, String> = BTreeMap::new();
    if snapshots.values().any(|s| !s.classes.is_empty()) {
        for (name, id, file) in classes_outside(project, going.as_deref()) {
            names.insert(name, file.clone());
            ids.insert(id, file);
        }
    }
    if snapshots.values().any(|s| !s.asset_ids.is_empty()) {
        let table = project.join(".pulsar").join("asset_ids.json");
        if let Some(text) = read_optional(&table)? {
            for (id, path) in asset_table(text.as_bytes(), ".pulsar/asset_ids.json")? {
                assets.insert(id, path);
            }
        }
        for (package, content) in local_contents(project)? {
            if going.as_ref().is_some_and(|g| content.starts_with(g)) {
                continue;
            }
            if let Some(text) = read_optional(&content.join("asset_ids.json"))? {
                for (id, path) in asset_table(text.as_bytes(), "asset_ids.json")? {
                    assets.insert(id, format!("{package}: {path}"));
                }
            }
        }
    }
    for (package, snapshot) in snapshots {
        for class in &snapshot.classes {
            let file = format!("{package}: {}", class.file);
            let taken = names
                .insert(class.name.clone(), file.clone())
                .or_else(|| ids.insert(class.id.clone(), file.clone()));
            if let Some(other) = taken {
                return refused(format!(
                    "the class of `{file}` has the name or id of the class of `{other}`"
                ));
            }
        }
        for (id, path) in &snapshot.asset_ids {
            let file = format!("{package}: {path}");
            if let Some(other) = assets.insert(id.clone(), file.clone()) {
                return refused(format!(
                    "`{file}` and `{other}` have the same asset id {id}"
                ));
            }
        }
    }
    Ok(())
}

/// The content folder of each `path` package.
fn local_contents(project: &Path) -> Result<Vec<(String, PathBuf)>> {
    let descriptor = Files::read(project)?.descriptor;
    Ok(local_entries(&descriptor)?
        .into_iter()
        .filter_map(|(id, path)| {
            let (_, content) = local::read(project, &id, &path).ok()?;
            Some((id, content))
        })
        .collect())
}

/// `(name, id, file)` of the project's own classes.
pub(crate) fn project_classes(project: &Path) -> Vec<(String, String, String)> {
    classes_outside(project, None)
}

/// [`project_classes`] without those below `skipped`.
fn classes_outside(project: &Path, skipped: Option<&Path>) -> Vec<(String, String, String)> {
    let mut found = Vec::new();
    let mut folders = vec![(project.to_path_buf(), 0usize)];
    while let Some((folder, depth)) = folders.pop() {
        // The disk as it is: the content of `path` packages is the project's.
        for entry in virtual_fs::base_provider()
            .list_dir(&folder)
            .unwrap_or_default()
        {
            let path = folder.join(&entry.name);
            if entry.is_dir {
                let skip = UNINDEXED_DIRS.contains(&entry.name.as_str())
                    || entry.name == ".pulsar"
                    || (depth == 0 && entry.name == "plugins")
                    || skipped == Some(path.as_path())
                    || virtual_fs::is_symlink(&path).unwrap_or(true);
                if !skip && depth < 32 {
                    folders.push((path, depth + 1));
                }
            } else if entry.name == CLASS_FILE {
                let id = virtual_fs::read_file(&path)
                    .ok()
                    .and_then(|data| class_id(&data));
                if let (Some(id), Some(name)) = (id, folder.file_name()) {
                    found.push((
                        class_name(&name.to_string_lossy()),
                        id,
                        path.display().to_string(),
                    ));
                }
            }
        }
    }
    found
}
