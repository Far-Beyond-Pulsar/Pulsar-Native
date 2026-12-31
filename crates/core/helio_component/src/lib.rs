//! Pulsar's shared rendering-side engine pieces: the generic asset seams
//! (which component an asset becomes, who loads an asset kind, what a
//! changed file reloads), cameras, movability and its motion gate, ground
//! material names, reflected lists and sublevel displays.
//!
//! No object kind's component lives here: every kind is its plugin's
//! (meshes: `meshes_component`, materials: `materials_component`, ...).

#![cfg_attr(test, expect(clippy::disallowed_methods))]
#![cfg_attr(not(test), warn(clippy::unwrap_used))]

pub mod asset_component;
pub use pulsar_world_registry::builtin_asset_paths as asset_paths;
pub mod components;
mod motion_gate;
pub mod skinning;
mod static_move_watch;
pub mod subsystems;
#[cfg(feature = "gpu")]
mod texture_reload;

// The texture code is `helio_textures`. Its modules keep their old paths here
// while users move over: new code names `helio_textures`, and these go once
// nothing names them.
#[cfg(feature = "gpu")]
pub use helio_textures::{
    cooked_texture, image_files, live_textures, shipped_textures, texture_demand, texture_detail,
    texture_groups, texture_report, texture_slots, texture_tiles,
};
pub use helio_textures::{
    device_memory, texture_assets, texture_failures, texture_options, texture_policy,
};

pub use static_move_watch::StaticMoveWatch;

pub use asset_component::*;
pub use components::*;
