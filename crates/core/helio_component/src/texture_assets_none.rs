//! The texture assets of a build without a renderer: a component keeps the path
//! it was authored with, and the image is no reference of it, so the world never
//! reads, decodes or holds the file.

use pulsar_scenedb::{AssetView, handle_ledger::HandleId};

/// The image a component is bound to: never one here.
#[derive(Clone, Debug, Default)]
pub struct BoundTexture;

/// What a component does with a loaded image: nothing, as none is loaded.
pub fn bind_texture(_bound: &mut BoundTexture, _path: &str, _view: &AssetView, _what: &str) {}

/// The images a component references: none that need loading.
pub fn collect_texture(_path: &str, _out: &mut Vec<HandleId>) {}

/// The images a component reads as numbers: none that need loading.
pub fn collect_data_texture(_path: &str, _out: &mut Vec<HandleId>) {}
