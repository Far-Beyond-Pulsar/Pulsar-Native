//! Pre-built folder-tree store.
//!
//! The loading-screen background thread calls [`store_preloaded_tree`] with the
//! result of [`crate::drawer::FolderNode::from_path`] so that
//! [`crate::FileManagerDrawer`] can take it in its constructor with zero disk I/O.
//!
//! The store is a write-once / take-once latch: after the first `take`, it
//! returns `None` forever so subsequent opens (e.g. project-switcher) fall
//! back to the synchronous path.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::utils::fs_metadata::{self, Metadata};
use crate::utils::FolderNode;

static PRELOADED_METADATA: Mutex<Option<(PathBuf, Metadata)>> = Mutex::new(None);

/// Read the folder colours of the project at `root` for the drawer about to
/// open it. Called from the loading-screen thread.
pub fn preload_folder_metadata(root: &Path) {
    let metadata = fs_metadata::read(root);
    if let Ok(mut g) = PRELOADED_METADATA.lock() {
        *g = Some((root.to_path_buf(), metadata));
    }
}

/// The preloaded colours of `root`, once.
pub(crate) fn take_preloaded_metadata(root: &Path) -> Option<Metadata> {
    let mut g = PRELOADED_METADATA.lock().ok()?;
    if g.as_ref().is_some_and(|(of, _)| of == root) {
        g.take().map(|(_, metadata)| metadata)
    } else {
        None
    }
}

static PRELOADED_TREE: Mutex<Option<FolderNode>> = Mutex::new(None);

/// Store a pre-built folder tree.  Called from the loading-screen thread.
pub fn store_preloaded_tree(tree: Option<FolderNode>) {
    if let Ok(mut g) = PRELOADED_TREE.lock() {
        *g = tree;
    }
}

/// Drain the pre-built folder tree.  Returns `None` if never populated or
/// already taken.  Called once from [`crate::FileManagerDrawer::new`].
pub fn take_preloaded_tree() -> Option<FolderNode> {
    PRELOADED_TREE.lock().ok()?.take()
}
