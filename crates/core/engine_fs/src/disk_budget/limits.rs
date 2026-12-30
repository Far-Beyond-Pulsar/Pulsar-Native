//! Size limits the user chose in place of the declared ones. Only a capped
//! location the engine can rebuild takes one. They are kept in
//! `disk_limits.json` in the per-user app data folder, for every project.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::sync::{PoisonError, RwLock};

use serde::{Deserialize, Serialize};

use super::{Budget, Policy, Root};

const FILE: &str = "disk_limits.json";

/// The smallest and largest size limit a location takes.
pub const MIN_LIMIT: u64 = 16 * 1024 * 1024;
pub const MAX_LIMIT: u64 = 1024 * 1024 * 1024 * 1024;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Limits {
    project: BTreeMap<String, u64>,
    user: BTreeMap<String, u64>,
}

impl Limits {
    fn of(&self, root: Root) -> &BTreeMap<String, u64> {
        match root {
            Root::Project => &self.project,
            Root::User => &self.user,
        }
    }

    fn of_mut(&mut self, root: Root) -> &mut BTreeMap<String, u64> {
        match root {
            Root::Project => &mut self.project,
            Root::User => &mut self.user,
        }
    }
}

static CHOSEN: RwLock<Limits> = RwLock::new(Limits {
    project: BTreeMap::new(),
    user: BTreeMap::new(),
});

/// The file's limits; none when it is missing or cannot be read.
fn read(appdata: &Path) -> Limits {
    let Ok(text) = std::fs::read_to_string(appdata.join(FILE)) else {
        return Limits::default();
    };
    serde_json::from_str(&text).unwrap_or_else(|error| {
        tracing::warn!("{FILE} is not readable, the default disk limits apply: {error}");
        Limits::default()
    })
}

/// Take up the limits the user chose. Call before the first sweep.
pub fn load_limits(appdata: &Path) {
    *CHOSEN.write().unwrap_or_else(PoisonError::into_inner) = read(appdata);
}

/// The declared budget of the capped location `path`.
pub(super) fn declared(root: Root, path: &str) -> Option<Budget> {
    root.locations()
        .iter()
        .find_map(|location| match location.policy {
            Policy::Capped(budget) if location.path == path => Some(budget),
            _ => None,
        })
}

pub(super) fn editable(root: Root, path: &str) -> bool {
    declared(root, path).is_some() && root.rebuildable().iter().any(|(name, _)| *name == path)
}

/// The budget in force for the capped location `path`: the declared one, with
/// the user's size limit where one was chosen.
pub fn budget(root: Root, path: &str) -> Option<Budget> {
    let mut budget = declared(root, path)?;
    if editable(root, path) {
        let chosen = CHOSEN.read().unwrap_or_else(PoisonError::into_inner);
        if let Some(bytes) = chosen.of(root).get(path) {
            budget.max_bytes = (*bytes).clamp(MIN_LIMIT, MAX_LIMIT);
        }
    }
    Some(budget)
}

/// Keep `max_bytes` as the size limit of `path`, or go back to the declared
/// one with `None`. Nothing is deleted now: the next sweep applies it.
pub fn set_limit(appdata: &Path, root: Root, path: &str, max_bytes: Option<u64>) -> io::Result<()> {
    if !editable(root, path) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("the limit of `{path}` cannot be changed"),
        ));
    }
    let mut chosen = CHOSEN.write().unwrap_or_else(PoisonError::into_inner);
    // Read again, so what another running editor chose is not lost.
    let mut limits = read(appdata);
    match max_bytes {
        Some(bytes) => limits
            .of_mut(root)
            .insert(path.to_owned(), bytes.clamp(MIN_LIMIT, MAX_LIMIT)),
        None => limits.of_mut(root).remove(path),
    };
    std::fs::create_dir_all(appdata)?;
    let temporary = appdata.join(FILE).with_extension("tmp");
    std::fs::write(&temporary, serde_json::to_vec_pretty(&limits)?)?;
    std::fs::rename(&temporary, appdata.join(FILE))?;
    *chosen = limits;
    Ok(())
}
