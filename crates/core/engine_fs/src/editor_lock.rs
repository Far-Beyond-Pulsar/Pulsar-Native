//! Notices that another editor process has the same project open, so the editor
//! can say that the saves of one can replace what the other saved. Nothing is
//! kept from anyone.
//!
//! The first window of a project in this process takes an OS lock on
//! `.pulsar/editor.lock`, and the last one to close releases it. The system
//! releases it too when the process ends, so a crash leaves no false warning.
//! That the file is there means nothing.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::providers::{try_lock_file, FsProvider as _, LocalFsProvider};
use crate::virtual_fs;

/// The projects the windows of this process have open.
static PROJECTS: Mutex<BTreeMap<PathBuf, Project>> = Mutex::new(BTreeMap::new());

struct Project {
    claims: usize,
    lock: Lock,
}

enum Lock {
    /// Ours while the file is open.
    Held(#[expect(dead_code, reason = "held for its lock")] File),
    /// Another process has it.
    Elsewhere,
    /// No lock can be made here (a read-only folder, a project that is not on
    /// this disk).
    Unavailable,
}

/// One window's share of this process's hold on a project.
pub struct EditorClaim {
    project: PathBuf,
    warn: bool,
}

impl EditorClaim {
    /// Count one window of `project`. Touches the disk: not on the UI thread.
    pub fn take(project: &Path) -> Self {
        let local = !virtual_fs::is_cloud_path(project) && !virtual_fs::is_remote();
        // However the way to it is written, it is one project.
        let real = local
            .then(|| virtual_fs::canonicalize(project).ok())
            .flatten()
            .unwrap_or_else(|| project.to_path_buf());
        let mut projects = projects();
        let mut warn = false;
        let entry = projects.entry(real.clone()).or_insert_with(|| {
            let lock = if local {
                lock(&real)
            } else {
                Lock::Unavailable
            };
            warn = matches!(lock, Lock::Elsewhere);
            Project { claims: 0, lock }
        });
        entry.claims += 1;
        Self {
            project: real,
            warn,
        }
    }

    /// Whether to tell the person: another process had the project when this
    /// one opened it. A further window of it here does not say so again.
    pub fn warn(&self) -> bool {
        self.warn
    }

    /// Whether another process has the lock, so that [`Self::retry`] is worth
    /// calling: that process may close while this one stays open, and a third
    /// one must then still find the project taken.
    pub fn is_waiting(&self) -> bool {
        matches!(
            projects().get(&self.project),
            Some(Project {
                lock: Lock::Elsewhere,
                ..
            })
        )
    }

    /// Take the lock if the other process has let go. Touches the disk.
    pub fn retry(&self) {
        if let Some(entry) = projects().get_mut(&self.project) {
            if matches!(entry.lock, Lock::Elsewhere) {
                entry.lock = lock(&self.project);
            }
        }
    }
}

impl Drop for EditorClaim {
    fn drop(&mut self) {
        let mut projects = projects();
        if let Some(entry) = projects.get_mut(&self.project) {
            entry.claims -= 1;
            if entry.claims == 0 {
                projects.remove(&self.project);
            }
        }
    }
}

fn projects() -> MutexGuard<'static, BTreeMap<PathBuf, Project>> {
    PROJECTS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn file_of(project: &Path) -> PathBuf {
    project.join(".pulsar").join("editor.lock")
}

fn lock(project: &Path) -> Lock {
    let file = file_of(project);
    // Not `create_dir_all`: a project that is not there is not made.
    let folder = project.join(".pulsar");
    if virtual_fs::is_dir(project) && !virtual_fs::is_dir(&folder) {
        if let Err(error) = LocalFsProvider::new().create_dir_all(&folder) {
            tracing::debug!("No folder for the editor's lock: {error:#}");
        }
    }
    match try_lock_file(&file) {
        Ok(Some(file)) => Lock::Held(file),
        Ok(None) => Lock::Elsewhere,
        Err(error) => {
            tracing::warn!(
                "Cannot tell whether another editor has this project open: {}: {error}",
                file.display()
            );
            Lock::Unavailable
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What another process sees: whether it gets the lock.
    fn free(project: &Path) -> bool {
        try_lock_file(&file_of(project)).unwrap().is_some()
    }

    #[test]
    fn the_lock_is_held_until_the_last_window_closes() {
        let project = tempfile::tempdir().unwrap();
        let first = EditorClaim::take(project.path());
        let second = EditorClaim::take(&project.path().join("."));
        assert!(!first.warn() && !second.warn() && !second.is_waiting());
        drop(first);
        assert!(!free(project.path()));
        drop(second);
        assert!(free(project.path()));
        // The file stays behind and says nothing.
        assert!(!EditorClaim::take(project.path()).warn());
    }

    #[test]
    fn another_holder_is_noticed_once_and_followed() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir(project.path().join(".pulsar")).unwrap();
        // A second handle on the file locks against the first as a second
        // process does.
        let other = try_lock_file(&file_of(project.path())).unwrap().unwrap();
        let first = EditorClaim::take(project.path());
        let second = EditorClaim::take(project.path());
        assert!(first.warn() && !second.warn() && second.is_waiting());
        first.retry();
        assert!(first.is_waiting());
        drop(other);
        first.retry();
        assert!(!second.is_waiting());
        assert!(!free(project.path()));
        drop((first, second));
        assert!(free(project.path()));
    }

    #[test]
    fn without_a_lock_the_project_still_opens() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("gone");
        let claim = EditorClaim::take(&project);
        assert!(!claim.warn() && !claim.is_waiting());
        assert!(!project.exists());
    }
}
