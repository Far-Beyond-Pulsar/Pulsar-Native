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
}
