//! The settings windows over the settings database: Project Settings (the
//! open project's settings, the engine's and every enabled plugin's) and
//! Editor Settings (the editor's own, for every project; plugins cannot add
//! to it). Both are one `SettingsScreen`: a searchable navigation tree and a
//! virtualized page of sections.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

use ui::confirm::ConfirmHost;

rust_i18n::i18n!("locales", fallback = "en");

pub mod components;
mod handlers;
mod tools;
pub mod utils;
pub mod window;

pub use components::SettingsScreen;
pub use utils::game::set_level_extensions;
pub use utils::model::{plugin_page_title, WindowKind};
pub use window::{EditorSettingsWindow, ProjectSettingsWindow, SettingsParams};

/// Builds the provider controls, given the host of the settings window's prompts.
type AiConnectionsBuilder = fn(ConfirmHost, &mut gpui::Window, &mut gpui::App) -> gpui::AnyView;

/// The editor supplies its live provider controls without introducing a dependency on ui_core.
#[derive(Clone, Copy)]
struct AiConnectionsFactory(AiConnectionsBuilder);

impl gpui::Global for AiConnectionsFactory {}

pub fn register_ai_connections(factory: AiConnectionsBuilder, cx: &mut gpui::App) {
    cx.set_global(AiConnectionsFactory(factory));
}
