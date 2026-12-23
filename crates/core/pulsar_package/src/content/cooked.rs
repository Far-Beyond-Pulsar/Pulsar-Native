//! What the dependency walk keeps of the assets it cooked.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::{is_render_graph, machine_path_in};
use crate::shipped::{AssetCook, AssetHashes, ShippedFile};

/// Every asset the dependency walk cooked.
#[derive(Debug, Default)]
pub(super) struct CookedAssets {
    /// By asset id.
    pub assets: BTreeMap<String, CookedAsset>,
    /// The files the last cook read. `None`: read them all.
    pub hashes: Option<AssetHashes>,
    /// How many assets were not read: the last cook's hash still holds.
    pub unread: usize,
}

#[derive(Debug)]
pub(super) struct CookedAsset {
    pub source: PathBuf,
    pub files: Vec<CookedFile>,
}

/// One file a cook handler made.
#[derive(Debug)]
pub(super) struct CookedFile {
    pub path: PathBuf,
    pub file: ShippedFile,
    /// The machine path it names, found while its bytes were there. Bytes
    /// still held are checked once they are as shipped.
    pub problem: Option<String>,
}

impl CookedFile {
    /// Bytes are let go when they can be had again: not a render graph's,
    /// which the cook still changes, nor text a handler wrote, which is small
    /// and the likeliest to come out different (the order of a map's keys).
    pub fn new(
        cook: &AssetCook,
        artifact: plugin_editor_api::file_types::CookedFile,
        project: &Path,
    ) -> Self {
        let plugin_editor_api::file_types::CookedFile { path, bytes } = artifact;
        let written = !cook.is_copy() && std::str::from_utf8(&bytes).is_ok();
        if written || is_render_graph(&path) {
            return Self {
                path,
                file: ShippedFile::held(bytes),
                problem: None,
            };
        }
        let text = path.to_string_lossy();
        let rel = pulsar_content::normalize_rel(&text).unwrap_or_else(|| text.into_owned());
        Self {
            problem: machine_path_in(&rel, &bytes, project),
            file: ShippedFile::cooked(cook, &path, &bytes),
            path,
        }
    }
}
