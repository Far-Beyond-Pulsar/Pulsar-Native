//! Tools for looking at the renderer repeatably: an exact camera pose, and a
//! project setting changed for this session only, so a script can compare
//! frames at the same views with one setting different.

use super::*;
use engine_backend::subsystems::render::EditorCameraState;
use engine_state::settings::{global_config, ConfigValue, NS_PROJECT};
use tool_registry_macros::tool;

/// Place the viewport's camera exactly. The viewport applies it on its next
/// frame.
///
/// # Arguments
/// * `x` - Eye position, metres.
/// * `y` - Eye position, metres.
/// * `z` - Eye position, metres.
/// * `yaw` - Heading in radians.
/// * `pitch` - Elevation in radians.
#[tool(category = "level_editor")]
pub fn level_editor_set_camera(
    ctx: &ToolContext,
    x: f64,
    y: f64,
    z: f64,
    yaw: f32,
    pitch: f32,
) -> Result<Value> {
    if ![x, y, z].iter().all(|v| v.is_finite()) || !yaw.is_finite() || !pitch.is_finite() {
        bail!("The pose must be finite numbers");
    }
    let state = open_scene(ctx)?;
    state.write().build.pending_camera = Some(EditorCameraState {
        position: [x, y, z],
        yaw,
        pitch,
    });
    Ok(json!({ "position": [x, y, z], "yaw": yaw, "pitch": pitch }))
}

/// Switch the viewport to one of the render graph's debug views (the view
/// mode menu's), by its debug mode number; 0 is the lit view.
///
/// # Arguments
/// * `mode` - The debug mode.
#[tool(category = "level_editor")]
pub fn level_editor_set_debug_view(ctx: &ToolContext, mode: u32) -> Result<Value> {
    let state_arc = open_scene(ctx)?;
    let mut state = state_arc.write();
    state.editor.viewport_debug_mode = mode;
    // The toolbar watches the revision and hands the mode to the renderer.
    state.scene.bump_revision(false);
    Ok(json!({ "debug_mode": mode }))
}

/// Keep the viewport drawing every frame (or let it rest again): what a
/// noise measurement needs, since a resting viewport shows one frame.
///
/// # Arguments
/// * `keep` - Whether to draw every frame.
#[tool(category = "level_editor")]
pub fn level_editor_set_keep_rendering(ctx: &ToolContext, keep: bool) -> Result<Value> {
    let state = open_scene(ctx)?;
    state.write().build.pending_keep_rendering = Some(keep);
    Ok(json!({ "keep_rendering": keep }))
}

/// Change a project setting in memory for this editor session; nothing is
/// written to the project's files. Renderer settings apply live.
///
/// # Arguments
/// * `owner` - The settings page's key, e.g. `gi` or `rendering`.
/// * `key` - The setting's key on that page.
/// * `value` - The new value as text: `true`, `2.5`, or a choice's name.
#[tool(category = "level_editor")]
pub fn level_editor_set_session_setting(
    ctx: &ToolContext,
    owner: String,
    key: String,
    value: String,
) -> Result<Value> {
    open_scene(ctx)?;
    let handle = global_config()
        .owner_handle(NS_PROJECT, &owner)
        .ok_or_else(|| anyhow!("No project settings page '{owner}'"))?;
    let current = global_config()
        .get(NS_PROJECT, &owner, &key)
        .map_err(|e| anyhow!("{owner}/{key}: {e}"))?;
    let parsed = match current {
        ConfigValue::Bool(_) => ConfigValue::Bool(value.parse()?),
        ConfigValue::Int(_) => ConfigValue::Int(value.parse()?),
        ConfigValue::Float(_) => ConfigValue::Float(value.parse()?),
        ConfigValue::String(_) => ConfigValue::String(value.clone()),
        other => bail!("{owner}/{key} holds {other:?}, which this tool does not set"),
    };
    handle
        .set(&key, parsed)
        .map_err(|e| anyhow!("{owner}/{key}: {e}"))?;
    Ok(json!({ "owner": owner, "key": key, "value": value }))
}
