//! Which level the editor opens when a project opens.
//!
//! A level opened by name (a file or tool opening it) is its own panel and does
//! not come through here, and neither does the level the editor was launched for
//! (`--level`). Otherwise, the first of these that exists:
//! 1. the level the saved layout shows,
//! 2. the project's `default_map` setting,
//! 3. `scene/default.level`, made from the starter content when missing.

use std::path::{Path, PathBuf};

/// `default_map` is relative to the project root `root`.
pub(super) fn choose(
    root: &Path,
    saved: Option<PathBuf>,
    default_map: Option<&str>,
    exists: impl Fn(&Path) -> bool,
) -> PathBuf {
    saved
        .filter(|path| exists(path))
        .or_else(|| {
            default_map
                .filter(|map| !map.is_empty())
                .map(|map| root.join(map))
                .filter(|path| exists(path))
        })
        .unwrap_or_else(|| root.join("scene").join("default.level"))
}

/// Make `level`, the level about to open, if it does not exist: from the
/// starter content, the assets it references first so that it loads complete,
/// or with `save_empty` when there is no starter level. Blocks.
pub(super) fn seed(
    level: &Path,
    starter: &engine_state::NewProjectContent,
    save_empty: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    if let Some(folder) = level.parent() {
        engine_fs::virtual_fs::create_dir_all(folder)
            .map_err(|e| format!("Could not create default level directory: {e}"))?;
    }
    if engine_fs::virtual_fs::exists(level).unwrap_or(false) {
        return Ok(());
    }
    if let Some(root) = level.parent().and_then(|folder| folder.parent()) {
        starter.install_assets(root);
    }
    match starter.level.as_deref() {
        Some(bytes) => engine_fs::virtual_fs::save_file(level, bytes)
            .map_err(|e| format!("Failed to write embedded default level: {e}"))?,
        None => save_empty(level)?,
    }
    tracing::info!("Default level seeded at {level:?}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_saved_layout_then_the_setting_then_the_default_level() {
        let root = Path::new("project");
        let saved = root.join("maps/saved.level");
        let set = root.join("maps/set.level");
        let fallback = root.join("scene").join("default.level");
        let all = |_: &Path| true;
        let only_set = |path: &Path| path == set;

        let pick = |saved: Option<&PathBuf>, map, exists: &dyn Fn(&Path) -> bool| {
            choose(root, saved.cloned(), map, exists)
        };
        assert_eq!(pick(Some(&saved), Some("maps/set.level"), &all), saved);
        assert_eq!(pick(None, Some("maps/set.level"), &all), set);
        assert_eq!(pick(Some(&saved), Some("maps/set.level"), &only_set), set);
        assert_eq!(pick(None, Some("maps/gone.level"), &only_set), fallback);
        assert_eq!(pick(None, Some(""), &all), fallback);
        assert_eq!(pick(None, None, &all), fallback);
    }

    /// The content the editor binary embeds, read from the repository.
    fn embedded_starter() -> engine_state::NewProjectContent {
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../assets");
        let read = |path: &Path| std::sync::Arc::<[u8]>::from(std::fs::read(path).unwrap());
        let meshes = std::fs::read_dir(assets.join("meshes/cathedral")).unwrap();
        engine_state::NewProjectContent {
            level: Some(read(&assets.join("default.level"))),
            assets: meshes
                .map(|entry| {
                    let path = entry.unwrap().path();
                    let name = path.file_name().unwrap().to_string_lossy();
                    (format!("meshes/cathedral/{name}"), read(&path))
                })
                .collect(),
        }
    }

    /// Every value of a `mesh_asset` field in `value`.
    fn named_meshes(value: &serde_json::Value, into: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(fields) => {
                for (key, value) in fields {
                    match value.as_str() {
                        Some(name) if key == "mesh_asset" && !name.is_empty() => {
                            into.push(name.to_owned())
                        }
                        _ => named_meshes(value, into),
                    }
                }
            }
            serde_json::Value::Array(items) => {
                items.iter().for_each(|item| named_meshes(item, into))
            }
            _ => {}
        }
    }

    #[test]
    fn a_new_project_gets_a_level_it_can_load_and_reopening_keeps_it() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let starter = embedded_starter();
        let open = |saved: Option<PathBuf>| {
            let level = choose(root, saved, None, |path| {
                engine_fs::virtual_fs::is_file(path)
            });
            seed(&level, &starter, |_| Err("there is a starter level".into())).unwrap();
            level
        };

        let level = open(None);
        assert_eq!(level, root.join("scene").join("default.level"));
        let mut world = pulsar_scenedb::World::new();
        crate::scene_edit::level_io::load_from_file(&mut world, &level).unwrap();
        // Everything it names is in the project, not in the editor's checkout.
        let file = serde_json::from_slice(&std::fs::read(&level).unwrap()).unwrap();
        let mut meshes = Vec::new();
        named_meshes(&file, &mut meshes);
        assert!(!meshes.is_empty());
        for mesh in meshes {
            assert!(root.join(&mesh).is_file(), "{mesh} is missing");
        }

        // The user saves their work; a restart opens it as it is.
        std::fs::write(&level, b"saved work").unwrap();
        assert_eq!(open(Some(level.clone())), level);
        assert_eq!(open(None), level);
        assert_eq!(std::fs::read(&level).unwrap(), b"saved work");
    }

    #[test]
    fn without_a_starter_level_the_open_scene_is_saved_once() {
        let project = tempfile::tempdir().unwrap();
        let level = project.path().join("scene").join("default.level");
        let empty = engine_state::NewProjectContent::default();
        seed(&level, &empty, |path| {
            std::fs::write(path, b"empty").map_err(|e| e.to_string())
        })
        .unwrap();
        seed(&level, &empty, |_| Err("saved twice".into())).unwrap();
        assert_eq!(std::fs::read(&level).unwrap(), b"empty");
    }
}
