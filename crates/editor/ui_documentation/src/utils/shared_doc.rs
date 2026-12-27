//! The open guide's part in a shared editing session: the editor input is
//! bound to the file's shared text (`ui::collab`), which draws the others and
//! merges their typing; presence follows the selected file.

use std::path::Path;

use engine_fs::{FsChangeKind, FsEvent, events::FsEventSource};
use gpui::{App, Context, Window};
use ui::collab::proto::{DocumentId, FieldRef};
use ui::collab::{Shared, project_relative};
use ui_common::document_io;

use super::manual_docs::ManualDocsState;
use crate::DocumentationWindow;

/// The guide joined to a session.
pub struct SharedGuide {
    session: u64,
    doc: DocumentId,
}

impl ManualDocsState {
    fn root(&self) -> Option<String> {
        engine_state::get_project_path().or_else(|| {
            let root = self.project_root.as_ref()?;
            Some(root.to_string_lossy().into_owned())
        })
    }

    /// Bind the selected file to the running session. Does nothing without one.
    pub fn share(&mut self, window: &mut Window, cx: &mut App) {
        let Some(shared) = Shared::get(cx) else {
            return;
        };
        let Some(doc) = self
            .selected_file
            .as_ref()
            .zip(self.root())
            .and_then(|(path, root)| shared.document_at(&root, path))
        else {
            return;
        };
        shared.open_document(doc.clone(), cx);
        let field = FieldRef::text(doc.clone());
        self.editor_input_state
            .update(cx, |input, cx| input.bind_shared(field, window, cx));
        self.shared = Some(SharedGuide {
            session: shared.id(),
            doc,
        });
    }

    /// Leave the session for the selected file. The input keeps its text.
    pub fn unshare(&mut self, cx: &mut App) {
        let Some(guide) = self.shared.take() else {
            return;
        };
        self.editor_input_state
            .update(cx, |input, cx| input.unbind_shared(cx));
        if let Some(shared) = Shared::get(cx).filter(|s| s.id() == guide.session) {
            shared.close_document(&guide.doc, cx);
        }
    }

    /// The session wrote a file: an open clean guide reloads, and one that
    /// matches the disk is no longer unsaved. Never a conflict.
    pub fn on_disk_event(
        &mut self,
        event: &FsEvent,
        window: &mut Window,
        cx: &mut Context<DocumentationWindow>,
    ) {
        if event.source != FsEventSource::Remote || event.kind == FsChangeKind::Deleted {
            return;
        }
        let Some(path) = self.selected_file.clone() else {
            return;
        };
        let root = self.root().unwrap_or_default();
        let key = |path: &Path| {
            let path = path.to_string_lossy();
            project_relative(&root, &path).unwrap_or_else(|| path.replace('\\', "/"))
        };
        if key(&event.path) != key(&path) {
            return;
        }
        // Read off the UI thread; a later event replaces this read.
        self.disk_read = Some(document_io::read_in(
            window,
            cx,
            &path.clone(),
            |path| engine_fs::virtual_fs::read_to_string(path).ok(),
            move |this, disk, window, cx| {
                if let Some(disk) = disk
                    && this.manual_docs.selected_file.as_ref() == Some(&path)
                {
                    this.manual_docs.take_from_disk(disk, window, cx);
                    cx.notify();
                }
            },
        ));
    }

    /// Take `disk`, what the open guide's file now holds.
    fn take_from_disk(
        &mut self,
        disk: String,
        window: &mut Window,
        cx: &mut Context<DocumentationWindow>,
    ) {
        let current = self.editor_input_state.read(cx).value().to_string();
        let clean = current == self.saved_markdown;
        // With others in the live file, its shared text is newer than a save.
        let others = self.shared.as_ref().is_some_and(|guide| {
            Shared::get(cx).is_some_and(|shared| !shared.peers_in(&guide.doc).is_empty())
        });
        self.saved_markdown = disk.clone();
        if clean && !others && disk != current {
            match (&self.shared, Shared::get(cx)) {
                (Some(guide), Some(shared)) => {
                    let field = FieldRef::text(guide.doc.clone());
                    shared.replace_text(&field, &disk, cx);
                }
                _ => self
                    .editor_input_state
                    .update(cx, |input, cx| input.set_value(disk, window, cx)),
            }
        }
        self.update_preview(cx);
    }
}
