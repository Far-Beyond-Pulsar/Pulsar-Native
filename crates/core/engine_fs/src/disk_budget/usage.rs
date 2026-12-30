//! What each declared location holds now, and clearing the ones the engine can
//! rebuild. Reads whole folders: call off the UI and render threads.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{enforce, limits, measure, Budget, Policy, Root};

/// A file of `cache/` written more recently than this stays when it is cleared:
/// a running editor may be writing it.
const CACHE_IDLE: Duration = Duration::from_secs(60 * 60);

/// What limits a location.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    /// The sweep removes the oldest entries above this.
    Trimmed { max_bytes: u64, max_entries: usize },
    /// The user's data: nothing is removed, with a warning above this.
    WarnAbove(u64),
    /// The code that writes it keeps it in bounds.
    KeptByOwner,
    /// Settings and records rewritten in place.
    DoesNotGrow,
}

/// One declared location.
#[derive(Clone, Debug)]
pub struct Usage {
    /// Its path below the root, as declared.
    pub path: &'static str,
    /// Where it is on this machine.
    pub dir: PathBuf,
    pub exists: bool,
    pub bytes: u64,
    pub limit: Limit,
    /// What it holds, for a location the engine can rebuild: only those can be
    /// cleared.
    pub rebuildable: Option<&'static str>,
    /// The size limit of a location whose limit the user may change, as
    /// declared.
    pub default_max_bytes: Option<u64>,
}

/// Every declared location of `root`, whose folder is `base` (a project's
/// `.pulsar/`, or the app data folder).
pub fn usage(root: Root, base: &Path) -> Vec<Usage> {
    let mut seen = BTreeSet::new();
    root.locations()
        .iter()
        .filter(|location| seen.insert(location.path))
        .map(|location| {
            let dir = base.join(location.path);
            let exists = fs::symlink_metadata(&dir).is_ok();
            let limit = match location.policy {
                Policy::Capped(declared) => {
                    let budget = limits::budget(root, location.path).unwrap_or(declared);
                    Limit::Trimmed {
                        max_bytes: budget.max_bytes,
                        max_entries: budget.max_entries,
                    }
                }
                Policy::UserData { warn_bytes } => Limit::WarnAbove(warn_bytes),
                Policy::PrunedByOwner { warn_bytes, .. } => Limit::WarnAbove(warn_bytes),
                Policy::LimitedByOwner(_) => Limit::KeptByOwner,
                Policy::DoesNotAccumulate(_) => Limit::DoesNotGrow,
            };
            Usage {
                path: location.path,
                bytes: measure(&dir).0,
                dir,
                exists,
                limit,
                rebuildable: root
                    .rebuildable()
                    .iter()
                    .find_map(|(path, about)| (*path == location.path).then_some(*about)),
                default_max_bytes: limits::editable(root, location.path)
                    .then(|| limits::declared(root, location.path))
                    .flatten()
                    .map(|budget| budget.max_bytes),
            }
        })
        .collect()
}

/// The size of everything in `usage`, counting a location listed inside
/// another one once.
pub fn total_bytes(usage: &[Usage]) -> u64 {
    usage
        .iter()
        .filter(|entry| {
            !usage.iter().any(|outer| {
                outer.path != entry.path && Path::new(entry.path).starts_with(outer.path)
            })
        })
        .fold(0, |sum, entry| sum.saturating_add(entry.bytes))
}

/// What [`clear`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cleared {
    pub removed_bytes: u64,
    /// What stayed: in use, written too recently, or the file index.
    pub kept_bytes: u64,
}

/// Empty the rebuildable location `path` below `base`. What may be in use (the
/// newest entries a budget keeps, anything just written, the open file index)
/// stays. Any other location is refused.
pub fn clear(root: Root, base: &Path, path: &str) -> io::Result<Cleared> {
    let refuse = |why: String| io::Error::new(io::ErrorKind::InvalidInput, why);
    if !root.rebuildable().iter().any(|(name, _)| *name == path) {
        return Err(refuse(format!(
            "`{path}` holds data that cannot be rebuilt"
        )));
    }
    // A link could lead anywhere, out of the generated folders.
    let mut dir = base.to_path_buf();
    for part in std::iter::once(None).chain(Path::new(path).components().map(Some)) {
        if let Some(part) = part {
            dir.push(part);
        }
        match fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_symlink() => {
                return Err(refuse(format!("{} is a link", dir.display())));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Cleared::default()),
            Err(error) => return Err(error),
        }
    }
    let before = measure(&dir).0;
    match limits::declared(root, path) {
        Some(budget) => {
            enforce(
                &dir,
                &Budget {
                    max_bytes: 0,
                    max_entries: 0,
                    ..budget
                },
            );
        }
        // The project's `cache/`, which its writers limit themselves.
        None => {
            let _guard = crate::project_temp::lock();
            clear_cache(&dir);
        }
    }
    let kept_bytes = measure(&dir).0;
    Ok(Cleared {
        removed_bytes: before.saturating_sub(kept_bytes),
        kept_bytes,
    })
}

/// Remove the idle files under `dir`, but not the open file index. Links are
/// not followed, and a file that cannot be removed stays.
fn clear_cache(dir: &Path) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            clear_cache(&path);
        } else if kind.is_file() {
            let index = entry.file_name().to_string_lossy().starts_with("files.db");
            let idle = measure(&path)
                .1
                .elapsed()
                .is_ok_and(|age| age >= CACHE_IDLE);
            if !index && idle {
                // Counted as kept by the measure that follows.
                let _ = fs::remove_file(&path);
            }
        }
    }
}
