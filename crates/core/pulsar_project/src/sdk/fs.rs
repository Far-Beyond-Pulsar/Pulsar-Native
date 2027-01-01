//! The real-disk side of the SDK. The SDK is the engine's own checkout or
//! install, and its mirror under a project's `.pulsar/sdk/` is per-machine
//! input for the local Cargo, which reads the real disk: neither is a shared
//! project file, so neither goes through `engine_fs::virtual_fs` (a remote
//! project's provider would carry a machine's SDK to its peers).
//!
//! Every `std::fs` call of this crate is in this module
//! (`architecture/std-fs-allowed.txt`).
#![allow(clippy::disallowed_methods)]

use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::error::SdkError;

pub fn read(path: &Path) -> Result<Vec<u8>, SdkError> {
    std::fs::read(path).map_err(|e| SdkError::io(path, e))
}

pub fn read_string(path: &Path) -> Result<String, SdkError> {
    std::fs::read_to_string(path).map_err(|e| SdkError::io(path, e))
}

/// The file's bytes, or `None` when it does not exist.
pub fn read_if_exists(path: &Path) -> Result<Option<Vec<u8>>, SdkError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(SdkError::io(path, e)),
    }
}

/// `path` absolute, with `.`/`..` and links resolved, without the Windows
/// verbatim (`\\?\`) prefix Cargo does not print.
pub fn canonical(path: &Path) -> Result<PathBuf, SdkError> {
    let resolved = std::fs::canonicalize(path).map_err(|e| SdkError::io(path, e))?;
    let text = resolved.to_string_lossy();
    Ok(match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => resolved,
    })
}

pub fn is_file(path: &Path) -> bool {
    path.is_file()
}

pub fn is_dir(path: &Path) -> bool {
    path.is_dir()
}

/// Size and modification time (nanoseconds since the epoch) of a file.
pub fn stamp(path: &Path) -> Result<(u64, u128), SdkError> {
    let meta = std::fs::metadata(path).map_err(|e| SdkError::io(path, e))?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Ok((meta.len(), modified))
}

/// The size of a file, or `None` when it does not exist.
pub fn size(path: &Path) -> Option<u64> {
    std::fs::metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len())
}

/// Write `bytes` to `path` (its directories created) through a temporary
/// file and a rename, so Cargo never reads a half-written manifest.
pub fn write(path: &Path, bytes: &[u8]) -> Result<(), SdkError> {
    let parent = path.parent().ok_or_else(|| SdkError::NoParent {
        path: path.to_path_buf(),
    })?;
    std::fs::create_dir_all(parent).map_err(|e| SdkError::io(parent, e))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = parent.join(format!(".{name}.pulsar-tmp"));
    std::fs::write(&temp, bytes).map_err(|e| SdkError::io(&temp, e))?;
    std::fs::rename(&temp, path).map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        SdkError::io(path, e)
    })
}

/// Remove a file, then each parent left empty, up to (not including) `root`.
pub fn remove_file_and_empty_parents(path: &Path, root: &Path) -> Result<(), SdkError> {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(SdkError::io(path, e)),
    }
    let mut dir = path.parent();
    while let Some(current) = dir {
        if current == root || !current.starts_with(root) {
            break;
        }
        // Fails (and stops) when the directory is not empty.
        if std::fs::remove_dir(current).is_err() {
            break;
        }
        dir = current.parent();
    }
    Ok(())
}

/// One file found by [`walk_package`].
pub struct Found {
    /// Relative to the package directory, forward slashes.
    pub rel: String,
    pub path: PathBuf,
}

/// The folders at the top of a package that no build reads: `tests/`, `benches/`
/// and `examples/` (their targets are removed from the mirrored manifest), and
/// `regression/` (the pictures a rendering is compared with).
const LEFT_OUT_FOLDERS: [&str; 4] = ["tests", "benches", "examples", "regression"];
/// The files that are left out of a package's `docs/`. Its pages stay, for a
/// crate can embed one as its documentation.
const PICTURES: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "mp4"];

/// Whether `rel` (relative to a package, forward slashes) is a picture of the
/// package's documentation.
fn documentation_picture(rel: &str) -> bool {
    rel.starts_with("docs/")
        && Path::new(rel)
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| PICTURES.iter().any(|p| extension.eq_ignore_ascii_case(p)))
}

/// The files of the package at `dir` a build can need: everything except
/// build output and version control (`target/`, dot-directories and
/// dot-files at any depth), the folders of [`LEFT_OUT_FOLDERS`], the pictures
/// of its `docs/`, nested packages (a directory with its own `Cargo.toml`,
/// mirrored on its own when the game uses it), and `left_out`: paths relative
/// to the package that the engine says a game does not need.
pub fn walk_package(dir: &Path, left_out: &[&str]) -> Result<Vec<Found>, SdkError> {
    let mut found = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), String::new())];
    while let Some((current, rel)) = stack.pop() {
        let entries = std::fs::read_dir(&current).map_err(|e| SdkError::io(&current, e))?;
        for entry in entries {
            let entry = entry.map_err(|e| SdkError::io(&current, e))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            let child = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            if left_out.contains(&child.as_str()) {
                continue;
            }
            // Follows links: a linked file is mirrored as its content.
            let meta = std::fs::metadata(&path).map_err(|e| SdkError::io(&path, e))?;
            if meta.is_dir() {
                let skipped = name == "target"
                    || (rel.is_empty() && LEFT_OUT_FOLDERS.contains(&name.as_str()))
                    || path.join("Cargo.toml").is_file();
                if !skipped {
                    stack.push((path, child));
                }
            } else if meta.is_file() && !documentation_picture(&child) {
                found.push(Found { rel: child, path });
            }
        }
    }
    found.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(found)
}

/// Every file under `dir`, relative and forward-slashed (for removing what
/// the mirror no longer has after an interrupted run).
pub fn all_files(dir: &Path) -> Result<Vec<String>, SdkError> {
    let mut out = Vec::new();
    if !dir.is_dir() {
        return Ok(out);
    }
    let mut stack = vec![(dir.to_path_buf(), String::new())];
    while let Some((current, rel)) = stack.pop() {
        let entries = std::fs::read_dir(&current).map_err(|e| SdkError::io(&current, e))?;
        for entry in entries {
            let entry = entry.map_err(|e| SdkError::io(&current, e))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let child = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            let kind = entry
                .file_type()
                .map_err(|e| SdkError::io(&entry.path(), e))?;
            if kind.is_dir() {
                stack.push((entry.path(), child));
            } else {
                out.push(child);
            }
        }
    }
    out.sort();
    Ok(out)
}

/// The running executable's directory and its ancestors.
pub fn executable_ancestors() -> Vec<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .map(|dir| dir.ancestors().map(Path::to_path_buf).collect())
        .unwrap_or_default()
}
