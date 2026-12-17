//! Starting, joining, leaving and reading a shared session: what the
//! Collaboration panel and the `level_editor_collab_*` tools both call.

use std::time::Duration;

use super::{connect_secure, listen_secure, ClientOpts, LevelCollab, Roster};
use crate::state::LevelEditorState;

/// An unguessable join token: two keyed hashes from the operating system's
/// randomness, as hex.
pub fn new_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::new();
    for round in 0u64..2 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(round);
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

fn level_name(state: &LevelEditorState) -> String {
    state
        .scene
        .current_scene
        .as_ref()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|| "level".to_string())
}

fn ensure_closed(state: &LevelEditorState) -> Result<(), String> {
    if state.scene.collab.is_some() {
        return Err("A shared session is already open; leave it first".into());
    }
    if !state.scene.is_edit_mode() {
        return Err("Play-In-Editor is running; stop it first".into());
    }
    Ok(())
}

/// Host the open level. Returns `(port, token)`.
pub fn host(state: &mut LevelEditorState, port: u16, token: Option<String>) -> Result<(u16, String), String> {
    ensure_closed(state)?;
    let token = token.filter(|t| !t.is_empty()).unwrap_or_else(new_token);
    let wire = listen_secure(&format!("0.0.0.0:{port}"), 16, Roster::new(Some(&token)), true).map_err(|e| format!("could not listen on port {port}: {e}"))?;
    let bound = wire.local_addr().map_err(|e| e.to_string())?;
    let level = level_name(state);
    let mut session = LevelCollab::host(state.scene.live_scene(), &level, &token, Box::new(wire));
    session.set_info(format!("port {}", bound.port()), token.clone());
    state.scene.start_collab(session)?;
    Ok((bound.port(), token))
}

/// Join a host. The open level is replaced by the host's once joined.
pub fn join(state: &mut LevelEditorState, address: &str, token: &str, name: &str) -> Result<(), String> {
    ensure_closed(state)?;
    if address.trim().is_empty() {
        return Err("Enter the host's address (address:port)".into());
    }
    let wire = connect_secure(address.trim(), Duration::from_secs(5), token.trim(), ClientOpts::default()).map_err(|e| format!("could not connect to {address}: {e}"))?;
    let level = level_name(state);
    let name = if name.trim().is_empty() { "editor" } else { name.trim() };
    let mut session = LevelCollab::join(state.scene.live_scene(), &level, name, token.trim(), Box::new(wire));
    session.set_info(address.trim().to_string(), String::new());
    state.scene.start_collab(session)?;
    Ok(())
}

/// Share the open level over a relay session the Multiplayer window holds
/// (`link` carries the frames; `token` is the session's password).
pub fn host_over_relay(state: &mut LevelEditorState, link: &super::relay::RelayLink, endpoint: &str, token: &str) -> Result<(), String> {
    ensure_closed(state)?;
    let level = level_name(state);
    let mut session = LevelCollab::host(state.scene.live_scene(), &level, token, Box::new(link.host_wire()));
    session.set_info(endpoint.to_string(), token.to_string());
    state.scene.start_collab(session)?;
    Ok(())
}

/// Join the level the relay session's host shares. The open level is
/// replaced by the host's once joined.
pub fn join_over_relay(state: &mut LevelEditorState, link: &super::relay::RelayLink, endpoint: &str, name: &str, token: &str) -> Result<(), String> {
    ensure_closed(state)?;
    let level = level_name(state);
    let name = if name.trim().is_empty() { "editor" } else { name.trim() };
    let mut session = LevelCollab::join(state.scene.live_scene(), &level, name, token, Box::new(link.client_wire()));
    session.set_info(endpoint.to_string(), String::new());
    state.scene.start_collab(session)?;
    Ok(())
}

/// Leave (or stop hosting). The level stays as it is here.
pub fn leave(state: &mut LevelEditorState) -> bool {
    let was = state.scene.collab.is_some();
    state.scene.stop_collab();
    was
}

/// What the panel shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub host: bool,
    pub live: bool,
    pub connected: bool,
    pub participant: Option<u32>,
    pub endpoint: String,
    pub token: String,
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
        endpoint: session.endpoint().to_string(),
        token: session.token().to_string(),
        people: session.people(),
        can_undo: session.can_undo(),
        can_redo: session.can_redo(),
        last_error: session.last_error(),
    })
}
