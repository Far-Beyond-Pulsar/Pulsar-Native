//! Limits on what the engine keeps on disk.
//!
//! **The rule:** everything the engine generates has a declared limit. Each
//! folder it writes under a project's `.pulsar/` or its per-user app data is
//! listed with one in [`locations`], and `tests/disk_budget_gate.rs` fails on a
//! folder that is not. A [`Policy::Capped`] folder is trimmed to its [`Budget`]
//! by [`sweep_project`] and [`sweep_user`]; a log that grows while it is
//! written is a [`CappedLog`]. See `docs/public/docs/engine-dev/foundations/disk-usage.md`.

// Trims the engine's own generated folders on the local disk, in the per-user
// app data too, which is outside any project the virtual file system serves.
#![allow(clippy::disallowed_methods)]

mod capped_log;
mod limits;
mod locations;
#[cfg(test)]
mod tests;
mod usage;

pub use capped_log::CappedLog;
pub use limits::{budget, load_limits, set_limit, MAX_LIMIT, MIN_LIMIT};
pub use locations::{
    Location, Policy, PROJECT_LOCATIONS, PROJECT_REBUILDABLE, USER_LOCATIONS, USER_REBUILDABLE,
};
pub use usage::{clear, total_bytes, usage, Cleared, Limit, Usage};

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// What one folder may hold. The unit is an entry directly inside it: a file,
/// or a subfolder with everything under it. Entries are removed oldest first.
#[derive(Clone, Copy, Debug)]
pub struct Budget {
    pub max_bytes: u64,
    pub max_entries: usize,
    /// The newest entries, never removed however large they are.
    pub keep_newest: usize,
    /// An entry written more recently than this is never removed: another
    /// running editor may still be using it.
    pub min_idle: Duration,
}

/// What [`enforce`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trimmed {
    pub removed_entries: usize,
    pub removed_bytes: u64,
    pub kept_bytes: u64,
}

struct Entry {
    path: PathBuf,
    is_dir: bool,
    bytes: u64,
    modified: SystemTime,
}

/// The size of what is at `path` and when any of it was last written: for a
/// folder, the latest write to a file in it (its own time only when it has
/// none). Links are neither followed nor counted.
fn measure(path: &Path) -> (u64, SystemTime) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return (0, SystemTime::UNIX_EPOCH);
    };
    let own = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    if meta.is_symlink() {
        return (0, own);
    }
    if !meta.is_dir() {
        return (meta.len(), own);
    }
    let mut bytes = 0;
    let mut newest = None;
    for entry in fs::read_dir(path).into_iter().flatten().flatten() {
        let (child_bytes, child_modified) = measure(&entry.path());
        bytes += child_bytes;
        newest = newest.max(Some(child_modified));
    }
    (bytes, newest.unwrap_or(own))
}

/// The entries directly in `dir`, newest first.
fn entries(dir: &Path) -> Vec<Entry> {
    let mut found: Vec<Entry> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let kind = entry.file_type().ok()?;
            if kind.is_symlink() {
                return None;
            }
            let path = entry.path();
            let (bytes, modified) = measure(&path);
            Some(Entry {
                path,
                is_dir: kind.is_dir(),
                bytes,
                modified,
            })
        })
        .collect();
    found.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| b.path.cmp(&a.path))
    });
    found
}

/// Remove the oldest entries of `dir` until it fits `budget`. A missing folder
/// is empty. An entry that cannot be removed (a library still loaded) stays.
pub fn enforce(dir: &Path, budget: &Budget) -> Trimmed {
    let now = SystemTime::now();
    let mut trimmed = Trimmed::default();
    let mut kept_entries = 0;
    for (index, entry) in entries(dir).into_iter().enumerate() {
        let in_use = now
            .duration_since(entry.modified)
            .map_or(true, |idle| idle < budget.min_idle);
        let fits = kept_entries < budget.max_entries
            && trimmed.kept_bytes.saturating_add(entry.bytes) <= budget.max_bytes;
        let removed = !(index < budget.keep_newest || in_use || fits)
            && if entry.is_dir {
                fs::remove_dir_all(&entry.path).is_ok()
            } else {
                fs::remove_file(&entry.path).is_ok()
            };
        if removed {
            trimmed.removed_entries += 1;
            trimmed.removed_bytes += entry.bytes;
        } else {
            kept_entries += 1;
            trimmed.kept_bytes += entry.bytes;
        }
    }
    trimmed
}

/// Remove files named `*.tmp` under `dir` that nothing has written for `idle`:
/// what a crash or a killed process leaves of a write-then-rename.
pub fn remove_stale_temporaries(dir: &Path, idle: Duration) -> Trimmed {
    let mut trimmed = Trimmed::default();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            let below = remove_stale_temporaries(&path, idle);
            trimmed.removed_entries += below.removed_entries;
            trimmed.removed_bytes += below.removed_bytes;
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "tmp") {
            let (bytes, modified) = measure(&path);
            if modified.elapsed().is_ok_and(|age| age >= idle) && fs::remove_file(&path).is_ok() {
                trimmed.removed_entries += 1;
                trimmed.removed_bytes += bytes;
            }
        }
    }
    trimmed
}

const MIB: u64 = 1024 * 1024;

/// The two folders whose contents are declared in [`locations`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Root {
    /// `<project>/.pulsar/`.
    Project,
    /// The per-user app data folder.
    User,
}

impl Root {
    pub fn locations(self) -> &'static [Location] {
        match self {
            Self::Project => PROJECT_LOCATIONS,
            Self::User => USER_LOCATIONS,
        }
    }

    /// The locations the engine can make again, with what each holds.
    pub fn rebuildable(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Project => PROJECT_REBUILDABLE,
            Self::User => USER_REBUILDABLE,
        }
    }
}

fn sweep(dir: &Path, root: Root) {
    for location in root.locations() {
        let dir = dir.join(location.path);
        match location.policy {
            Policy::Capped(declared) => {
                // The limit the user chose, where there is one.
                let budget = budget(root, location.path).unwrap_or(declared);
                let trimmed = enforce(&dir, &budget);
                if trimmed.removed_entries > 0 {
                    tracing::info!(
                        "{}: removed {} old entries ({} MiB), {} MiB kept",
                        dir.display(),
                        trimmed.removed_entries,
                        trimmed.removed_bytes / MIB,
                        trimmed.kept_bytes / MIB
                    );
                }
            }
            Policy::UserData { warn_bytes } => {
                let (bytes, _) = measure(&dir);
                if bytes > warn_bytes {
                    tracing::warn!(
                        "{} holds {} MiB, over {} MiB. It is your data, so the engine does not \
                         delete it: remove what you no longer need",
                        dir.display(),
                        bytes / MIB,
                        warn_bytes / MIB
                    );
                }
            }
            Policy::PrunedByOwner { by, warn_bytes } => {
                let (bytes, _) = measure(&dir);
                if bytes > warn_bytes {
                    tracing::warn!(
                        "{} holds {} MiB, over {} MiB. Only superseded entries are removed ({by}): \
                         remove what you no longer need",
                        dir.display(),
                        bytes / MIB,
                        warn_bytes / MIB
                    );
                }
            }
            Policy::LimitedByOwner(_) | Policy::DoesNotAccumulate(_) => {}
        }
    }
}

/// Trim and check the generated folders of the project at `project_root`.
/// Reads whole folders: call off the UI and render threads.
pub fn sweep_project(project_root: &Path) {
    let generated = project_root.join(".pulsar");
    sweep(&generated, Root::Project);
    remove_stale_temporaries(&generated.join("cache"), Duration::from_secs(60 * 60));
}

/// Trim and check the generated folders of the per-user app data at `appdata`.
/// Reads whole folders: call off the UI and render threads.
pub fn sweep_user(appdata: &Path) {
    sweep(appdata, Root::User);
}
