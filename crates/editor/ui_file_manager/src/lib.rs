//! The file manager: the drawer and window, preloading of the folder tree, and the
//! file-browser keyboard shortcuts (`init`).

#![cfg_attr(test, expect(clippy::disallowed_methods))]

rust_i18n::i18n!("locales", fallback = "en");

mod asset_changes;
mod asset_contents;
mod asset_search;
pub mod components;
pub mod configurator;
mod handlers;
mod mcp;
mod picker;
pub mod preload;
mod screen;
#[cfg(test)]
mod selection_tests;
pub mod utils;

pub use components::sync_badge::sync_badge;
pub use components::FileManagerDrawer;
pub use preload::{preload_folder_metadata, store_preloaded_tree, take_preloaded_tree};
pub use screen::FileManagerWindow;
pub use utils::sync_badge::{Badge, SyncBadge, SyncBadges};
pub use utils::{DockFileManagerEvent, FileSelected, FolderNode, PopoutFileManagerEvent};

/// Register the file-browser keyboard shortcuts. Scoped to the `FileManagerDrawer`
/// key context so they only fire while the file browser is focused (and don't
/// shadow global copy/paste elsewhere). Call once during app init.
pub fn init(cx: &mut gpui::App) {
    ui_common::file_picker::install(picker::open, cx);
    picker::install_path_prompt(cx);
    use crate::utils::actions::{CloseImportWindow, Copy, Cut, Paste, SelectAll, StartImport};
    const CTX: Option<&str> = Some("FileManagerDrawer");
    cx.bind_keys([
        gpui::KeyBinding::new("ctrl-c", Copy, CTX),
        gpui::KeyBinding::new("cmd-c", Copy, CTX),
        gpui::KeyBinding::new("ctrl-x", Cut, CTX),
        gpui::KeyBinding::new("cmd-x", Cut, CTX),
        gpui::KeyBinding::new("ctrl-v", Paste, CTX),
        gpui::KeyBinding::new("cmd-v", Paste, CTX),
        gpui::KeyBinding::new("ctrl-a", SelectAll, CTX),
        gpui::KeyBinding::new("cmd-a", SelectAll, CTX),
        gpui::KeyBinding::new("escape", CloseImportWindow, Some(configurator::KEY_CONTEXT)),
        gpui::KeyBinding::new("enter", StartImport, Some(configurator::KEY_CONTEXT)),
    ]);
}

pub fn locale() -> String {
    rust_i18n::locale().to_string()
}

pub fn set_locale(locale: &str) {
    rust_i18n::set_locale(locale);
}
