//! Pulsar's shared rendering-side engine pieces: the generic asset seams
//! (which component an asset becomes, who loads an asset kind, what a
//! changed file reloads), images (texture assets, cooking, residency in a
//! scene's texture store), cameras, movability and its motion gate, ground
//! material names, reflected lists and sublevel displays.
//!
//! No object kind's component lives here: every kind is its plugin's
//! (meshes: `meshes_component`, materials: `materials_component`, ...).
#![cfg_attr(not(test), warn(clippy::unwrap_used))]

pub mod asset_component;
pub mod asset_paths;
pub mod components;
#[cfg(feature = "gpu")]
pub mod cooked_texture;
pub mod device_memory;
#[cfg(feature = "gpu")]
pub mod image_files;
#[cfg(feature = "gpu")]
pub mod live_textures;
mod motion_gate;
pub mod skinning;
mod static_move_watch;
pub mod subsystems;
#[cfg(feature = "gpu")]
pub mod texture_assets;
#[cfg(not(feature = "gpu"))]
#[path = "texture_assets_none.rs"]
pub mod texture_assets;
#[cfg(feature = "gpu")]
pub mod texture_demand;
#[cfg(feature = "gpu")]
pub mod texture_detail;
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
pub use static_move_watch::StaticMoveWatch;

pub use asset_component::*;
pub use components::*;
