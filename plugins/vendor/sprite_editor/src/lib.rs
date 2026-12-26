//! Sprite editor (`pulsar.sprite_editor`): the plugin's root crate, the one
//! place it registers what it contributes, through its `build`.
//!
//! Contributes:
//!
//! - the `SpriteAnimatorComponent` class (`runtime`), which plays a `.sprite`
//!   file's tags on the object's `SpriteComponent`;
//! - with the `editor` feature, the `.sprite` file type and its editor
//!   (`editor`): layers, frames, tags, slices, palettes, selection, export.
//!
//! The crates: `sprite_format` (the file, raster tools, playback; no UI),
//! `sprite_component` (the animator), `sprite_editor` (the panel).
//! Design: `docs/public/docs/engine-dev/gameplay/sprite-editor.md`.

// The descriptor and the build: linking the root installs the plugin.
pulsar_plugins::installed!("pulsar-plugin.toml", build);

// This root's text (`locales/`).
#[cfg(feature = "editor")]
rust_i18n::i18n!("locales", fallback = "en");

/// Everything the plugin registers.
pub fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // The property categories, translated where shown (`locales/`).
    #[cfg(feature = "editor")]
    pulsar_plugins::translations!(p);
    // The icon the editor shows beside this plugin (Extensions window).
    p.add(pulsar_plugins::PluginIcon {
        origin: p.origin(),
        format: pulsar_plugins::IconFormat::Png,
        bytes: include_bytes!("../icon.png"),
    });
    runtime::build(p);
    #[cfg(feature = "editor")]
    editor::build(p);
}

// Hosts and tests reach the plugin's crates through its root.
pub use sprite_component;
pub use sprite_format;

pub mod runtime;

#[cfg(feature = "editor")]
pub mod editor;
#[cfg(feature = "editor")]
pub use sprite_editor;

// The plugin as a library of its own, loaded by the editor from `plugins/editor`
// (`cargo build -p <this package> --release --features dll`).
#[cfg(feature = "dll")]
plugin_editor_api::export_library_plugin!();
