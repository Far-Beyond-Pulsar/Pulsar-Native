//! Asset Loading and Embedding
//!
//! This module provides embedded asset loading using `rust-embed`.
//! Assets are embedded into the binary at compile time for easy distribution.
//!
//! ## Embedded Assets
//!
//! - **Icons**: SVG files from WGPUI-Component `assets/icons/**/*.svg`
//! - **Fonts**: TrueType fonts in `assets/fonts/**/*.ttf`
//! - **Meshes**: All files in `assets/meshes/**`
//!
//! Icons are loaded from the WGPUI-Component crate, while other assets come from the engine.
//!
//! Pictures and sounds are not embedded here: the few the editor uses are
//! built in by the crate that shows or plays them (`include_bytes!`).
//!
//! ## Usage
//!
//! ```rust,ignore
//! use crate::assets::Assets;
//!
//! // Assets automatically delegates to the correct source
//! // Icons come from ui::assets::Assets
//! // Everything else comes from engine EngineAssets
//! if let Some(icon) = Assets::get("icons/folder.svg") {
//!     // Use icon data
//! }
//! ```
//!
//! ## Implementation
//!
//! Uses the `rust-embed` crate to embed assets at compile time.
//! Implements the GPUI `AssetSource` trait for integration with the UI framework.

use anyhow::anyhow;
use gpui::{AssetSource, Result, SharedString};
use rust_embed::{EmbeddedFile, RustEmbed};
use std::borrow::Cow;

// In a debug build RustEmbed's generated code reads the engine's own
// `assets/` folder from disk: the engine's install, not a project.
#[expect(clippy::disallowed_methods)]
mod engine_assets {
    use rust_embed::RustEmbed;

    #[derive(RustEmbed)]
    #[folder = "$CARGO_MANIFEST_DIR/../../../assets"]
    #[include = "fonts/**/*.ttf"]
    #[include = "meshes/**"]
    #[include = "default.level"]
    pub struct EngineAssets;
}
pub use engine_assets::EngineAssets;

/// Combined asset source that delegates to UI assets for icons and engine assets for everything else
pub struct CombinedAssets;

impl CombinedAssets {
    /// Get a single asset by path (RustEmbed-compatible method)
    pub fn get(path: &str) -> Option<EmbeddedFile> {
        if path.starts_with("icons/") {
            <ui::assets::Assets as RustEmbed>::get(path)
        } else {
            <EngineAssets as RustEmbed>::get(path)
        }
    }

    /// Iterate over all assets (RustEmbed-compatible method)
    pub fn iter() -> impl Iterator<Item = Cow<'static, str>> {
        // Combine iterators from both sources
        <ui::assets::Assets as RustEmbed>::iter()
            .filter(|p| p.starts_with("icons/"))
            .chain(<EngineAssets as RustEmbed>::iter())
    }
}

impl AssetSource for CombinedAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path.is_empty() {
            return Ok(None);
        }

        Self::get(path)
            .map(|f| Some(f.data))
            .ok_or_else(|| anyhow!("could not find asset at path \"{path}\""))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(Self::iter()
            .filter_map(|p| p.starts_with(path).then(|| p.into()))
            .collect())
    }
}

// Re-export for backward compatibility
pub use CombinedAssets as Assets;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_path_the_engine_asks_for_is_embedded() {
        for path in [crate::startup::MONO_FONT, "default.level"] {
            assert!(Assets::get(path).is_some(), "{path} is not embedded");
        }
        let has = |folder: &str| Assets::iter().any(|path| path.starts_with(folder));
        assert!(has("meshes/"), "new projects copy the built-in meshes");
        assert!(has("icons/"), "the editor draws its icons from here");
    }

    #[test]
    fn pictures_and_sounds_are_not_embedded_twice() {
        let extra: Vec<_> = <EngineAssets as RustEmbed>::iter()
            .filter(|path| path.starts_with("images/") || path.starts_with("sound/"))
            .collect();
        assert!(extra.is_empty(), "{extra:?}");
    }
}
