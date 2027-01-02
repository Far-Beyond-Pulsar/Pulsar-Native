//! Common UI Utilities
//!
//! Shared helpers and utilities used across all UI components

#![cfg_attr(test, expect(clippy::disallowed_methods))]

// Initialize translations for ui_common (menus, titlebar, etc.)
rust_i18n::i18n!("locales", fallback = "en");

/// Translate a key to the current locale
#[inline]
pub fn translate(key: &str) -> String {
    rust_i18n::t!(key).into_owned()
}

/// Get the current locale
#[inline]
pub fn locale() -> impl std::ops::Deref<Target = str> {
    rust_i18n::locale()
}

/// Set the current locale
#[inline]
pub fn set_locale(locale: &str) {
    rust_i18n::set_locale(locale)
}

mod after_pause;
pub mod appearance;
pub mod asset_path_editor;
pub mod asset_picker;
pub mod asset_ref_editor;
pub mod asset_thumbnails;
pub mod canvas_edits;
pub mod card_values;
mod choice_pin_editor;
pub mod chrome;
pub mod close_hooks;
pub mod code_background;
pub mod code_language;
pub mod command_palette;
pub mod composite_editor;
pub mod composite_model;
pub mod document_io;
pub mod failed_panel;
pub mod file_picker;
pub mod file_tabs;
pub mod file_utils;
pub mod format;
pub mod frame_pump;
pub mod generic_window;
mod image_format;
pub mod in_task;
pub mod inspector;
pub mod inspector_model;
mod kernel_asset_paths;
pub mod language_server_install;
pub mod menu;
pub mod panel;
pub mod popout_decorations;
pub mod properties_inspector;
pub mod property_editor_registry;
pub mod radial_menu;
pub mod reflected_list;
pub mod reflected_properties_panel;
pub mod shared_state;
pub mod text_line_editor;
mod texture_asset_editor;
pub mod thumbnails;
pub mod tokens;
pub mod ui_call;
pub mod ui_tick;

pub use asset_picker::{AssetPickedEvent, AssetPicker, AssetQuery};
pub use inspector::{Inspector, InspectorCarry, InspectorRow};
pub use property_editor_registry::{
    BoundPropertyEditor, PropertyEditorArgs, PropertyEditorFactory, PROPERTY_EDITOR_REGISTRY,
};
pub use ui_shell::open_window;
pub use ui_shell::PulsarWindowExt;

pub use shared_state::SharedState;

/// Paths [`register_reflected_list_editor!`] expands to, so a plugin root
/// registering a list editor needs no GPUI-feature dependency of its own.
#[doc(hidden)]
pub use after_pause::{after_pause, TYPING_PAUSE};

pub mod reexports {
    pub use pulsar_reflection;
}

// Re-export commonly used types
pub use file_utils::{find_openable_files, FileInfo, FileType};
pub use image_format::image_format;
pub use menu::{AppTitleBar, AppTitleBarEvent};
pub use panel::{PanelBase, PanelEvent};
pub use reflected_properties_panel::{
    decorate_property_override, render_limited_property_row, render_property_row_runtime,
    PropertyOverride, PropertyStateManager, ReflectedPropertiesPanelConfig,
};
pub use ui_shell::ThemePicker;
pub use ui_shell::{editor_tools, profile_dropdown, theme_dropdown};
pub use ui_shell::{ProfileDropdown, ProfileDropdownEvent};

// Re-export diagnostics from ui crate
pub use ui::diagnostics::{CodeAction, Diagnostic, DiagnosticSeverity, TextEdit};
