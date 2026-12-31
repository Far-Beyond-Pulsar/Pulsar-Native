//! Pulsar's textures: decoding image files, cooking, texture assets and their
//! residency in a scene's texture store, groups, streaming tiles, and the
//! reports on all of it.
//!
//! Its own crate so that a change to texture code does not rebuild what only
//! wants the basic component types of `helio_component`.

#![cfg_attr(test, expect(clippy::disallowed_methods))]
#![cfg_attr(not(test), warn(clippy::unwrap_used))]

/// The clock: `std::time`, except in a browser, where reading it panics.
pub(crate) mod clock {
    #[cfg(not(target_arch = "wasm32"))]
    pub use std::time::Instant;
    #[cfg(target_arch = "wasm32")]
    pub use web_time::Instant;
}

#[cfg(feature = "gpu")]
pub mod cooked_texture;
pub mod device_memory;
#[cfg(feature = "gpu")]
pub mod image_files;
#[cfg(feature = "gpu")]
pub mod live_textures;
#[cfg(feature = "gpu")]
pub mod shipped_textures;
#[cfg(feature = "gpu")]
pub mod texture_assets;
#[cfg(not(feature = "gpu"))]
#[path = "texture_assets_none.rs"]
pub mod texture_assets;
#[cfg(feature = "gpu")]
pub mod texture_demand;
#[cfg(feature = "gpu")]
pub mod texture_detail;
pub mod texture_failures;
#[cfg(feature = "gpu")]
pub mod texture_groups;
pub mod texture_options;
pub mod texture_policy;
#[cfg(feature = "gpu")]
pub mod texture_report;
#[cfg(feature = "gpu")]
pub mod texture_slots;
#[cfg(feature = "gpu")]
mod texture_tile_loader;
#[cfg(feature = "gpu")]
pub mod texture_tiles;
