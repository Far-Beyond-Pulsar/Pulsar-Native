//! Vehicles (`pulsar.vehicles`): the plugin's root crate, the one place the
//! plugin registers everything it contributes.
//!
//! The plugin's other crates hold the code: `vehicles_sim` (how a vehicle
//! moves, no engine crate), `vehicles_assets` (the `.vwheel`, `.vengine` and
//! `.vehicle` files) and `vehicles_component` (the component, and the driver
//! physics calls inside its steps).
//!
//! It is built on other plugins and requires them: physics moves the body and
//! finds the ground, meshes draws, audio plays, input reads the player.

// The plugin's descriptor (`pulsar-plugin.toml`): linking this crate installs
// the plugin; a project enables it or not (`pulsar_plugins`).
pulsar_plugins::installed!("pulsar-plugin.toml", build);

pub use vehicles_component;

#[cfg(feature = "editor")]
mod editor;
mod files;
mod runtime;

/// Everything the plugin registers.
pub fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // The icon the editor shows beside this plugin (Extensions window).
    #[cfg(feature = "editor")]
    p.add(pulsar_plugins::PluginIcon {
        origin: p.origin(),
        format: pulsar_plugins::IconFormat::Png,
        bytes: include_bytes!("../icon.png"),
    });
    runtime::build(p);
    #[cfg(feature = "editor")]
    editor::build(p);
}

// The plugin as a library of its own, loaded by the editor from `plugins/editor`
// (`cargo build -p <this package> --release --features dll`).
#[cfg(feature = "dll")]
plugin_editor_api::export_library_plugin!();
