//! A project's build recordings: where they are, what they are called and how
//! they are opened.
//!
//! They are `.pprec` files (`profiling_store`) in `.pulsar/nebula/`, a folder
//! with a size limit in `engine_fs::disk_budget`. Without a project they go to
//! the temporary folder.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use engine_fs::disk_budget::{self, Root};
use engine_fs::{FsProvider, LocalFsProvider};
use profiling_store::Recording;

/// The folder's name below `.pulsar/`, as its budget declares it.
const FOLDER: &str = "nebula";

/// A saved recording.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Saved {
    pub path: PathBuf,
    pub bytes: u64,
    /// Seconds since the Unix epoch.
    pub modified: Option<u64>,
}

pub(crate) fn builds_dir(project: Option<&str>) -> PathBuf {
    match project {
        Some(project) => Path::new(project).join(".pulsar").join(FOLDER),
        None => std::env::temp_dir().join("pulsar-nebula"),
    }
}

/// A path for a new recording. The folder is made and trimmed to its budget
/// first.
pub(crate) fn new_recording_path(project: Option<&str>) -> io::Result<PathBuf> {
    let fs = LocalFsProvider::new();
    let dir = builds_dir(project);
    fs.create_dir_all(&dir).map_err(io::Error::other)?;
    if let Some(budget) = disk_budget::budget(Root::Project, FOLDER) {
        disk_budget::enforce(&dir, &budget);
    }
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let name = |n: u32| {
        let suffix = if n == 1 {
            String::new()
        } else {
            format!("-{n}")
        };
        dir.join(format!(
            "builds-{seconds}{suffix}.{}",
            profiling_store::EXTENSION
        ))
    };
    // Two recordings within one second must not share a file.
    let mut n = 1;
    while fs.exists(&name(n)).map_err(io::Error::other)? {
        n += 1;
    }
    Ok(name(n))
}

/// The project's recordings, newest first. Reads the disk: call off the UI
/// thread.
pub(crate) fn recordings(project: Option<&str>) -> Vec<Saved> {
    let dir = builds_dir(project);
    let Ok(entries) = LocalFsProvider::new().list_dir(&dir) else {
        return Vec::new();
    };
    let suffix = format!(".{}", profiling_store::EXTENSION);
    let mut found: Vec<Saved> = entries
        .into_iter()
        .filter(|e| !e.is_dir && e.name.ends_with(&suffix))
        .map(|e| Saved {
            path: dir.join(&e.name),
            bytes: e.size,
            modified: e.modified,
        })
        .collect();
    found.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| b.path.cmp(&a.path))
    });
    found
}

/// Open a recording, finished or still being written. Blocking: call off the
/// UI thread.
pub(crate) fn open(path: &Path) -> Result<Arc<Recording>, String> {
    let recording =
        Recording::open(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
    recording
        .load_overview()
        .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    Ok(Arc::new(recording))
}

#[cfg(test)]
mod tests {
    #![expect(clippy::disallowed_methods)]

    use super::*;

    #[test]
    fn new_recordings_have_their_own_names_and_are_listed() {
        let project = tempfile::tempdir().unwrap();
        let project = project.path().display().to_string();
        assert!(recordings(Some(&project)).is_empty());
        let first = new_recording_path(Some(&project)).unwrap();
        std::fs::write(&first, b"x").unwrap();
        let second = new_recording_path(Some(&project)).unwrap();
        assert_ne!(first, second);
        std::fs::write(&second, b"xy").unwrap();
        std::fs::write(builds_dir(Some(&project)).join("notes.txt"), b"x").unwrap();
        let mut sizes: Vec<u64> = recordings(Some(&project)).iter().map(|r| r.bytes).collect();
        sizes.sort_unstable();
        assert_eq!(sizes, [1, 2]);
    }
}
