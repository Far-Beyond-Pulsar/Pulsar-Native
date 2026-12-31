//! Level Editor UI
//!
//! 3D scene editing and level design

#![cfg_attr(test, expect(clippy::disallowed_methods))]
#![warn(clippy::undocumented_unsafe_blocks)]

// Initialize translations
rust_i18n::i18n!("locales", fallback = "en");

// Force-link the crate that registers the engine's own classes via
// inventory::submit!. Without an explicit symbol reference the linker can
// dead-strip it before inventory collects its EngineClass registrations.
use helio_component as _;

use gpui::AppContext;

pub mod ai;
pub mod play_build;
pub mod core;
pub mod extend;
pub mod play_game;
pub mod state;
pub mod tool_modes;
mod ui;
pub mod workspace;

pub(crate) use core::recovery;
pub use core::{commands, hand_over, scene_edit, world_settings_data};

pub use ai::sessions as ai_sessions;
pub use ai::tools as ai_tools;
pub use core::scene_edit::SceneObjectData;
pub use state::request_thumbnail_capture;
pub use state::LevelEditorState;
pub use state::{CameraMode, EditorMode, TransformTool};
pub use tool_modes::{
    register_tool_modes, BrushCursor, CameraFrame, EditorCommand, LevelEditMode, ModeLayout,
    ModePanelContext, OverlayDepth, OverlayLabel, OverlayLine, OverlayPoint, OverlayTriangle,
    PointerKind, StatusReadout, ToolMenuItem, ToolMode, ToolModeContext, ToolModeDispatcher,
    ToolModeId, ToolModeRegistry, ToolOverlay, ToolPointerEvent, ToolPointerResult, ToolWidget,
    ToolWidgetEdit, ViewportFrame,
};
pub use ui::{GlobalToolbarView, LevelEditorPanel, GLOBAL_TOOLBAR_HEIGHT};
pub use workspace::panels::*;

/// Get current locale
pub fn locale() -> String {
    rust_i18n::locale().to_string()
}

/// Set locale
pub fn set_locale(locale: &str) {
    rust_i18n::set_locale(locale);
}

impl window_manager::PulsarWindow for LevelEditorPanel {
    type Params = ();

    fn window_name() -> &'static str {
        "LevelEditorPanel"
    }

    fn window_options(_: &()) -> gpui::WindowOptions {
        window_manager::default_window_options(1600.0, 900.0)
    }

    fn build(_: (), window: &mut gpui::Window, cx: &mut gpui::App) -> gpui::Entity<Self> {
        cx.new(|cx| LevelEditorPanel::new(window, cx))
    }
}

/// A test language whose class marker the tests' class directories carry (a
/// kernel crate's tests never link a plugin).
#[cfg(test)]
mod test_languages {
    pulsar_language::submit_test_language!("test.graph", ["graph_save.json"]);
}
