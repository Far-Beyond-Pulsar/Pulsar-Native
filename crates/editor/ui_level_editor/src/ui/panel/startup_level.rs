//! Which level the editor opens when a project opens.
//!
//! A level opened by name (a file or tool opening it) is its own panel and does
//! not come through here, and neither does the level the editor was launched for
//! (`--level`). Otherwise, the first of these that exists:
//! 1. the level the saved layout shows,
//! 2. the project's own startup level (`startup_level` in `Pulsar/project.json`,
//!    the one a game of the project starts in),
//! 3. the editor's `default_map` setting,
//! 4. a default level the project has: the ones a game looks for, then
//!    `scene/default` with the extension of each registered level kind,
//! 5. `scene/default.level`, made from the starter content when missing.
//!
//! Without step 2 a project whose startup level is of another kind would open a
//! new level instead of its own.

use std::path::{Path, PathBuf};

use pulsar_content::{ProjectSettings, StartupChoice, DEFAULT_LEVELS};

/// The startup level `Pulsar/project.json` under `root` names, if it names one.
/// A file that cannot be read names none.
pub(super) fn of_project(root: &Path) -> Option<String> {
    let file = pulsar_content::read_project_file(root)
        .map_err(|error| tracing::warn!("{error}"))
        .ok()?;
    let bytes = serde_json::to_vec(&file).ok()?;
    let settings = ProjectSettings::from_json(&bytes)
        .map_err(|error| tracing::warn!("{error}"))
        .ok()?;
    match settings.startup_choice() {
        StartupChoice::Level(level) => Some(level.replace('\\', "/")),
        StartupChoice::Default | StartupChoice::None => None,
    }
}

/// `startup` and `default_map` are relative to the project root `root`;
/// `kinds` are the extensions of the registered level kinds.
pub(super) fn choose(
    root: &Path,
    saved: Option<PathBuf>,
    startup: Option<&str>,
    default_map: Option<&str>,
    kinds: &[&str],
    exists: impl Fn(&Path) -> bool,
) -> PathBuf {
    let existing = |level: &str| {
        Some(level)
            .filter(|level| !level.is_empty())
            .map(|level| root.join(level))
            .filter(|path| exists(path))
    };
    saved
        .filter(|path| exists(path))
        .or_else(|| startup.and_then(existing))
        .or_else(|| default_map.and_then(existing))
        .or_else(|| DEFAULT_LEVELS.into_iter().find_map(existing))
        .or_else(|| {
            kinds
                .iter()
                .find_map(|extension| existing(&format!("scene/default.{extension}")))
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
            .map_err(|e| format!("Could not create {}: {e:#}", folder.display()))?;
    }
    if engine_fs::virtual_fs::exists(level).unwrap_or(false) {
        return Ok(());
    }
    if let Some(root) = level.parent().and_then(|folder| folder.parent()) {
        starter.install_assets(root);
    }
    match starter.level.as_deref() {
        Some(bytes) => engine_fs::virtual_fs::save_file(level, bytes)
            .map_err(|e| format!("Failed to write {}: {e:#}", level.display()))?,
        None => save_empty(level)?,
    }
    tracing::info!("Default level seeded at {level:?}");
    Ok(())
}

#[cfg(test)]
// The test makes and reads a throwaway project on disk.
#[expect(clippy::disallowed_methods)]
mod tests {
    use super::*;

    #[test]
    fn the_saved_layout_the_project_the_setting_then_a_default_level() {
        let root = Path::new("project");
        let saved = root.join("maps/saved.level");
        let started = root.join("maps/start.other");
        let set = root.join("maps/set.level");
        let kind = root.join("scene/default.other");
        let fallback = root.join("scene").join("default.level");
        let all = |_: &Path| true;

        let pick = |saved: Option<&PathBuf>, startup, map, exists: &dyn Fn(&Path) -> bool| {
            choose(root, saved.cloned(), startup, map, &["other"], exists)
        };
        let (start, map) = (Some("maps/start.other"), Some("maps/set.level"));
        assert_eq!(pick(Some(&saved), start, map, &all), saved);
        assert_eq!(pick(None, start, map, &all), started);
        assert_eq!(pick(None, None, map, &all), set);
        assert_eq!(
            pick(Some(&saved), start, map, &|path| path == started),
            started
        );
        assert_eq!(pick(None, start, map, &|path| path == set), set);
        assert_eq!(pick(None, None, None, &|path| path == kind), kind);
        assert_eq!(pick(None, Some(""), Some(""), &all), fallback);
        assert_eq!(pick(None, start, map, &|_| false), fallback);
    }

    #[test]
    fn a_default_level_that_cannot_be_made_says_where() {
        let project = tempfile::tempdir().unwrap();
        let folder = project.path().join("scene");
        std::fs::write(&folder, "a file where the folder goes").unwrap();
        let level = folder.join("default.level");
        let starter = engine_state::NewProjectContent::default();
        let error = seed(&level, &starter, |_| Ok(())).unwrap_err();
        assert!(error.contains(&folder.display().to_string()), "{error}");
    }

    #[test]
    fn a_project_opens_its_own_startup_level_and_makes_no_other() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        std::fs::create_dir_all(root.join("Pulsar")).unwrap();
        std::fs::create_dir_all(root.join("scene")).unwrap();
        std::fs::write(
            root.join("Pulsar/project.json"),
            r#"{ "startup_level": "scene/default.other" }"#,
        )
        .unwrap();
        std::fs::write(root.join("scene/default.other"), "{}").unwrap();

        let startup = of_project(root);
        let chosen = choose(root, None, startup.as_deref(), None, &[], |path| {
            path.is_file()
        });
        assert_eq!(chosen, root.join("scene/default.other"));
    }

    /// The starter level of the repository, with the files it names.
    fn starter_of_the_repository() -> engine_state::NewProjectContent {
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../assets");
        let read = |path: &Path| std::fs::read(path).unwrap();
        let level = read(&assets.join("default.level"));
        let mut names = Vec::new();
        named_files(&serde_json::from_slice(&level).unwrap(), &mut names);
        engine_state::NewProjectContent {
            level: Some(level.into()),
            assets: names
                .iter()
                .filter_map(|name| name.strip_prefix("assets/"))
                .map(|name| (name.to_owned(), read(&assets.join(name)).into()))
                .collect(),
        }
    }

    /// Every text in `value` that is the path of a file in a folder.
    fn named_files(value: &serde_json::Value, into: &mut Vec<String>) {
        match value {
            serde_json::Value::String(text) => {
                let path = Path::new(text);
                if text.contains('/') && !text.contains(' ') && path.extension().is_some() {
                    into.push(text.clone());
                }
            }
            serde_json::Value::Object(fields) => {
                fields.values().for_each(|field| named_files(field, into))
            }
            serde_json::Value::Array(items) => {
                items.iter().for_each(|item| named_files(item, into))
            }
            _ => {}
        }
    }

    #[test]
    fn a_new_project_gets_a_level_it_can_load_and_reopening_keeps_it() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let starter = starter_of_the_repository();
        let open = |saved: Option<PathBuf>| {
            let level = choose(root, saved, None, None, &[], |path| {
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
        let mut names = Vec::new();
        named_files(&file, &mut names);
        assert!(!names.is_empty());
        for name in names {
            assert!(root.join(&name).is_file(), "{name} is missing");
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
