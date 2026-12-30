//! What names a file or folder by its path gets the new path when it is renamed or
//! moved: levels, classes, assets, settings and scripts.
//!
//! [`MovedReferences::find`] looks for them before the move, by the rule of
//! [`references`](mod@crate::references), and [`MovedReferences::update`] writes them
//! after it. Only the strings that are the path change; every other byte of a file stays.
//! A reference by id needs nothing: the id goes along with its file.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use engine_fs::virtual_fs;

use crate::references::{class_name_of, relative, PathUsers};

/// The folder that paths may leave out.
const ASSETS: &str = "assets/";

/// The files that name what is to be moved.
#[derive(Debug)]
pub struct MovedReferences {
    project: PathBuf,
    paths: MovedPaths,
    /// Project-relative, as before the move.
    files: Vec<String>,
    /// The files that name something moved, where they are before the move; a split level
    /// for its objects.
    pub users: Vec<PathBuf>,
    /// The files that have to be changed by hand: they place a class by its name only, or
    /// they could not be read.
    pub by_hand: Vec<PathBuf>,
}

/// What [`MovedReferences::update`] did.
#[derive(Debug, Default)]
pub struct Updated {
    pub changed: Vec<PathBuf>,
    /// Files that still name the old path, and why.
    pub failed: Vec<(PathBuf, String)>,
}

impl MovedReferences {
    /// Look for what names `moves`, files or folders of `project` from where they are to
    /// where they will be. It reads the project: call it off the UI thread, and before the
    /// move.
    pub fn find(
        project: &Path,
        moves: &[(PathBuf, PathBuf)],
        generated: &(dyn Fn(&str) -> bool + Sync),
    ) -> Result<Self> {
        let known = PathUsers::of(project)?;
        let paths = MovedPaths::new(project, moves, &known);
        let (mut files, unread) = known.naming(paths.moved.iter().map(String::as_str));
        files.retain(|file| !generated(file));
        let renamed: HashSet<&str> = paths
            .moved
            .iter()
            .filter(|file| {
                let to = paths.moved_to(file);
                class_name_of(file) != to.as_deref().and_then(class_name_of)
            })
            .filter_map(|file| class_name_of(file))
            .collect();
        let mut by_hand: BTreeSet<String> = unread.into_iter().collect();
        by_hand.extend(known.placing_by_name(&renamed));
        let owners = |files: &mut dyn Iterator<Item = &String>| -> Vec<PathBuf> {
            let owners: BTreeSet<String> = files.map(|file| known.owner(file)).collect();
            owners.iter().map(|file| project.join(file)).collect()
        };
        Ok(Self {
            users: owners(&mut files.iter()),
            by_hand: owners(&mut by_hand.iter()),
            project: project.to_owned(),
            paths,
            files,
        })
    }

    /// Whether `text`, what a file is about to hold, names something that moves.
    pub fn is_named_in(&self, text: &str) -> bool {
        self.paths.rewrite(text).is_some()
    }

    /// Give the files that name what was moved the new paths. `moves` are those that were
    /// done, which can be fewer than [`Self::find`] was told, or have ended elsewhere. It reads
    /// each file again, so what was saved since stays. Call it after the move, off the UI
    /// thread.
    pub fn update(mut self, moves: &[(PathBuf, PathBuf)]) -> Updated {
        self.paths.moves = relative_moves(&self.project, moves);
        let mut updated = Updated::default();
        for file in &self.files {
            // It may have been moved itself.
            let file = self.paths.moved_to(file).unwrap_or_else(|| file.clone());
            let path = self.project.join(file);
            match self.update_file(&path) {
                Ok(true) => updated.changed.push(path),
                Ok(false) => {}
                Err(error) => updated.failed.push((path, format!("{error:#}"))),
            }
        }
        updated
    }

    /// Whether it named something that moved.
    fn update_file(&self, path: &Path) -> Result<bool> {
        let bytes = virtual_fs::read_file(path)?;
        let text = std::str::from_utf8(&bytes).ok();
        let text = text.filter(|text| !text.contains('\0'));
        let text = text.context("not a text file")?;
        let Some(text) = self.paths.rewrite(text) else {
            return Ok(false);
        };
        virtual_fs::save_file(path, text.as_bytes())?;
        Ok(true)
    }
}

/// Which paths change, and into what.
#[derive(Debug)]
struct MovedPaths {
    /// The project's folder, with `/`.
    project: String,
    /// Project-relative, from and to.
    moves: Vec<(String, String)>,
    /// Every file and folder that moves.
    moved: BTreeSet<String>,
    /// The files outside `assets/` that a path without it means, before one in it.
    beside_assets: HashSet<String>,
}

impl MovedPaths {
    fn new(project: &Path, moves: &[(PathBuf, PathBuf)], known: &PathUsers) -> Self {
        let moves = relative_moves(project, moves);
        let mut moved = BTreeSet::new();
        for (from, _) in &moves {
            moved.insert(from.clone());
            for file in known.files() {
                if below(file, from).is_none() {
                    continue;
                }
                // The file, and the folders it is in: a class is one.
                let mut path = file;
                while path.len() > from.len() {
                    moved.insert(path.to_owned());
                    path = path.rsplit_once('/').map_or("", |(folder, _)| folder);
                }
            }
        }
        let in_assets = moved.iter().filter_map(|path| path.strip_prefix(ASSETS));
        let beside_assets = in_assets
            .filter(|path| known.is_file(path))
            .map(str::to_owned)
            .collect();
        Self {
            project: project.to_string_lossy().replace('\\', "/"),
            moves,
            moved,
            beside_assets,
        }
    }

    /// Where the project-relative `path` is after the move, when it moves.
    fn moved_to(&self, path: &str) -> Option<String> {
        self.moves
            .iter()
            .find_map(|(from, to)| Some(format!("{to}{}", below(path, from)?)))
    }

    /// The new spelling of `text`, when it is the path of something that moved. It is kept as
    /// it was written: below `assets/` or not, in full, with `./` or with `\`.
    fn renamed(&self, text: &str) -> Option<String> {
        let path = text.trim();
        if path.len() > 1024 || !path.contains(['/', '\\', '.']) {
            return None;
        }
        let slashes = path.replace('\\', "/");
        let in_full = slashes
            .strip_prefix(&self.project)
            .and_then(|rest| rest.strip_prefix('/'));
        let rel = in_full
            .or_else(|| slashes.strip_prefix("./"))
            .unwrap_or(&slashes);
        let before = &slashes[..slashes.len() - rel.len()];
        let (rel, part) = match rel.rsplit_once('#') {
            // `car.gltf#0`, a part of a file.
            Some((file, _)) if !self.is_moved(rel) => (file, &rel[file.len()..]),
            _ => (rel, ""),
        };
        let new = if self.moved.contains(rel) {
            self.moved_to(rel)?
        } else if self.is_moved(rel) {
            let new = self.moved_to(&format!("{ASSETS}{rel}"))?;
            new.strip_prefix(ASSETS).map_or(new.clone(), str::to_owned)
        } else {
            return None;
        };
        let mut new = format!("{before}{new}{part}");
        if path.contains('\\') {
            new = new.replace('/', "\\");
        }
        Some(text.replacen(path, &new, 1)).filter(|new| new != text)
    }

    /// Whether `rel`, project-relative or below `assets/`, moves.
    fn is_moved(&self, rel: &str) -> bool {
        self.moved.contains(rel)
            || (!self.beside_assets.contains(rel) && self.moved.contains(&format!("{ASSETS}{rel}")))
    }

    /// `text`, a file, with the new paths; `None` when it names none that changes.
    fn rewrite(&self, text: &str) -> Option<String> {
        let is_json = text.trim_start().starts_with(['{', '['])
            && serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok();
        let mut new = String::with_capacity(text.len());
        // Up to where `text` is in `new`.
        let mut copied = 0;
        let mut at = 0;
        while let Some(found) = text[at..].find(|c| c == '"' || (c == '\'' && !is_json)) {
            let open = at + found;
            let start = open + 1;
            let Some(len) = string_len(&text[start..], &text[open..start], is_json) else {
                at = start;
                continue;
            };
            let end = start + len;
            let inside = &text[start..end];
            let renamed = if is_json && inside.contains('\\') {
                serde_json::from_str::<String>(&text[open..=end])
                    .ok()
                    .and_then(|plain| self.renamed(&plain))
            } else {
                self.renamed(inside)
            };
            // JSON has its own way to write a `\` or a `"`.
            let renamed = renamed.and_then(|renamed| match is_json {
                true => {
                    let written = serde_json::to_string(&renamed).ok()?;
                    Some(written[1..written.len() - 1].to_owned())
                }
                false => Some(renamed),
            });
            if let Some(renamed) = &renamed {
                new.push_str(&text[copied..start]);
                new.push_str(renamed);
                copied = end;
            }
            // In other text this may have been the end of a string: the next one can begin
            // where it ended.
            at = if is_json || renamed.is_some() {
                end + 1
            } else {
                end
            };
        }
        new.push_str(&text[copied..]);
        (copied > 0).then_some(new)
    }
}

/// `moves` as project-relative paths.
fn relative_moves(project: &Path, moves: &[(PathBuf, PathBuf)]) -> Vec<(String, String)> {
    moves
        .iter()
        .filter_map(|(from, to)| Some((relative(project, from)?, relative(project, to)?)))
        .collect()
}

/// What `path` has after `folder`: nothing when it is `folder`, `None` when it is not in it.
fn below<'a>(path: &'a str, folder: &str) -> Option<&'a str> {
    path.strip_prefix(folder)
        .filter(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// How long the string is that begins `text` and ends with `quote`. In JSON a `\` keeps the
/// next character from ending it; elsewhere it ends on its line.
fn string_len(text: &str, quote: &str, is_json: bool) -> Option<usize> {
    if !is_json {
        let line = text.lines().next()?;
        return line.find(quote);
    }
    let mut escaped = false;
    text.bytes().position(|byte| {
        let ends = byte == b'"' && !escaped;
        escaped = byte == b'\\' && !escaped;
        ends
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    struct Found {
        users: Vec<PathBuf>,
        by_hand: Vec<PathBuf>,
    }

    /// Rename `from` to `to` in `root`, as the file drawer does.
    fn rename(root: &Path, from: &str, to: &str) -> (Found, Updated) {
        let moves = [(root.join(from), root.join(to))];
        let found = MovedReferences::find(root, &moves, &|file| file.ends_with(".cooked")).unwrap();
        std::fs::create_dir_all(moves[0].1.parent().unwrap()).unwrap();
        level_files::rename(&moves[0].0, &moves[0].1).unwrap();
        let named = Found {
            users: found.users.clone(),
            by_hand: found.by_hand.clone(),
        };
        (named, found.update(&moves))
    }

    fn names(root: &Path, paths: &[PathBuf]) -> Vec<String> {
        paths.iter().map(|p| relative(root, p).unwrap()).collect()
    }

    #[test]
    fn what_names_a_renamed_file_gets_its_new_path_and_nothing_else_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "assets/meshes/rock.mesh", "mesh");
        write(
            root,
            "assets/meshes/rock.mesh.cooked",
            r#"{"of":"meshes/rock.mesh"}"#,
        );
        // Its own way of spacing, line ends, numbers, `\\` and quotes.
        let level = |name: &str| {
            [
                "{\n  \"a\": \"meshes/NAME\",\r\n\t\"b\" : 1.50, \"c\":\"meshes/rock.mesh2\",",
                r#""d":"assets\\meshes\\NAME","e":"say \"meshes/rock.mesh\"","#,
                r#""f":["./assets/meshes/NAME","meshes/NAME#0"]}"#,
            ]
            .concat()
            .replace("NAME", name)
        };
        write(root, "maps/one.level", &level("rock.mesh"));
        write(root, "maps/other.level", r#"{"a":"meshes/tree.mesh"}"#);
        write(
            root,
            "src/spawn.ts",
            "// don't\nspawn('meshes/rock.mesh', \"rock\");",
        );
        write(root, "Pulsar.toml", "icon = \"assets/meshes/rock.mesh\"\n");
        let full = root.join("assets/meshes/rock.mesh");
        let full = serde_json::json!({ "at": full }).to_string();
        write(root, "full.json", &full);

        let (found, updated) = rename(
            root,
            "assets/meshes/rock.mesh",
            "assets/meshes/grey stone.mesh",
        );
        assert_eq!(
            names(root, &found.users),
            ["Pulsar.toml", "full.json", "maps/one.level", "src/spawn.ts"]
        );
        assert!(updated.failed.is_empty(), "{updated:?}");
        assert_eq!(updated.changed.len(), 4);
        let read = |rel: &str| std::fs::read_to_string(root.join(rel)).unwrap();
        assert_eq!(read("maps/one.level"), level("grey stone.mesh"));
        assert!(
            read("src/spawn.ts").starts_with("// don't\nspawn('meshes/grey stone.mesh', \"rock\")")
        );
        assert!(read("full.json").contains("grey stone"));
        assert_eq!(
            read("assets/meshes/rock.mesh.cooked"),
            r#"{"of":"meshes/rock.mesh"}"#
        );
    }

    #[test]
    fn a_moved_folder_takes_along_what_is_in_it_and_its_own_references() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "assets/audio/steps/a.wav", "wav");
        write(
            root,
            "assets/audio/steps/set.json",
            r#"["audio/steps/a.wav"]"#,
        );
        write(root, "assets/audio/Door.class/class.json", "{}");
        write(
            root,
            "maps/one.level",
            r#"{"a":"audio/steps/a.wav","b":"audio","c":"audio/none.wav","d":"audio/Door.class"}"#,
        );
        let (_, updated) = rename(root, "assets/audio", "sounds");
        assert!(updated.failed.is_empty(), "{updated:?}");
        let read = |rel: &str| std::fs::read_to_string(root.join(rel)).unwrap();
        // Outside `assets/` a path is written from the project's folder.
        assert_eq!(read("sounds/steps/set.json"), r#"["sounds/steps/a.wav"]"#);
        assert_eq!(
            read("maps/one.level"),
            r#"{"a":"sounds/steps/a.wav","b":"audio","c":"audio/none.wav","d":"sounds/Door.class"}"#
        );
    }

    #[test]
    fn only_what_did_move_is_changed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "assets/a.mesh", "mesh");
        write(root, "assets/b.mesh", "mesh");
        write(root, "use.json", r#"["a.mesh","b.mesh"]"#);
        let to = |to: &str| (root.join("assets/a.mesh"), root.join(to));
        let other = (root.join("assets/b.mesh"), root.join("assets/x/b.mesh"));
        let planned = [to("assets/x/a.mesh"), other];
        let found = MovedReferences::find(root, &planned, &|_| false).unwrap();
        assert!(found.is_named_in(r#"{"not":"saved","mesh":"b.mesh"}"#));
        assert!(!found.is_named_in(r#"{"mesh":"c.mesh"}"#));
        found.update(&[to("assets/x/a copy.mesh")]);
        let text = std::fs::read_to_string(root.join("use.json")).unwrap();
        assert_eq!(text, r#"["x/a copy.mesh","b.mesh"]"#);
    }

    #[test]
    fn a_path_that_is_another_files_too_stays_that_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "assets/maps/a.json", "{}");
        write(root, "maps/a.json", "{}");
        write(root, "use.json", r#"["maps/a.json","assets/maps/a.json"]"#);
        rename(root, "assets/maps/a.json", "assets/maps/b.json");
        let text = std::fs::read_to_string(root.join("use.json")).unwrap();
        assert_eq!(text, r#"["maps/a.json","assets/maps/b.json"]"#);
    }

    #[test]
    fn an_object_of_a_split_level_is_changed_and_its_level_is_the_user() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "assets/rock.mesh", "mesh");
        write(root, "maps/one.level", r#"{"version":"3.0"}"#);
        write(
            root,
            "maps/one.objects/ab/x.json",
            r#"{"mesh":"rock.mesh"}"#,
        );
        let (found, _) = rename(root, "assets/rock.mesh", "assets/stone.mesh");
        assert_eq!(names(root, &found.users), ["maps/one.level"]);
        let object = std::fs::read_to_string(root.join("maps/one.objects/ab/x.json")).unwrap();
        assert_eq!(object, r#"{"mesh":"stone.mesh"}"#);
    }

    #[test]
    fn a_class_placed_by_its_name_only_is_left_to_the_person() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "src/Coin.class/class.json", "{}");
        let by_name = r#"{"data":{"class":"","class_name":"Coin"}}"#;
        write(root, "maps/old.level", by_name);
        let (found, updated) = rename(root, "src/Coin.class", "src/Money.class");
        assert_eq!(names(root, &found.by_hand), ["maps/old.level"]);
        assert!(updated.changed.is_empty());
        let (found, _) = rename(root, "src/Money.class", "other/Money.class");
        assert!(found.by_hand.is_empty(), "its name is the same");
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_written_is_reported() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "assets/rock.mesh", "mesh");
        write(root, "maps/one.level", r#"{"mesh":"rock.mesh"}"#);
        let level = root.join("maps/one.level");
        std::fs::set_permissions(&level, std::fs::Permissions::from_mode(0o444)).unwrap();
        let (_, updated) = rename(root, "assets/rock.mesh", "assets/stone.mesh");
        assert_eq!(updated.failed.len(), 1);
        assert_eq!(updated.failed[0].0, level);
    }
}
