//! The example plugin (`example.tint`): its root crate. [`build`] is the whole list of what the
//! plugin brings, and `README.md` explains it step by step.

// The descriptor. Linking this crate installs the plugin; a project turns it on or off.
pulsar_plugins::installed!("pulsar-plugin.toml", build);

mod component;
#[cfg(feature = "editor")]
mod editor;
#[cfg(feature = "gpu")]
mod pass;
#[cfg(feature = "gpu")]
mod rendering;

pub use component::ScreenTintComponent;

use engine_backend::scene::{ClassSpec, ComponentsBuilder};

/// Everything the plugin registers.
pub fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // What a game and a dedicated server have.
    p.components()
        .class::<ScreenTintComponent>(ClassSpec::default());
    #[cfg(feature = "gpu")]
    rendering::build(p);
    #[cfg(feature = "editor")]
    editor::build(p);
}

// The plugin as a library of its own, loaded by the editor.
#[cfg(feature = "dll")]
plugin_editor_api::export_library_plugin!();
