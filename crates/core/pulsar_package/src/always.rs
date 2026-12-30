//! The project's "always include" list (`always_include` in
//! `Pulsar/project.json`): files that ship although nothing names them, such
//! as those a script finds by a name it puts together while the game runs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;
use globset::{GlobBuilder, GlobMatcher};

use crate::asset_ids::{extension, AssetExtensions};
use crate::cook::canonical;

/// What a list adds to the game, each project-relative path with the entry
/// that asks for it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct AlwaysIncluded {
    pub levels: BTreeMap<String, String>,
    pub assets: BTreeMap<String, String>,
    /// Entries that add nothing, and why.
    pub warnings: Vec<String>,
}

/// One entry of the list.
struct Entry {
    text: String,
    matcher: GlobMatcher,
    found: bool,
}

/// The files of `project` that `entries` name: each a path of a file or a
/// folder, or a pattern (`*` and `?` within a folder's name, `**` for any
/// folders). `ships_anyway` answers for a project-relative path.
pub(crate) fn included(
    project: &Path,
    entries: &[String],
    extensions: &AssetExtensions,
    class_dirs: &[&Path],
    ships_anyway: impl Fn(&str) -> bool,
) -> AlwaysIncluded {
    let mut found = AlwaysIncluded::default();
    let mut wanted: Vec<Entry> = Vec::new();
    for text in entries {
        match matcher(project, text, extensions) {
            Ok(matcher) => wanted.push(Entry {
                text: text.clone(),
                matcher,
                found: false,
            }),
            Err(why) => found
                .warnings
                .push(format!("always include `{text}`: {why}; not shipped")),
        }
    }
    if wanted.is_empty() {
        return found;
    }
    let files = match virtual_fs::manifest(project) {
        Ok(files) => files,
        Err(error) => {
            found.warnings.push(format!(
                "cannot list the project: {error:#}; the files to always include may not ship"
            ));
            return found;
        }
    };
    let class_dirs: Vec<PathBuf> = class_dirs.iter().map(|dir| canonical(dir)).collect();
    let root = canonical(project);
    for file in files.into_iter().filter(|file| !file.is_dir) {
        let path = file.path.replace('\\', "/");
        if is_the_editors(&path) {
            continue;
        }
        let item = folder_asset(&path, extensions).unwrap_or(&path);
        let mut by = None;
        for entry in &mut wanted {
            if entry.matcher.is_match(&path) || entry.matcher.is_match(item) {
                entry.found = true;
                by.get_or_insert_with(|| entry.text.clone());
            }
        }
        let Some(by) = by else {
            continue;
        };
        // A class ships as what it is compiled to, and a split level as one.
        let is_of_class = class_dirs
            .iter()
            .any(|dir| root.join(&path).starts_with(dir));
        if is_of_class || is_level_object(&path, extensions) || ships_anyway(&path) {
            continue;
        }
        let kind = if extensions.is_level(item) {
            &mut found.levels
        } else {
            &mut found.assets
        };
        kind.entry(item.to_owned()).or_insert(by);
    }
    let unmatched = wanted.iter().filter(|entry| !entry.found);
    found
        .warnings
        .extend(unmatched.map(|entry| format!("always include `{}` matches no file", entry.text)));
    found
}

fn matcher(
    project: &Path,
    text: &str,
    extensions: &AssetExtensions,
) -> Result<GlobMatcher, String> {
    let path = pulsar_content::normalize_rel(text.trim())
        .filter(|_| !crate::cook::is_absolute_path(text.trim()))
        .ok_or("it is not a path in the project")?;
    let folder = project.join(&path);
    let pattern = if virtual_fs::is_file(&folder) || virtual_fs::is_dir(&folder) {
        // Brackets in a file's name are not a pattern.
        let path = globset::escape(&path);
        let is_asset = extension(&folder).is_some_and(|e| extensions.folders.contains(&e));
        if virtual_fs::is_dir(&folder) && !is_asset {
            format!("{path}/**")
        } else {
            path
        }
    } else {
        path
    };
    GlobBuilder::new(&pattern)
        .literal_separator(true)
        .build()
        .map(|glob| glob.compile_matcher())
        .map_err(|error| error.kind().to_string())
}

/// Whether the file at `path` is the editor's or a build's, not the project's.
fn is_the_editors(path: &str) -> bool {
    path.split('/')
        .any(|part| part == ".pulsar" || engine_fs::is_unindexed_dir(part))
}

/// The outermost folder of `path` that is one asset.
fn folder_asset<'a>(path: &'a str, extensions: &AssetExtensions) -> Option<&'a str> {
    path.match_indices('/')
        .map(|(at, _)| &path[..at])
        .find(|folder| {
            extension(Path::new(folder)).is_some_and(|e| extensions.folders.contains(&e))
        })
}

/// Whether `path` is one object of a level split into files
/// (`town.objects/a.json`).
fn is_level_object(path: &str, extensions: &AssetExtensions) -> bool {
    !extensions.is_level(path) && path.contains(".objects/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(files: &[&str], entries: &[&str]) -> AlwaysIncluded {
        let project = tempfile::tempdir().unwrap();
        for file in files {
            let path = project.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, file).unwrap();
        }
        let extensions = AssetExtensions {
            folders: ["material".to_owned()].into(),
            levels: ["level".to_owned()].into(),
            ..AssetExtensions::default()
        };
        let entries: Vec<String> = entries.iter().map(|&entry| entry.to_owned()).collect();
        let door = project.path().join("src/classes/Door");
        included(project.path(), &entries, &extensions, &[&door], |path| {
            path.starts_with("plugins/")
        })
    }

    fn paths(of: &BTreeMap<String, String>) -> Vec<&str> {
        of.keys().map(String::as_str).collect()
    }

    #[test]
    fn files_folders_and_patterns_are_found() {
        let files = [
            "assets/doors/door_1.png",
            "assets/doors/door_2.png",
            "assets/doors/old/door_3.png",
            "assets/doors/readme.txt",
            "assets/ui/a.png",
            "assets/ui/deep/b.png",
            "assets/unnamed.png",
            "data/items [new].csv",
        ];
        let entries = [
            "assets/doors/door_*.png",
            "assets/ui/",
            "data/items [new].csv",
        ];
        let found = find(&files, &entries);
        assert_eq!(
            paths(&found.assets),
            [
                "assets/doors/door_1.png",
                "assets/doors/door_2.png",
                "assets/ui/a.png",
                "assets/ui/deep/b.png",
                "data/items [new].csv",
            ]
        );
        assert_eq!(found.assets["assets/ui/a.png"], "assets/ui/");
        assert!(found.warnings.is_empty(), "{:?}", found.warnings);
    }

    #[test]
    fn a_pattern_takes_levels_and_folder_assets_whole_and_no_class_or_editor_file() {
        let files = [
            ".pulsar/content.key",
            "materials/wood.material/graph.json",
            "plugins/kit/horn.wav",
            "scenes/town.level",
            "scenes/town.objects/a.json",
            "src/classes/Door/prefab.json",
            "target/debug/game",
        ];
        let found = find(&files, &["**"]);
        assert_eq!(paths(&found.assets), ["materials/wood.material"]);
        assert_eq!(paths(&found.levels), ["scenes/town.level"]);
        assert!(found.warnings.is_empty(), "{:?}", found.warnings);
        let folder = find(&files, &["materials/wood.material"]);
        assert_eq!(paths(&folder.assets), ["materials/wood.material"]);
    }

    #[test]
    fn an_entry_that_adds_nothing_is_reported() {
        let outside = ["../a.png", "/etc/hosts", "assets/gone_*.png", "a[.png"];
        let found = find(&["assets/a.png"], &outside);
        assert!(found.assets.is_empty() && found.levels.is_empty());
        assert_eq!(found.warnings.len(), outside.len(), "{:?}", found.warnings);
        for entry in outside {
            let named = found.warnings.iter().any(|w| w.contains(entry));
            assert!(named, "{entry}: {:?}", found.warnings);
        }
    }
}
