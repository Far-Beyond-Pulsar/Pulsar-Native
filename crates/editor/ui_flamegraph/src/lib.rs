//! The profiler: one tool for every kind of profiling (editor, game, VR).
//!
//! - [`recorder`] streams a running capture into a recording file;
//! - [`view`] is the session screen over a recording, however large;
//! - [`mcp`] and [`profile_db`] are the same for AI agents.
//!
//! See `docs/public/docs/engine-dev/editor/profiler.md`.

// Initialize translations
rust_i18n::i18n!("locales", fallback = "en");

mod collector;
mod export;
pub mod library;
pub mod mcp;
mod profile_db;
mod recorder;
mod render_graph;
pub mod view;
pub mod window;

pub use render_graph::RenderGraphWindow;
pub use window::FlamegraphWindow;

/// Get current locale
pub fn locale() -> String {
    rust_i18n::locale().to_string()
}

/// Set locale
pub fn set_locale(locale: &str) {
    rust_i18n::set_locale(locale);
}

// The profiler's status-bar button and Tools menu entry
// (`ui_common::editor_tools`): the editor binary links this crate, the shell
// names none of it.
inventory::submit! {
    ui_common::editor_tools::EditorToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        id: "tool.flamegraph",
        label: || rust_i18n::t!("Flamegraph.Title").to_string(),
        icon: ui::IconName::Activity,
        order: 10,
        open: |_, cx| {
            use gpui::UpdateGlobal as _;
            window_manager::WindowRegistry::update_global(cx, |registry, cx| {
                registry.open("FlamegraphWindow", cx)
            })
        },
        is_open: None,
        init: None,
    }
}

inventory::submit! {
    ui_common::editor_tools::EditorToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        id: "tool.render_graph",
        label: || rust_i18n::t!("RenderGraph.Title").to_string(),
        icon: ui::IconName::Network,
        order: 11,
        open: |_, cx| {
            use gpui::UpdateGlobal as _;
            window_manager::WindowRegistry::update_global(cx, |registry, cx| {
                registry.open("RenderGraphWindow", cx)
            })
        },
        is_open: None,
        init: None,
    }
}
