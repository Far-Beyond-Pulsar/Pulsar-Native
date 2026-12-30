//! Which engine last opened a project, and the copy made before another one
//! does.
//!
//! The record is [`paths::ENGINE_RECORD`], committed with the project. An
//! editor [compares] it with its own version before anything else opens the
//! project, [backs the project up][back_up] when they differ, then
//! [records][record] its own.
//!
//! [compares]: compare

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use engine_fs::virtual_fs;
use package_manager::Version;

use crate::apply;
use crate::error::SyncError;
use crate::paths;

/// What the record says, against the running engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Compared {
    /// The same engine, or a folder that is not a project.
    Current,
    /// No record that can be read: the project is from before the record,
    /// or new.
    Unrecorded,
    /// Last opened by an older engine.
    Older(Version),
    /// Last opened by a newer engine.
    Newer(Version),
}

/// Folders below `.pulsar/` a backup leaves out: what the engine makes again,
/// what it already keeps as a copy, and the backups themselves.
const NOT_COPIED: &[&str] = &[
    "backups",
    "build",
    "cache",
    "crash-reports",
    "memory",
    "packages",
    "profiling",
    "publish",
    "screenshots",
    "sdk",
    "sync",
    "tab_previews",
    "thumbnails",
    "trash",
];

/// A project, or one from before `Pulsar.toml`. Any other folder is left alone.
fn is_project(root: &Path) -> bool {
    virtual_fs::is_file(&paths::join(root, paths::DESCRIPTOR))
        || ["Pulsar", "scene"]
            .iter()
            .any(|dir| virtual_fs::is_dir(&root.join(dir)))
}

fn recorded(root: &Path) -> Option<Version> {
    let path = paths::join(root, paths::ENGINE_RECORD);
    if !virtual_fs::is_file(&path) {
        return None;
    }
    let version = virtual_fs::read_to_string(&path)
        .map_err(|e| e.to_string())
        .and_then(|text| toml::from_str::<toml::Table>(&text).map_err(|e| e.to_string()))
        .and_then(|table| {
            let version = table.get("version").and_then(|v| v.as_str());
            Version::parse(version.ok_or("it has no `version`")?).map_err(|e| e.to_string())
        });
    version
        .inspect_err(|error| tracing::warn!(path = %path.display(), %error, "the engine record"))
        .ok()
}

/// Compare the project's record with the engine version `running`.
pub fn compare(root: &Path, running: &Version) -> Compared {
    if !is_project(root) {
        return Compared::Current;
    }
    match recorded(root) {
        None => Compared::Unrecorded,
        Some(version) if version < *running => Compared::Older(version),
        Some(version) if version > *running => Compared::Newer(version),
        Some(_) => Compared::Current,
    }
}

/// Record `running` as the engine that last opened the project.
pub fn record(root: &Path, running: &Version) -> Result<(), SyncError> {
    let text = format!(
        "# The engine that last opened this project. Commit this file.\nversion = \"{running}\"\n"
    );
    apply::write(&paths::join(root, paths::ENGINE_RECORD), text.as_bytes())
}

/// Copy the project into a new folder below [`paths::BACKUPS_DIR`] and return
/// it. A backup that fails part way is removed.
pub fn back_up(
    root: &Path,
    from: Option<&Version>,
    running: &Version,
) -> Result<PathBuf, SyncError> {
    let backups = paths::join(root, paths::BACKUPS_DIR);
    // The backups stay out of version control even before a sync has added
    // them to the project's `.gitignore`.
    apply::write(&backups.join(".gitignore"), b"*\n")?;

    let from = from.map_or_else(|| "unrecorded".to_owned(), Version::to_string);
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let name = format!("{from}-to-{running}-{seconds}");
    let mut destination = backups.join(&name);
    let mut attempt = 1;
    while virtual_fs::is_dir(&destination) {
        attempt += 1;
        destination = backups.join(format!("{name}-{attempt}"));
    }
    // Appended, not `with_extension`: a version has dots.
    let mut partial = destination.clone().into_os_string();
    partial.push(".tmp");
    let partial = PathBuf::from(partial);

    let copied = copy_tree(root, "", &partial).and_then(|()| {
        virtual_fs::rename(&partial, &destination).map_err(|e| SyncError::io(&destination, e))
    });
    if let Err(error) = copied {
        if virtual_fs::is_dir(&partial) {
            if let Err(error) = virtual_fs::delete_path(&partial) {
                tracing::warn!(path = %partial.display(), %error, "a partial backup was left");
            }
        }
        return Err(error);
    }
    Ok(destination)
}

fn left_out(root: &Path, parent: &str, name: &str) -> bool {
    match name {
        ".git" | ".svn" | ".hg" | "node_modules" => true,
        // Cargo's output, not an asset folder that happens to be called so.
        "target" => {
            let dir = paths::join(root, parent);
            virtual_fs::is_file(&dir.join("Cargo.toml"))
                || virtual_fs::is_file(&dir.join("target").join("CACHEDIR.TAG"))
        }
        _ => parent == ".pulsar" && NOT_COPIED.contains(&name),
    }
}

/// Copy the folder `relative` of the project into the same place below `to`.
fn copy_tree(root: &Path, relative: &str, to: &Path) -> Result<(), SyncError> {
    let from = paths::join(root, relative);
    let destination = paths::join(to, relative);
    virtual_fs::create_dir_all(&destination).map_err(|e| SyncError::io(&destination, e))?;
    for entry in virtual_fs::list_dir(&from).map_err(|e| SyncError::io(&from, e))? {
        let child = if relative.is_empty() {
            entry.name.clone()
        } else {
            format!("{relative}/{}", entry.name)
        };
        if entry.is_dir {
            if !left_out(root, relative, &entry.name) {
                copy_tree(root, &child, to)?;
            }
            continue;
        }
        let file = from.join(&entry.name);
        // A link to a folder or to nothing: following it could leave the
        // project or go round in a circle.
        if virtual_fs::is_dir(&file) || !virtual_fs::exists(&file).unwrap_or(false) {
            tracing::warn!(path = %file.display(), "a link is not in the backup");
            continue;
        }
        virtual_fs::copy(&file, &destination.join(&entry.name))
            .map_err(|e| SyncError::io(&file, e))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, rel: &str, text: &str) {
        apply::write(&paths::join(root, rel), text.as_bytes()).unwrap();
    }

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn the_record_is_compared_with_the_running_engine() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let running = version("0.4.0");
        assert_eq!(compare(root, &running), Compared::Current, "not a project");

        put(root, "Pulsar.toml", "[project]\n");
        assert_eq!(compare(root, &running), Compared::Unrecorded);
        record(root, &running).unwrap();
        assert_eq!(compare(root, &running), Compared::Current);
        assert_eq!(
            compare(root, &version("0.10.0")),
            Compared::Older(running.clone())
        );
        assert_eq!(
            compare(root, &version("0.3.9")),
            Compared::Newer(running.clone())
        );

        put(root, paths::ENGINE_RECORD, "<<<<<<< HEAD\n");
        assert_eq!(compare(root, &running), Compared::Unrecorded);
    }

    #[test]
    fn a_backup_holds_what_cannot_be_made_again() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for kept in [
            "Pulsar.toml",
            "Cargo.toml",
            "scene/default.level",
            "assets/target/bullseye.png",
            ".pulsar/project/a.toml",
        ] {
            put(root, kept, kept);
        }
        let left = [
            "target/debug/game",
            ".git/config",
            ".pulsar/cache/files.db",
            ".pulsar/sdk/sdk.json",
        ];
        for rel in left {
            put(root, rel, rel);
        }

        let running = version("0.4.0");
        let first = back_up(root, Some(&version("0.3.3")), &running).unwrap();
        let second = back_up(root, None, &running).unwrap();

        assert!(first
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("0.3.3-to-0.4.0-"));
        for copy in [&first, &second] {
            assert_eq!(
                virtual_fs::read_to_string(&paths::join(copy, "scene/default.level")).unwrap(),
                "scene/default.level"
            );
            assert!(virtual_fs::is_file(&paths::join(
                copy,
                "assets/target/bullseye.png"
            )));
            assert!(virtual_fs::is_file(&paths::join(
                copy,
                ".pulsar/project/a.toml"
            )));
            for rel in left {
                assert!(
                    !virtual_fs::exists(&paths::join(copy, rel)).unwrap(),
                    "{rel}"
                );
            }
            assert!(!virtual_fs::is_dir(&paths::join(copy, ".pulsar/backups")));
        }
    }
}
