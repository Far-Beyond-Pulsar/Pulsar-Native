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
}
