//! The Nebula window: what the builds of [Nebula](pulsar_nebula) do and did.
//!
//! - [`live`] records the builds of this editor while it runs;
//! - `library` is where recordings are kept and how they are opened;
//! - [`view`] shows one recording, however long, and what is running now;
//! - with the feature `cluster`, `cluster` shows the configured cluster.
//!
//! See `docs/public/docs/engine-dev/foundations/nebula.md`.

// Initialize translations
rust_i18n::i18n!("locales", fallback = "en");

#[cfg(feature = "cluster")]
mod cluster;
mod library;
pub mod live;
pub mod view;
mod window;

pub use window::NebulaWindow;

// The Nebula status-bar button and Tools menu entry
// (`ui_common::editor_tools`): the editor binary links this crate, the shell
// names none of it.
inventory::submit! {
    ui_common::editor_tools::EditorToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        id: "tool.nebula",
        label: || rust_i18n::t!("Nebula.Title").to_string(),
        icon: ui::IconName::Server,
        order: 15,
        open: |_, cx| {
            use gpui::UpdateGlobal as _;
            window_manager::WindowRegistry::update_global(cx, |registry, cx| {
                registry.open("NebulaWindow", cx)
            })
        },
        is_open: None,
        init: Some(live::install),
    }
}
