//! Handlers of the documentation window: refreshing a category, activating a row, the
//! new-file dialog and saving the current file.

use std::path::PathBuf;

use gpui::*;
use ui::confirm::Confirmation;

use crate::DocumentationWindow;
use crate::utils::{DocCategory, RowAction, ViewMode};

pub fn refresh_current_category(
    window: &mut DocumentationWindow,
    cx: &mut Context<DocumentationWindow>,
) {
    match window.current_category {
        DocCategory::Engine => {
            window.engine_docs.tree_items.clear();
            window.engine_docs.expanded_paths.clear();
            window.engine_docs.load_documentation();
        }
        DocCategory::Project => window.project_docs.load(cx),
        DocCategory::Manual => window.manual_docs.load_file_tree(cx),
    }
}

/// A sidebar row was clicked: expand or collapse it, or open its page.
pub fn activate_row(
    window: &mut DocumentationWindow,
    action: RowAction,
    window_handle: &mut Window,
    cx: &mut Context<DocumentationWindow>,
) {
    match (window.current_category, action) {
        (DocCategory::Engine, RowAction::Toggle(path)) => window.engine_docs.toggle_expansion(path),
        (DocCategory::Engine, RowAction::Open(path)) => window.engine_docs.load_content(&path),
        (DocCategory::Project, RowAction::Toggle(path)) => {
            window.project_docs.toggle_expansion(path)
        }
        (DocCategory::Project, RowAction::Open(path)) => window.project_docs.load_content(&path),
        (DocCategory::Manual, RowAction::Toggle(path)) => {
            window.manual_docs.toggle_folder(PathBuf::from(path), cx)
        }
        (DocCategory::Manual, RowAction::Open(path)) => {
            open_guide(window, PathBuf::from(path), window_handle, cx)
        }
    }
}

/// Open the guide at `path`, asking first when the open one has unsaved text.
fn open_guide(
    window: &mut DocumentationWindow,
    path: PathBuf,
    window_handle: &mut Window,
    cx: &mut Context<DocumentationWindow>,
) {
    let Some(name) = window.manual_docs.unsaved_file_name() else {
        window.manual_docs.select_file(path, window_handle, cx);
        return;
    };
    // Opening it again would read the disk over the edits.
    if window.manual_docs.selected_file.as_ref() == Some(&path) {
        return;
    }
    window.confirm.ask(
        Confirmation::discard_unsaved(&[name.into()]),
        window_handle,
        cx,
        move |this, window, cx| {
            this.manual_docs.select_file(path, window, cx);
            cx.notify();
        },
    );
}

pub fn open_new_file_dialog(window: &mut DocumentationWindow) {
    window.show_new_file_dialog = true;
}

pub fn close_new_file_dialog(window: &mut DocumentationWindow) {
    window.show_new_file_dialog = false;
    window.new_file_name.clear();
}

pub fn create_new_file(
    window: &mut DocumentationWindow,
    window_handle: &mut Window,
    cx: &mut Context<DocumentationWindow>,
) {
    if window.new_file_name.trim().is_empty() {
        return;
    }
    // The new file opens over the current one.
    let Some(name) = window.manual_docs.unsaved_file_name() else {
        create_and_open(window, window_handle, cx);
        return;
    };
    window.confirm.ask(
        Confirmation::discard_unsaved(&[name.into()]),
        window_handle,
        cx,
        |this, window, cx| {
            create_and_open(this, window, cx);
            cx.notify();
        },
    );
}

fn create_and_open(
    window: &mut DocumentationWindow,
    window_handle: &mut Window,
    cx: &mut Context<DocumentationWindow>,
) {
    let file_name = window.new_file_name.trim().to_string();
    // The dialog closes once the file is there.
    window
        .manual_docs
        .create_new_file(file_name, window_handle, cx, close_new_file_dialog);
}

pub fn save_current_file(
    window: &mut DocumentationWindow,
    window_handle: &mut Window,
    cx: &mut Context<DocumentationWindow>,
) {
    window.manual_docs.save_current_file(window_handle, cx);
}

pub fn set_view_mode(window: &mut DocumentationWindow, mode: ViewMode) {
    window.manual_docs.set_view_mode(mode);
}

pub fn set_category(window: &mut DocumentationWindow, category: DocCategory) {
    window.current_category = category;
}
