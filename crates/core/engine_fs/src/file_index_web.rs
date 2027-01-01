//! The project file index on the web. The index is SQLite on a local disk,
//! and a browser has neither: no project ever has an index, so
//! [`open_project_file_index`] answers `Ok(None)` and callers use the virtual
//! file system's own listing. Same API as `file_index.rs`; a
//! [`ProjectFileIndex`] cannot be made.

#[path = "file_index/classify.rs"]
mod classify;
#[path = "file_index/types.rs"]
mod types;

pub use classify::{is_unindexed_path, FileTypeClassifier};
pub use types::{AssetDep, AssetDependent, FileIndexQuery, FileIndexSort, IndexedFile};

use anyhow::Result;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::events::{FsChangeKind, FsEventSource};
use crate::providers::ManifestEntry;

/// Never made on the web.
#[derive(Debug)]
pub struct ProjectFileIndex {
    never: Infallible,
}

impl ProjectFileIndex {
    pub fn open(_project_root: impl Into<PathBuf>) -> Result<Self> {
        anyhow::bail!("a web build has no project file index")
    }

    pub fn project_root(&self) -> &Path {
        match self.never {}
    }

    pub fn database_path(&self) -> PathBuf {
        match self.never {}
    }

    pub fn remove_path(&self, _path: &Path) -> Result<()> {
        match self.never {}
    }

    pub fn holds_same_content(&self, _indexed: &Path, _on_disk: &Path) -> bool {
        false
    }

    pub fn move_path(&self, _from: &Path, _to: &Path) -> Result<()> {
        match self.never {}
    }

    pub(crate) fn follow_move(&self, _from: &Path, _to: &Path) -> Result<()> {
        match self.never {}
    }

    pub fn refresh_path(&self, _path: &Path) -> Result<()> {
        match self.never {}
    }

    pub(crate) fn refresh_if_there(&self, _path: &Path) -> Result<()> {
        match self.never {}
    }

    pub fn reconcile(&self, _manifest: &[ManifestEntry]) -> Result<()> {
        match self.never {}
    }

    pub fn query(&self, _query: &FileIndexQuery) -> Result<Vec<IndexedFile>> {
        match self.never {}
    }

    pub(crate) fn adopt_synced(&self, _files: &[PathBuf]) {}

    pub fn record_asset_id(&self, _id: &str, _path: &Path) -> Result<()> {
        match self.never {}
    }

    pub fn record_typed_asset_id(&self, _kind: &str, _id: &str, _path: &Path) -> Result<()> {
        match self.never {}
    }

    pub fn ensure_typed_asset_id(&self, _kind: &str, _path: &Path) -> Result<String> {
        match self.never {}
    }

    pub fn clear_asset_ids(&self, _path: &Path) -> Result<()> {
        match self.never {}
    }

    pub fn clear_asset_id(&self, _path: &Path) -> Result<()> {
        match self.never {}
    }

    pub fn paths_for_asset_id(&self, _id: &str) -> Result<Vec<PathBuf>> {
        match self.never {}
    }

    pub fn path_for_asset_id_kind(&self, _kind: &str, _id: &str) -> Result<Option<PathBuf>> {
        match self.never {}
    }

    pub fn paths_for_asset_ids_kind<'a>(
        &self,
        _kind: &str,
        _ids: impl IntoIterator<Item = &'a str>,
    ) -> Result<BTreeMap<String, PathBuf>> {
        match self.never {}
    }

    pub fn paths_for_asset_id_kind(&self, _kind: &str, _id: &str) -> Result<Vec<PathBuf>> {
        match self.never {}
    }

    pub fn assets_of_kind(&self, _kind: &str) -> Result<Vec<(String, PathBuf)>> {
        match self.never {}
    }

    pub fn all_asset_ids(&self) -> Result<Vec<(String, String, PathBuf)>> {
        match self.never {}
    }

    pub fn asset_ids_for_path(&self, _path: &Path) -> Result<Vec<String>> {
        match self.never {}
    }

    pub fn asset_ids_for_path_kind(&self, _path: &Path, _kind: &str) -> Result<Vec<String>> {
        match self.never {}
    }

    pub fn replace_asset_deps(
        &self,
        _path: &Path,
        _source_kind: &str,
        _source_id: &str,
        _deps: &[AssetDep],
    ) -> Result<()> {
        match self.never {}
    }

    pub fn clear_asset_deps(&self, _path: &Path) -> Result<()> {
        match self.never {}
    }

    pub fn asset_deps_of(&self, _source_kind: &str, _source_id: &str) -> Result<Vec<AssetDep>> {
        match self.never {}
    }

    pub fn asset_used_by(
        &self,
        _target_kind: &str,
        _target_id: &str,
    ) -> Result<Vec<AssetDependent>> {
        match self.never {}
    }
}

pub fn open_project_file_index(_project_root: &Path) -> Result<Option<Arc<ProjectFileIndex>>> {
    Ok(None)
}

pub fn project_file_index_for_path(_path: &Path) -> Option<Arc<ProjectFileIndex>> {
    None
}

pub fn update_open_project_file_indexes(
    _path: &Path,
    _kind: &FsChangeKind,
    _source: &FsEventSource,
) {
}

pub fn move_open_project_file_indexes(_from: &Path, _to: &Path, _source: &FsEventSource) {}

/// The durable id table's path, project-relative; see `file_index/asset_ids.rs`.
pub const ASSET_ID_MANIFEST: &str = ".pulsar/asset_ids.json";

/// Only the cook writes the id table, and a browser never cooks.
pub fn asset_id_manifest<'a>(
    _entries: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>,
) -> Vec<u8> {
    Vec::new()
}

/// No index, so no link ever changes.
pub fn asset_link_generation() -> u64 {
    0
}

/// No index, so an unresolved link says nothing about the project's files.
pub fn first_unresolved(_kind: &str, _id: &str, _resolved: bool) -> bool {
    false
}
