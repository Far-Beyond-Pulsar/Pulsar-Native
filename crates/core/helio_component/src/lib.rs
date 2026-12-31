//! Pulsar's shared rendering-side engine pieces: the generic asset seams
//! (which component an asset becomes, who loads an asset kind, what a
//! changed file reloads), cameras, movability and its motion gate, ground
//! material names, reflected lists and sublevel displays.
//!
//! Textures are their own crate, `helio_textures`.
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

pub use static_move_watch::StaticMoveWatch;

pub use asset_component::*;
pub use components::*;
