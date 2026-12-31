//! `<project>/.pulsar/packages/<id>-<commit>/`: the files of each package,
//! never edited. A folder nothing locks and nobody holds is removed after a
//! change.

use std::collections::BTreeSet;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_fs::providers::try_lock_file;
use engine_fs::virtual_fs;

use crate::project::disk_error;
use crate::{refused, Result};

pub const STORE_DIR: &str = ".pulsar/packages";
const LEASES: &str = ".leases";
const LOCK: &str = ".lock";
pub(crate) const STAGING: &str = ".staging";

pub(crate) fn root(project: &Path) -> PathBuf {
    project.join(".pulsar").join("packages")
}

/// A cloned project could hold a link where the store goes, and writing there
/// would write wherever it leads.
pub(crate) fn check_no_links(project: &Path) -> Result<()> {
    let store = root(project);
    for path in [
        project.join(".pulsar"),
        store.join(LOCK),
        store.join(LEASES),
        store,
    ] {
        if virtual_fs::is_symlink(&path).unwrap_or(false) {
            return refused(format!("{} is a link, not a folder", path.display()));
        }
    }
    Ok(())
}

/// The files a change reads and writes again. Through a link, what another
/// file holds would be copied into the project.
pub(crate) fn check_written_files(project: &Path) -> Result<()> {
    for name in [
        pulsar_plugins::PROJECT_FILE,
        crate::lock::LOCK_FILE,
        ".gitignore",
    ] {
        let path = project.join(name);
        if virtual_fs::is_symlink(&path).unwrap_or(false) {
            return refused(format!("{} is a link, not a file", path.display()));
        }
    }
    Ok(())
}

/// One change to a project's packages at a time.
pub(crate) fn lock(project: &Path) -> Result<File> {
    let dir = root(project);
    virtual_fs::create_dir_all(&dir).map_err(|e| disk_error(&dir, e))?;
    let path = dir.join(LOCK);
    match try_lock_file(&path).map_err(|e| disk_error(&path, e))? {
        Some(file) => Ok(file),
        None => refused("another change to this project's packages is running"),
    }
}

/// Do `change`, which writes the project's `Pulsar.toml`, while no change to its
/// packages runs: that one writes the file too. Without a store of packages
/// none runs, and on a server or through a link none is allowed; the project
/// gets no store for this.
pub fn while_packages_rest<T>(project: &Path, change: impl FnOnce() -> T) -> Result<T> {
    let can_run = !virtual_fs::is_remote()
        && check_no_links(project).is_ok()
        && virtual_fs::exists(&root(project)).unwrap_or(false);
    let _held = can_run.then(|| lock(project)).transpose()?;
    Ok(change())
}

/// Remove a store this change made and left nothing in.
pub(crate) fn remove_if_unused(project: &Path) {
    let dir = root(project);
    // Not while another change holds it.
    let Ok(Some(lock)) = try_lock_file(&dir.join(LOCK)) else {
        return;
    };
    let only_lock =
        virtual_fs::list_dir(&dir).is_ok_and(|entries| entries.iter().all(|e| e.name == LOCK));
    drop(lock);
    if only_lock {
        let _ = virtual_fs::delete_path(&dir);
    }
}

/// Every file below `dir`, `/` separated, with its size and when it was
/// written. A link is refused.
pub(crate) fn files(dir: &Path, most: usize) -> Result<Vec<(String, u64, Option<u64>)>> {
    // The disk as it is: the mounts leave a writable package's content out of
    // listings of the project.
    let disk = virtual_fs::base_provider();
    let mut found = Vec::new();
    let mut folders = vec![String::new()];
    let mut seen = 0usize;
    while let Some(prefix) = folders.pop() {
        let folder = prefix
            .split('/')
            .filter(|p| !p.is_empty())
            .fold(dir.to_path_buf(), |path, part| path.join(part));
        for entry in disk.list_dir(&folder).map_err(|e| disk_error(&folder, e))? {
            seen += 1;
            if seen > most.saturating_mul(2) {
                return refused(format!("{} holds too many files", dir.display()));
            }
            let path = folder.join(&entry.name);
            if virtual_fs::is_symlink(&path).map_err(|e| disk_error(&path, e))? {
                return refused(format!("{} is a link", path.display()));
            }
            let relative = format!("{prefix}{}", entry.name);
            if entry.is_dir {
                folders.push(format!("{relative}/"));
            } else {
                found.push((relative, entry.size, entry.modified));
            }
        }
    }
    Ok(found)
}

/// Held while a package's folders are in use (mounted), so that another editor
/// changing the project's packages does not remove them.
#[derive(Debug)]
pub struct Lease {
    held: Vec<(File, PathBuf)>,
}

impl Lease {
    pub(crate) fn take(project: &Path, folders: &[String]) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // A project that shows nothing gets no folder written into it.
        if folders.is_empty() {
            return Ok(Self { held: Vec::new() });
        }
        let dir = root(project).join(LEASES);
        virtual_fs::create_dir_all(&dir).map_err(|e| disk_error(&dir, e))?;
        let mut held = Vec::new();
        for folder in folders {
            let number = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!("{folder}~{}-{number}", std::process::id()));
            if let Some(file) = try_lock_file(&path).map_err(|e| disk_error(&path, e))? {
                held.push((file, path));
            }
        }
        Ok(Self { held })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        for (file, path) in self.held.drain(..) {
            drop(file);
            let _ = virtual_fs::delete_path(&path);
        }
    }
}

/// The folder a lease file is for: `<folder>~<process>-<number>`.
fn lease_of(name: &str) -> Option<&str> {
    let (folder, holder) = name.rsplit_once('~')?;
    let (process, number) = holder.split_once('-')?;
    [process, number]
        .iter()
        .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .then_some(folder)
}

/// The folders some process holds. Leases left by a process that died are
/// removed.
fn leased(project: &Path) -> BTreeSet<String> {
    let dir = root(project).join(LEASES);
    let mut held = BTreeSet::new();
    for entry in virtual_fs::list_dir(&dir).unwrap_or_default() {
        // Only what `Lease::take` names is touched: a cloned project may have
        // put other files here.
        if entry.is_dir || lease_of(&entry.name).is_none() {
            continue;
        }
        let path = dir.join(&entry.name);
        // Opening a link would make the file it names.
        if virtual_fs::is_symlink(&path).unwrap_or(true) {
            continue;
        }
        match try_lock_file(&path) {
            Ok(Some(file)) => {
                drop(file);
                let _ = virtual_fs::delete_path(&path);
            }
            _ => {
                if let Some(folder) = lease_of(&entry.name) {
                    held.insert(folder.to_owned());
                }
            }
        }
    }
    held
}

/// Remove what `keep` does not name and nobody holds, and what an interrupted
/// change left. Only call while holding [`lock`].
pub(crate) fn collect(project: &Path, keep: &BTreeSet<String>) {
    let dir = root(project);
    let held = leased(project);
    for entry in virtual_fs::list_dir(&dir).unwrap_or_default() {
        let staging = entry.name.starts_with(STAGING);
        let unused = !entry.name.starts_with('.')
            && !keep.contains(&entry.name)
            && !held.contains(&entry.name);
        if entry.is_dir && (staging || unused) {
            let path = dir.join(&entry.name);
            if let Err(error) = virtual_fs::delete_path(&path) {
                tracing::warn!("{} was not removed: {error:#}", path.display());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_project_file_is_not_written_while_packages_change() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(while_packages_rest(temp.path(), || 1).unwrap(), 1);
        assert_eq!(
            virtual_fs::exists(&temp.path().join(".pulsar")).ok(),
            Some(false),
            "no store is made"
        );

        let running = lock(temp.path()).unwrap();
        let mut is_written = false;
        assert!(while_packages_rest(temp.path(), || is_written = true).is_err());
        assert!(!is_written);
        drop(running);
        while_packages_rest(temp.path(), || is_written = true).unwrap();
        assert!(is_written);
    }
}
