//! Actions, file system metadata, git integration, drag and drop, import scanning and the
//! file operations of the file manager.

pub mod actions;
pub(crate) mod asset_switches;
pub(crate) mod auto_import;
pub(crate) mod drag_drop;
pub(crate) mod export;
pub mod fs_metadata;
pub mod git_integration;
pub mod helpers;
pub(crate) mod history;
pub(crate) mod import_scan;
pub(crate) mod import_state;
pub(crate) mod moves;
pub(crate) mod open_tabs;
pub mod operations;
pub(crate) mod project_files;
pub(crate) mod references;
mod rename;
pub(crate) mod shown_items;
pub(crate) mod state;
pub mod sync_badge;
mod thumbnails;
pub(crate) mod trash;
pub mod tree;
pub(crate) mod tree_listings;
pub mod types;

pub use actions::*;
pub use drag_drop::*;
pub use helpers::*;
pub use project_files::free_name_in;
pub use rename::*;
pub use tree::FolderNode;
pub use types::*;

use std::path::{Path, PathBuf};

pub fn cloud_join(base: &Path, component: &str) -> PathBuf {
    if engine_fs::is_cloud_path(base) {
        let s = base.to_string_lossy().replace('\\', "/");
        PathBuf::from(format!("{}/{}", s.trim_end_matches('/'), component))
    } else {
        base.join(component)
    }
}
