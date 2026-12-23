//! The notification that asset links changed: which project file carries which
//! stable asset id.
//!
//! Whatever resolves a link (an id to a file) keeps the answer and resolves it
//! again only when this count moves, so nothing asks the index on a write path.
//! A counter rather than a callback: the index changes on watcher and worker
//! threads, some while a caller holds the scene lock, so whoever owns a world
//! reads the count (one atomic load) and relinks under its own lock.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Counts the changes to the asset links of every project index: an id
/// recorded, moved or removed, and an index opening. Equal counts mean every
/// link resolves as it did; 0 until the first change.
pub fn asset_link_generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// Report a change, after it is committed.
pub(super) fn asset_links_changed() {
    GENERATION.fetch_add(1, Ordering::Release);
}

/// The `(kind, id)` links reported as resolving to no file.
static UNRESOLVED: std::sync::LazyLock<parking_lot::Mutex<HashSet<(String, String)>>> =
    std::sync::LazyLock::new(Default::default);

/// The most links held as reported; a project with more broken ones reports
/// them again.
const UNRESOLVED_LIMIT: usize = 4096;

/// Note how a lookup of `id` of `kind` went, and say whether to report it:
/// true for the first miss since it last resolved, so a broken link is logged
/// once however often it is looked up.
pub fn first_unresolved(kind: &str, id: &str, resolved: bool) -> bool {
    let key = (kind.to_owned(), id.to_owned());
    let mut unresolved = UNRESOLVED.lock();
    if resolved {
        unresolved.remove(&key);
        return false;
    }
    if unresolved.len() >= UNRESOLVED_LIMIT {
        unresolved.clear();
    }
    unresolved.insert(key)
}
