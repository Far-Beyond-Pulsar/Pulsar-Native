//! The drawer's undo history: what Ctrl+Z and Ctrl+Y act on, in the order it
//! was done.

use gpui::{Context, Window};
use plugin_editor_api::{SwitchEdit, SwitchFailures, UndoEntry};

use crate::components::FileManagerDrawer;
use crate::utils::trash::{self, Deletion};
use crate::utils::{asset_switches, open_tabs};

/// One change made in the drawer that can be undone.
pub(crate) enum DrawerEdit {
    Switch(SwitchEdit),
    Delete(Deletion),
}

impl UndoEntry for DrawerEdit {
    fn label(&self) -> String {
        match self {
            Self::Switch(edit) => edit.label(),
            Self::Delete(_) => rust_i18n::t!("FileManager.Delete").to_string(),
        }
    }
}

/// Take back the last change; with none, the key goes on to whoever else
/// handles it.
pub(crate) fn handle_undo(
    d: &mut FileManagerDrawer,
    window: &mut Window,
    cx: &mut Context<FileManagerDrawer>,
) {
    // A delete its own notification undid has nothing left to take back.
    while matches!(
        d.history.undo_entries().next_back(),
        Some(DrawerEdit::Delete(deletion)) if deletion.is_restored()
    ) {
        d.history.undo(|_| true);
    }
    if !d.history.can_undo() {
        cx.propagate();
        return;
    }
    let mut switches = SwitchFailures::new();
    let mut deleted = None;
    d.history.undo(|edit| match edit {
        DrawerEdit::Switch(edit) => {
            switches = edit.revert();
            switches.len() < edit.len()
        }
        DrawerEdit::Delete(deletion) => {
            let (restored, failures) = deletion.restore();
            let any = !restored.is_empty();
            deleted = Some((restored, failures));
            any
        }
    });
    asset_switches::report(&switches, window, cx);
    if let Some((restored, failures)) = deleted {
        d.show_restored(restored, &failures, window, cx);
    }
    cx.notify();
}

pub(crate) fn handle_redo(
    d: &mut FileManagerDrawer,
    window: &mut Window,
    cx: &mut Context<FileManagerDrawer>,
) {
    if !d.history.can_redo() {
        cx.propagate();
        return;
    }
    let mut switches = SwitchFailures::new();
    let mut deletes = None;
    d.history.redo(|edit| match edit {
        DrawerEdit::Switch(edit) => {
            switches = edit.reapply();
            switches.len() < edit.len()
        }
        DrawerEdit::Delete(deletion) => {
            deletes = Some(deletion.reapply());
            !deletion.is_restored()
        }
    });
    asset_switches::report(&switches, window, cx);
    if let Some((deleted, failures)) = deletes {
        open_tabs::deleted(&deleted, cx);
        trash::report_deletes(&failures, window, cx);
        d.selected_items.clear();
        d.files_changed(cx);
    }
    cx.notify();
}
