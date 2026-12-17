//! Shared editing: host a level, join one, leave, see who is in.

use super::*;
use crate::core::collab as session;
use tool_registry_macros::tool;

/// Host a shared editing session over the open level: other editors join it
/// and every edit, from anyone, shows up everywhere. This editor is the
/// authority and keeps the level; the others' undo is their own.
///
/// The connection is not encrypted: use a trusted network or a VPN. Whoever
/// holds the token can join as an editor.
///
/// # Arguments
/// * `port` - TCP port to listen on. Default 7777; 0 picks a free one.
/// * `token` - Join token. A random one is made when omitted.
#[tool(category = "level_editor")]
pub fn level_editor_collab_host(ctx: &ToolContext, port: Option<u16>, token: Option<String>) -> Result<Value> {
    let state_arc = edit_scene(ctx)?;
    let mut state = state_arc.write();
    let (port, token) = session::host(&mut state, port.unwrap_or(7777), token).map_err(|e| anyhow!(e))?;
    Ok(json!({ "hosting": true, "port": port, "token": token }))
}

/// Join a shared editing session. The open level should be an empty one:
/// it is replaced by the host's level once joined.
///
/// # Arguments
/// * `address` - The host's `address:port`.
/// * `token` - The join token the host gave.
/// * `name` - Your name as the others see it. Default "editor".
#[tool(category = "level_editor")]
pub fn level_editor_collab_join(ctx: &ToolContext, address: String, token: String, name: Option<String>) -> Result<Value> {
    let state_arc = edit_scene(ctx)?;
    let mut state = state_arc.write();
    session::join(&mut state, &address, &token, name.as_deref().unwrap_or("editor")).map_err(|e| anyhow!(e))?;
    Ok(json!({ "joining": address }))
}

/// Leave the shared session (or stop hosting it). The level stays as it is
/// in this editor.
#[tool(category = "level_editor")]
pub fn level_editor_collab_leave(ctx: &ToolContext) -> Result<Value> {
    let state_arc = open_scene(ctx)?;
    let left = session::leave(&mut state_arc.write());
    Ok(json!({ "left": left }))
}

/// Whether a shared session is open, whether it has caught up, who is in it
/// and whether undo/redo are available.
#[tool(category = "level_editor")]
pub fn level_editor_collab_status(ctx: &ToolContext) -> Result<Value> {
    let state_arc = open_scene(ctx)?;
    let state = state_arc.read();
    let Some(s) = session::status(&state) else {
        return Ok(json!({ "open": false }));
    };
    // What the others show of themselves: editor cameras, selections, carets.
    let (cameras, selections) = state.scene.collab.as_ref().map_or((Vec::new(), Vec::new()), |c| {
        let c = c.lock();
        (
            c.views()
                .into_iter()
                .map(|(p, color, at, look)| json!({ "participant": p, "color": format!("{color:06x}"), "position": at, "yaw": look[0], "pitch": look[1] }))
                .collect::<Vec<_>>(),
            c.selections()
                .into_iter()
                .map(|(p, color, objects)| json!({ "participant": p, "color": format!("{color:06x}"), "objects": objects.len() }))
                .collect::<Vec<_>>(),
        )
    });
    // The net thread's counters (they are atomics: reading them costs nothing).
    let net = state.scene.collab.as_ref().map(|c| c.lock().net_stats());
    let net = net.map(|n| {
        json!({
            "steps": n.steps, "ops_in": n.ops_in, "ops_out": n.ops_out,
            "bytes_in": n.bytes_in, "bytes_out": n.bytes_out,
            "pose_frames_in": n.pose_frames_in, "pose_frames_out": n.pose_frames_out,
            "pose_bytes_out": n.pose_bytes_out, "pose_samples_in": n.pose_samples_in,
            "lossy_dropped": n.lossy_dropped, "interp_active": n.interp_active, "interp_writes": n.interp_writes,
            "command_queue_depth": n.queue_depth, "command_overflow": n.cmd_overflow,
            "rtt_ms": n.rtt_us as f64 / 1000.0,
            "one_way_estimate_ms": n.rtt_us as f64 / 2000.0,
            "last_step_us": n.last_step_us, "max_step_us": n.max_step_us,
            "scene_lock_skips": n.lock_skips, "detected_edits": n.detected_edits, "journal_overflows": n.journal_overflows,
        })
    });
    Ok(json!({
        "net": net,
        "cameras": cameras,
        "selections": selections,
        "open": true,
        "role": if s.host { "host" } else { "guest" },
        "live": s.live,
        "connected": s.connected,
        "participant": s.participant,
        "error": s.last_error,
        "people": s.people.iter().map(|(id, name, up, _)| json!({ "id": id, "name": name, "connected": up })).collect::<Vec<_>>(),
        "can_undo": s.can_undo,
        "can_redo": s.can_redo,
    }))
}
