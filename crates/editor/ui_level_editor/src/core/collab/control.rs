//! Reading a level's shared session: what the `level_editor_collab_status` tool
//! reports. Sessions start and end by themselves ([`super::session`]).

use crate::state::LevelEditorState;

/// What the tool reports.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub host: bool,
    pub live: bool,
    pub connected: bool,
    pub participant: Option<u32>,
    /// `(participant, name, connected, color)`.
    pub people: Vec<(u32, String, bool, u32)>,
    pub can_undo: bool,
    pub can_redo: bool,
    pub last_error: Option<String>,
}

pub fn status(state: &LevelEditorState) -> Option<Status> {
    let session = state.scene.collab.as_ref()?.lock();
    Some(Status {
        host: session.is_host(),
        live: session.is_live(),
        connected: session.is_connected(),
        participant: session.participant(),
        people: session.people(),
        can_undo: session.can_undo(),
        can_redo: session.can_redo(),
        last_error: session.last_error(),
    })
}
