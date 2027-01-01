//! Tools for looking at the renderer repeatably: an exact camera pose, and a
//! project setting changed for this session only, so a script can compare
//! frames at the same views with one setting different.

use super::*;
use crate::state::build::{BuildDomain, FramingRequest};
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
#[tool(category = "level_editor", effect = "writes")]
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

/// The viewport camera's pose as `level_editor_set_camera` takes it: eye
/// position in metres, yaw and pitch in radians. The viewport answers on its
/// next frame.
#[tool(category = "level_editor", effect = "read_only")]
pub fn level_editor_get_camera(ctx: &ToolContext) -> Result<Value> {
    let state = open_scene(ctx)?;
    let camera = query_camera(&state, std::time::Duration::from_secs(10))?;
    Ok(
        json!({ "x": camera.position[0], "y": camera.position[1], "z": camera.position[2],
               "yaw": camera.yaw, "pitch": camera.pitch }),
    )
}

/// Fly the viewport's camera to frame an object, as Focus (the F key) does: it
/// keeps looking the way it looks now and moves until the object and everything
/// under it fit the view. Some kinds of object are framed their own way, which
/// may turn the camera. The selection and the level are not changed. Answers
/// with the pose it flies to, as `level_editor_get_camera` gives it; the flight
/// takes up to a few seconds.
///
/// # Arguments
/// * `id` - The object; omit it for the selected one.
#[tool(category = "level_editor", effect = "writes")]
pub fn level_editor_frame_object(ctx: &ToolContext, id: Option<String>) -> Result<Value> {
    let state = open_scene(ctx)?;
    // A drag follows the pointer through the camera, so a flight would move
    // what the person holds.
    super::refuse_while_moving(&state)?;
    frame(&state, id, std::time::Duration::from_secs(10))
}

fn frame(state: &StateArc, id: Option<String>, timeout: std::time::Duration) -> Result<Value> {
    let id = {
        let state = state.read();
        let named = match id {
            Some(id) => {
                require_object(&state, &id)?;
                Some(id)
            }
            None => state.scene.world().selected_id(),
        };
        named.ok_or_else(|| anyhow!("Nothing was framed: no object is selected. Pass `id`."))?
    };
    let pose = ask_viewport(
        state,
        timeout,
        |build, reply| {
            build.pending_framing = Some(FramingRequest {
                object: id.clone(),
                reply,
            });
        },
        |build| build.pending_framing = None,
    )?
    .map_err(|why| anyhow!("Nothing was framed: {why}"))?;
    Ok(
        json!({ "id": id, "x": pose.position[0], "y": pose.position[1], "z": pose.position[2],
               "yaw": pose.yaw, "pitch": pose.pitch }),
    )
}

/// Where the viewport's camera is, as a level keeps it; `None` when it does not
/// answer within `timeout`.
pub(crate) fn camera_of(
    state: &StateArc,
    timeout: std::time::Duration,
) -> Option<crate::scene_edit::LevelEditorCameraState> {
    let camera = query_camera(state, timeout).ok()?;
    Some(crate::scene_edit::LevelEditorCameraState {
        position: camera.position,
        yaw: camera.yaw,
        pitch: camera.pitch,
    })
}

/// Ask the viewport where its camera is.
pub(crate) fn query_camera(
    state: &StateArc,
    timeout: std::time::Duration,
) -> Result<EditorCameraState> {
    ask_viewport(
        state,
        timeout,
        |build, reply| build.pending_camera_query = Some(reply),
        |build| build.pending_camera_query = None,
    )
}

/// `leave` a request for the viewport and wait for its answer; `withdraw` it
/// when none comes. Holds the state lock only to leave or withdraw the request,
/// never while waiting.
fn ask_viewport<T>(
    state: &StateArc,
    timeout: std::time::Duration,
    leave: impl FnOnce(&mut BuildDomain, std::sync::mpsc::Sender<T>),
    withdraw: impl FnOnce(&mut BuildDomain),
) -> Result<T> {
    let (reply, answer) = std::sync::mpsc::channel();
    leave(&mut state.write().build, reply);
    let started = std::time::Instant::now();
    // A viewport that is resting draws no frame until asked. Ask for as long as the
    // request waits: a redraw given up on is not made later.
    let _ = ui_common::ui_call::call(timeout, |cx| cx.refresh_windows());
    match answer.recv_timeout(timeout.saturating_sub(started.elapsed())) {
        Ok(answer) => Ok(answer),
        Err(_) => {
            withdraw(&mut state.write().build);
            bail!(
                "The viewport did not answer within {} s: is the level's viewport drawing?",
                timeout.as_secs()
            )
        }
    }
}

/// Switch the viewport to one of the render graph's debug views (the view
/// mode menu's), by its debug mode number; 0 is the lit view.
///
/// # Arguments
/// * `mode` - The debug mode.
#[tool(category = "level_editor", effect = "writes")]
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
#[tool(category = "level_editor", effect = "writes")]
pub fn level_editor_set_keep_rendering(ctx: &ToolContext, keep: bool) -> Result<Value> {
    let state = open_scene(ctx)?;
    state.write().build.pending_keep_rendering = Some(keep);
    Ok(json!({ "keep_rendering": keep }))
}

/// Change a project setting in memory for this editor session; nothing is
/// written to the project's files. Renderer settings apply live. A setting that
/// a quality choice decides turns that choice to Custom, so the value counts.
/// A value that has no effect now (another setting decides) answers with
/// `in_effect: false` and a `note` saying which. Only a setting that is open
/// to tools can be changed: `settings_list` says which are.
///
/// # Arguments
/// * `owner` - The settings page's key, e.g. `gi` or `rendering`.
/// * `key` - The setting's key on that page.
/// * `value` - The new value as text: `true`, `2.5`, or a choice's name.
#[tool(category = "level_editor", effect = "writes")]
pub fn level_editor_set_session_setting(
    ctx: &ToolContext,
    owner: String,
    key: String,
    value: String,
) -> Result<Value> {
    open_scene(ctx)?;
    global_config()
        .owner_handle(NS_PROJECT, &owner)
        .ok_or_else(|| anyhow!("No project settings page '{owner}'"))?;
    let current = global_config()
        .get(NS_PROJECT, &owner, &key)
        .map_err(|e| anyhow!("{owner}/{key}: {e}"))?;
    if !pulsar_settings::project::tool_writable(global_config(), NS_PROJECT, &owner, &key) {
        bail!(
            "{owner}/{key} is not open to tools, so nothing was changed. A person can change it \
             in Project Settings."
        );
    }
    let parsed = match current {
        ConfigValue::Bool(_) => ConfigValue::Bool(value.parse()?),
        ConfigValue::Int(_) => ConfigValue::Int(value.parse()?),
        ConfigValue::Float(_) => ConfigValue::Float(value.parse()?),
        ConfigValue::String(_) => ConfigValue::String(value.clone()),
        other => bail!("{owner}/{key} holds {other:?}, which this tool does not set"),
    };
    engine_state::settings::renderer_settings::set(global_config(), &owner, &key, parsed)
        .map_err(|e| anyhow!("{owner}/{key}: {e}"))?;
    let mut answer = json!({ "owner": owner, "key": key, "value": value });
    // Stored, and yet the view may not change: say so.
    if let Some(note) = engine_state::settings::renderer_settings::no_effect_note(
        global_config(),
        NS_PROJECT,
        &owner,
        &key,
    ) {
        answer["in_effect"] = json!(false);
        answer["note"] = json!(note);
    }
    Ok(answer)
}

#[cfg(test)]
mod camera_tests {
    use super::*;
    use std::time::Duration;

    fn editor() -> StateArc {
        Arc::new(parking_lot::RwLock::new(crate::LevelEditorState::new()))
    }

    #[test]
    fn the_viewport_answers_a_camera_query() {
        let state = editor();
        let viewport = {
            let state = state.clone();
            std::thread::spawn(move || loop {
                let query = state.write().build.pending_camera_query.take();
                if let Some(reply) = query {
                    let _ = reply.send(EditorCameraState {
                        position: [1.0, 2.0, 3.0],
                        yaw: 0.5,
                        pitch: -0.25,
                    });
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            })
        };
        let camera = query_camera(&state, Duration::from_secs(30)).unwrap();
        viewport.join().unwrap();
        assert_eq!(camera.position, [1.0, 2.0, 3.0]);
        assert_eq!((camera.yaw, camera.pitch), (0.5, -0.25));
    }

    #[test]
    fn the_viewport_frames_the_selected_object() {
        let state = editor();
        let id = {
            let mut state = state.write();
            let spec = engine_backend::scene::SpawnObject::new("Crate");
            let entity = state.scene.world_mut().spawn_object(spec).unwrap();
            let id = state
                .scene
                .world()
                .stable_id_of(entity)
                .unwrap()
                .to_string();
            execute_command(
                &mut state,
                SceneCommand::SelectObject {
                    id: Some(id.clone()),
                },
            );
            id
        };
        let flown = EditorCameraState {
            position: [0.0, 0.0, 8.0],
            yaw: 0.0,
            pitch: 0.0,
        };
        let viewport = {
            let state = state.clone();
            std::thread::spawn(move || loop {
                let request = state.write().build.pending_framing.take();
                if let Some(request) = request {
                    let _ = request.reply.send(Ok(flown));
                    return request.object;
                }
                std::thread::sleep(Duration::from_millis(5));
            })
        };
        let answer = frame(&state, None, Duration::from_secs(30)).unwrap();
        assert_eq!(viewport.join().unwrap(), id);
        assert_eq!(answer["id"], json!(id));
        assert_eq!(answer["z"], json!(8.0));
    }

    #[test]
    fn framing_refuses_what_it_cannot_frame() {
        let state = editor();
        let timeout = Duration::from_millis(200);
        let error = frame(&state, None, timeout).unwrap_err().to_string();
        assert!(error.contains("no object is selected"), "{error}");
        let error = frame(&state, Some("gone".into()), timeout)
            .unwrap_err()
            .to_string();
        assert!(error.contains("No object with id 'gone'"), "{error}");
        assert!(state.read().build.pending_framing.is_none());
    }

    #[test]
    fn an_unanswered_query_times_out_and_is_cleared() {
        let state = editor();
        let error = query_camera(&state, Duration::from_millis(200))
            .unwrap_err()
            .to_string();
        assert!(error.contains("did not answer"), "{error}");
        assert!(state.read().build.pending_camera_query.is_none());
    }
}
