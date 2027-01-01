//! Shared editing of the open level. The project session is joined with the
//! `session_*` tools; the open level is then shared by itself.

use super::*;
use crate::core::collab as session;
use tool_registry_macros::tool;

/// Whether a shared session is open, whether it has caught up, who is in it
/// and whether undo/redo are available.
// It only reads, and declares a write all the same: the chat panel's policy
// does not list it, so a declared read would let it run there without asking.
#[tool(category = "level_editor", effect = "writes")]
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
