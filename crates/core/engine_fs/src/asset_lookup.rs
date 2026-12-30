//! The project file a stable asset id stands for, asked of the file index once.
//!
//! Components that name assets by id ask on every attach and write, on the
//! thread that writes the world. The answer is kept until the asset links
//! change ([`asset_link_generation`](crate::asset_link_generation)), and a
//! level's loader thread asks first ([`read_ahead`](crate::read_ahead)).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};

/// One indexed id.
struct Found {
    path: PathBuf,
    canonical: OnceLock<PathBuf>,
}

/// As of one [`asset_link_generation`](crate::asset_link_generation). `None`:
/// the index does not have the id.
#[derive(Default)]
struct Links {
    generation: u64,
    found: HashMap<(PathBuf, &'static str, String), Option<Arc<Found>>>,
}

static LINKS: LazyLock<Mutex<Links>> = LazyLock::new(Default::default);

fn find(root: &Path, kind: &'static str, id: &str) -> Option<Arc<Found>> {
    // Read before the index is asked: a change during the lookup moves it on.
    let generation = crate::asset_link_generation();
    let key = (root.to_path_buf(), kind, id.to_owned());
    {
        let mut links = LINKS.lock().unwrap_or_else(PoisonError::into_inner);
        if links.generation != generation {
            links.generation = generation;
            links.found.clear();
        }
        if let Some(found) = links.found.get(&key) {
            return found.clone();
        }
    }
    // `None` while no index answered, which is not kept.
    let answer = crate::open_project_file_index(root)
        .ok()
        .flatten()
        .and_then(|index| index.path_for_asset_id_kind(kind, id).ok());
    let found = answer.clone().flatten().map(|path| {
        Arc::new(Found {
            path: root.join(path),
            canonical: OnceLock::new(),
        })
    });
    if crate::first_unresolved(kind, id, found.is_some()) && found.is_none() {
        tracing::warn!(kind, id, "asset id is not indexed in this project");
    }
    if answer.is_some() {
        let mut links = LINKS.lock().unwrap_or_else(PoisonError::into_inner);
        if links.generation == generation {
            links.found.insert(key, found.clone());
        }
    }
    found
}

/// The file of the project at `root` that carries the id `id` of `kind`, as
/// `root` joined with its indexed path.
pub fn asset_path_for_id(root: &Path, kind: &'static str, id: &str) -> Option<PathBuf> {
    find(root, kind, id).map(|found| found.path.clone())
}

/// [`asset_path_for_id`] in its canonical spelling, or as it is while the file
/// cannot be reached (which is not kept).
pub fn asset_file_for_id(root: &Path, kind: &'static str, id: &str) -> Option<PathBuf> {
    let found = find(root, kind, id)?;
    if let Some(canonical) = found.canonical.get() {
        return Some(canonical.clone());
    }
    match crate::virtual_fs::canonicalize(&found.path) {
        Ok(canonical) => Some(found.canonical.get_or_init(|| canonical).clone()),
        Err(_) => Some(found.path.clone()),
    }
}
