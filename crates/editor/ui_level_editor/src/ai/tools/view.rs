//! Viewport tools: transform tool, camera view and display toggles.

use super::*;
use crate::{CameraMode, TransformTool};
use tool_registry_macros::tool;

/// Change viewport settings the user controls from the toolbar. Omitted
/// fields are unchanged; the result reports every current setting. Wireframe,
/// unlit and the other buffer views are `level_editor_set_debug_view`.
///
/// # Arguments
/// * `transform_tool` - Gizmo for the selection: select, move, rotate, scale.
/// * `camera_mode` - perspective, orthographic, top, front, side.
/// * `show_grid` - Show the ground grid.
/// * `camera_move_speed` - Fly-camera speed, at least 1 with no fixed upper limit.
#[tool(category = "level_editor", effect = "writes")]
pub fn level_editor_set_view_options(
    ctx: &ToolContext,
    transform_tool: Option<String>,
    camera_mode: Option<String>,
    show_grid: Option<bool>,
    camera_move_speed: Option<f32>,
) -> Result<Value> {
    let tool = transform_tool
        .map(|t| match t.as_str() {
            "select" => Ok(TransformTool::Select),
            "move" => Ok(TransformTool::Move),
            "rotate" => Ok(TransformTool::Rotate),
            "scale" => Ok(TransformTool::Scale),
            other => Err(anyhow!("Unknown transform_tool '{other}'")),
        })
        .transpose()?;
    let mode = camera_mode
        .map(|m| match m.as_str() {
            "perspective" => Ok(CameraMode::Perspective),
            "orthographic" => Ok(CameraMode::Orthographic),
            "top" => Ok(CameraMode::Top),
            "front" => Ok(CameraMode::Front),
            "side" => Ok(CameraMode::Side),
            other => Err(anyhow!("Unknown camera_mode '{other}'")),
        })
        .transpose()?;

    let state_arc = open_scene(ctx)?;
    // Another transform tool ends the drag the user holds.
    if tool.is_some() {
        super::refuse_while_moving(&state_arc)?;
    }
    let mut state = state_arc.write();
    let editor = &mut state.editor;
    if let Some(tool) = tool {
        editor.set_tool(tool);
    }
    if let Some(mode) = mode {
        editor.set_camera_mode(mode);
    }
    if let Some(v) = show_grid {
        editor.show_grid = v;
    }
    if let Some(speed) = camera_move_speed {
        if speed.is_finite() {
            editor.camera_move_speed = speed.max(1.0);
            editor.camera_speed_request = Some(editor.camera_move_speed);
        }
    }
    let out = json!({
        "transform_tool": format!("{:?}", editor.current_tool).to_lowercase(),
        "camera_mode": format!("{:?}", editor.camera_mode).to_lowercase(),
        "show_grid": editor.show_grid,
        "camera_move_speed": editor.camera_move_speed,
    });
    // Toolbar and viewport views watch the revision.
    state.scene.bump_revision(false);
    Ok(out)
}
