//! The contents of an asset file that an editor has open.
//!
//! An editor hands its document to the host's
//! [`UndoService`](crate::UndoService), so that a tool changes the open copy,
//! which the person sees, can undo and may not have saved, and never the file
//! behind it. Editors on the asset editors' shared document
//! (`ui_asset_editor`) do so when they adopt the service's history.

use std::sync::{Arc, Mutex, Weak};

use crate::undo::DocumentId;

/// What an open document holds now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenContentsState {
    /// The text the document would save, unsaved edits included.
    pub text: String,
    /// Whether it differs from the file.
    pub unsaved: bool,
    /// Whether a [`OpenContents::replace`] cannot be undone in this editor.
    /// The tool then says so in its answer.
    pub cannot_undo: bool,
}

/// An editor's document, for a caller that is neither its panels nor its keys.
/// Both calls are made on the UI thread, outside any update of the editor.
pub trait OpenContents: Send + Sync {
    /// `Err` says why the editor cannot tell (the file is still being read, or
    /// could not be read).
    fn state(&self, cx: &mut gpui::App) -> Result<OpenContentsState, String>;

    /// Put `contents` in place of the document's, as one edit that is not
    /// saved, if it still holds `expected`. The edit can be undone unless
    /// [`OpenContentsState::cannot_undo`] says otherwise. `Err` says why
    /// nothing was changed.
    fn replace(&self, expected: &str, contents: &str, cx: &mut gpui::App) -> Result<(), String>;
}

type Entries = Vec<(DocumentId, Weak<dyn OpenContents>)>;

/// The documents the open editors handed over. An entry lasts while its editor
/// holds it.
#[derive(Clone, Default)]
pub(crate) struct OpenContentsRegistry(Arc<Mutex<Entries>>);

impl OpenContentsRegistry {
    fn entries(&self) -> std::sync::MutexGuard<'_, Entries> {
        let mut entries = self.0.lock().unwrap_or_else(|p| p.into_inner());
        entries.retain(|(_, open)| open.strong_count() > 0);
        entries
    }

    pub(crate) fn register(&self, document: &DocumentId, open: &Arc<dyn OpenContents>) {
        let mut entries = self.entries();
        let open = Arc::downgrade(open);
        if !entries.iter().any(|(_, known)| Weak::ptr_eq(known, &open)) {
            entries.push((document.clone(), open));
        }
    }

    pub(crate) fn of(&self, document: &DocumentId) -> Vec<Arc<dyn OpenContents>> {
        self.entries()
            .iter()
            .filter(|(held, _)| held == document)
            .filter_map(|(_, open)| open.upgrade())
            .collect()
    }
}
