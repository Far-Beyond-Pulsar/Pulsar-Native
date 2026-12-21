//! The level editor's answer to `ui::input::CaretHub`: where the other
//! participants' carets are in the text field of this name, on the object
//! this editor has selected, and where ours is.

use std::sync::Arc;

use parking_lot::RwLock;
use ui::input::CaretSource;

use crate::state::LevelEditorState;

pub struct SessionCarets {
    pub state: Arc<RwLock<LevelEditorState>>,
}

impl SessionCarets {
    /// The open session and the selected object, when both exist. Never waits:
    /// a text field paints while the editor state may be locked, and misses a
    /// frame rather than stalls.
    fn session(&self) -> Option<(Arc<parking_lot::Mutex<super::LevelCollab>>, String)> {
        let state = self.state.try_read()?;
        let session = state.scene.collab.clone()?;
        let object = state.scene.selected_object()?;
        Some((session, object))
    }
}

impl CaretSource for SessionCarets {
    fn carets(&self, field: &str) -> Vec<(u32, usize)> {
        if !project_session::prefs::display().cursors {
            return Vec::new();
        }
        profiling::profile_scope!("collab::carets::carets");
        let Some((session, object)) = self.session() else {
            return Vec::new();
        };
        let Some(session) = session.try_lock() else {
            return Vec::new();
        };
        session.carets_in(&object, field)
    }

    fn set_local(&self, field: &str, caret: Option<usize>) {
        profiling::profile_scope!("collab::carets::set_local");
        let Some((session, object)) = self.session() else {
            return;
        };
        let Some(mut session) = session.try_lock() else {
            return;
        };
        session.set_caret(caret.map(|at| (object.as_str(), field, at)));
    }
}
