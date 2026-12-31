//! The installed plugins: every plugin under `plugins/vendor` that
//! describes itself (`pulsar-plugin.toml`), as one crate to link. Each
//! plugin is reached through its root crate only, the one place it
//! registers what it contributes.
//!
//! - The editor links it with `editor`: every root with its `editor`
//!   feature (the roots' editor registrations), and the editor tools. An
//!   editor serves every project, so it has every installed plugin, and the
//!   project it opens enables some of them
//!   (`pulsar_plugins::activate_project`).
//! - A game built for a project links only that project's enabled roots,
//!   without `editor` (`pulsar_project`),
//!   not this.
//! - Tests that need every plugin (a game with all of them) link it without
//!   `editor`.
//!
//! No host names a plugin: what is here is generated from the descriptors
//! (`tests/installed_set.rs` checks it). Each root is re-exported, which
//! also links it, so its registrations are present.

// BEGIN installed plugins: generated from plugins/vendor/*/pulsar-plugin.toml
// by `UPDATE_INSTALLED_PLUGINS=1 cargo test -p installed_plugins --test plugin_contracts installed_set::`.
#[cfg(feature = "editor")]
pub use ai_plugin;
#[cfg(feature = "editor")]
pub use asset_viewer_plugin;
pub use audio_plugin;
pub use bake_plugin;
#[cfg(feature = "editor")]
pub use blueprint_editor_plugin;
pub use cables_plugin;
pub use camera_rigs_plugin;
pub use character_plugin;
pub use decals_plugin;
pub use default_pipelines_plugin;
#[cfg(feature = "editor")]
pub use editor_table_plugin;
#[cfg(feature = "editor")]
pub use editor_terminal;
pub use fluids_plugin;
pub use fog_plugin;
pub use foliage_plugin;
pub use gameplay_plugin;
pub use geometry_plugin;
pub use gi_plugin;
pub use input_plugin;
pub use join_codes_plugin;
pub use lens_plugin;
pub use light2d_plugin;
pub use lights_plugin;
pub use loose_ground_plugin;
pub use materials_plugin;
pub use meshes_plugin;
#[cfg(feature = "editor")]
pub use mocap_plugin;
pub use neural_fluids_plugin;
pub use npcs_plugin;
pub use particles_plugin;
pub use physics2d_plugin;
pub use physics_plugin;
#[cfg(feature = "editor")]
pub use plant_species_plugin;
#[cfg(feature = "editor")]
pub use platform_android_plugin;
#[cfg(feature = "editor")]
pub use platform_ios_plugin;
#[cfg(feature = "editor")]
pub use platform_linux_plugin;
#[cfg(feature = "editor")]
pub use platform_macos_plugin;
#[cfg(feature = "editor")]
pub use platform_quest_plugin;
#[cfg(feature = "editor")]
pub use platform_web_plugin;
#[cfg(feature = "editor")]
pub use platform_windows_plugin;
#[cfg(feature = "editor")]
pub use plugin_matter;
#[cfg(feature = "editor")]
pub use plugin_typescript;
pub use portals_plugin;
pub use post_plugin;
pub use publisher_steam_plugin;
#[cfg(feature = "editor")]
pub use render_bps_plugin;
#[cfg(feature = "editor")]
pub use json_plugin;
#[cfg(feature = "editor")]
pub use rust_plugin;
#[cfg(feature = "editor")]
pub use script_editor_plugin;
pub use sequencer_plugin;
pub use skeletal_animation_plugin;
pub use sky_plugin;
pub use splines_plugin;
pub use sprite_editor_plugin;
pub use sprites_plugin;
#[cfg(feature = "editor")]
pub use trait_editor_plugin;
pub use ui_editor_plugin;
pub use vehicles_plugin;
pub use view_icons_plugin;
pub use voxel_plugin;
pub use water_plugin;
// END installed plugins
