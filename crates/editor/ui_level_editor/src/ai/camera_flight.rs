//! `viewport_flight`: fly the level viewport's camera, or the running game's
//! (`camera: "play"`), along a path, by MCP, and measure what its user would
//! see.
//!
//! The flight itself is the renderer's (`engine_backend`'s `camera_flight`):
//! every frame timed, chosen frames kept as pictures beside the same views at
//! rest. This tool reads the path from the call, hands it to the viewport as
//! `viewport_screenshot` hands over its request (a slot in the build state,
//! taken on the next window frame; for the game, a slot in the play state,
//! taken by its thread on the next tick), and writes what comes back into a folder:
//!
//! - `moving_NN.png` and `settled_NN.png`, a pair a capture;
//! - `flight.json`: the drawn resolution, every frame's times, GPU passes and
//!   pose, and the captures (`summary::document`).
//!
//! `render_regress flight <folder>` measures the pairs.

mod summary;

use std::path::{Path, PathBuf};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use engine_backend::subsystems::render::camera_flight::{
    CameraFlight, FlightEvent, FlightKey, FlightListener, FlightPicture, FlightPlan, FlightReport,
    DEFAULT_LIMIT_MS,
};
use engine_backend::subsystems::render::EditorCameraState;
use engine_fs::FsProvider as _;
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use serde::Deserialize;

use super::screenshot_tool::EditorState;

/// How long the viewport may take to answer where its camera is.
const CAMERA_ANSWER: Duration = Duration::from_secs(10);

/// How long the viewport may take to take a flight. It looks for one every
/// frame it draws, so this only outlasts a frame that stalls (a level still
/// opening); a hidden viewport never takes it, and is not waited for longer.
const FLIGHT_TAKEN: Duration = Duration::from_secs(60);

/// A pose of the path as the caller writes it.
#[derive(Deserialize, Debug, Clone, Copy)]
#[serde(deny_unknown_fields)]
struct Key {
    seconds: f64,
    x: f64,
    y: f64,
    z: f64,
    yaw: f32,
    pitch: f32,
}

/// Whose camera flies.
#[derive(Deserialize, Debug, Default, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Camera {
    /// The level viewport's.
    #[default]
    Editor,
    /// The free camera of the game Play is running.
    Play,
}

impl Camera {
    /// Where a flight waits to be taken.
    fn slot(self, state: &mut crate::LevelEditorState) -> &mut Option<CameraFlight> {
        match self {
            Self::Editor => &mut state.build.pending_flight,
            Self::Play => &mut state.play.pie.pending_flight,
        }
    }

    /// Why nothing took the flight in time.
    fn not_taken(self) -> &'static str {
        match self {
            Self::Editor => {
                "the viewport did not take the flight: it is not drawing (is its window \
                 minimised, or the level's tab behind another?)"
            }
            Self::Play => {
                "the game did not take the flight: its Game tab is not on screen (is its \
                 window minimised, or the tab behind another?)"
            }
        }
    }
}

/// The tool's arguments.
#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Arguments {
    folder: PathBuf,
    keys: Vec<Key>,
    #[serde(default)]
    relative: bool,
    #[serde(default)]
    captures: Vec<f64>,
    #[serde(default)]
    step_seconds: Option<f64>,
    #[serde(default)]
    animate: bool,
    #[serde(default = "default_settle")]
    settle_limit_seconds: f64,
    #[serde(default)]
    timeout_seconds: Option<f64>,
    #[serde(default)]
    viewport: Option<PathBuf>,
    #[serde(default = "default_limit")]
    limit_ms: f32,
    #[serde(default)]
    camera: Camera,
}

fn default_limit() -> f32 {
    DEFAULT_LIMIT_MS
}

fn default_settle() -> f64 {
    60.0
}

/// A number of seconds a caller gave, as a duration of at most a day.
fn seconds(name: &str, value: f64) -> Result<Duration, String> {
    if (0.0..=86_400.0).contains(&value) {
        Ok(Duration::from_secs_f64(value))
    } else {
        Err(format!("`{name}` must be 0 to 86400 seconds"))
    }
}

impl Key {
    /// The pose in the world: as written, or from `camera` (x to its right, y
    /// up, z ahead of it on the level; the angles added to its own).
    fn placed(self, camera: Option<EditorCameraState>) -> FlightKey {
        let camera = match camera {
            None => EditorCameraState {
                position: [self.x, self.y, self.z],
                yaw: self.yaw,
                pitch: self.pitch,
            },
            Some(from) => {
                let (sin, cos) = f64::from(from.yaw).sin_cos();
                let [x, y, z] = from.position;
                EditorCameraState {
                    position: [
                        x + cos * self.x + sin * self.z,
                        y + self.y,
                        z + sin * self.x - cos * self.z,
                    ],
                    yaw: from.yaw + self.yaw,
                    pitch: from.pitch + self.pitch,
                }
            }
        };
        FlightKey {
            seconds: self.seconds,
            camera,
        }
    }
}

impl Arguments {
    fn plan(&self, camera: Option<EditorCameraState>) -> Result<FlightPlan, String> {
        Ok(FlightPlan {
            keys: self.keys.iter().map(|key| key.placed(camera)).collect(),
            captures: self.captures.clone(),
            step: self.step_seconds,
            animate: self.animate,
            settle_limit: seconds("settle_limit_seconds", self.settle_limit_seconds)?,
            limit_ms: self.limit_ms,
        })
    }

    /// How long to wait for the whole flight: as asked, or every view at its
    /// settling limit and the path at a quarter of its speed (a fixed step
    /// slower than real time), with a minute to spare.
    fn patience(&self, plan: &FlightPlan) -> Result<Duration, String> {
        match self.timeout_seconds {
            Some(value) => seconds("timeout_seconds", value),
            None => Ok(plan.settle_limit * (plan.captures.len() as u32 + 1)
                + Duration::from_secs_f64(plan.seconds() * 4.0)
                + Duration::from_secs(60)),
        }
    }
}

/// The folder a flight writes to, made if it is not there. One with files in
/// it is refused: an earlier flight's pictures would pass for this one's.
fn output_folder(asked: &Path, project: Option<&Path>) -> Result<PathBuf, String> {
    let folder = if asked.is_absolute() {
        asked.to_path_buf()
    } else {
        project
            .ok_or("`folder` is relative and no project is open; pass an absolute path")?
            .join(asked)
    };
    // The caller's own folder on this machine, not a project asset the index
    // tracks (as `viewport_screenshot`'s file).
    let disk = engine_fs::LocalFsProvider::new();
    if disk
        .list_dir(&folder)
        .is_ok_and(|entries| !entries.is_empty())
    {
        return Err(format!(
            "{} is not empty; pass a new folder for each flight",
            folder.display()
        ));
    }
    disk.create_dir_all(&folder)
        .map_err(|e| format!("could not create {}: {e}", folder.display()))?;
    Ok(folder)
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    engine_fs::LocalFsProvider::new()
        .write_file(path, bytes)
        .map_err(|e| format!("could not write {}: {e}", path.display()))
}

/// The name of a capture's picture.
fn picture_name(capture: usize, which: FlightPicture) -> String {
    let kind = match which {
        FlightPicture::Moving => "moving",
        FlightPicture::Settled => "settled",
    };
    format!("{kind}_{capture:02}.png")
}

/// `pixels` as a PNG without its alpha.
fn encode(size: (u32, u32), format: wgpu::TextureFormat, pixels: &[u8]) -> Result<Vec<u8>, String> {
    let swap = match format.remove_srgb_suffix() {
        wgpu::TextureFormat::Rgba8Unorm => false,
        wgpu::TextureFormat::Bgra8Unorm => true,
        other => return Err(format!("a {other:?} picture has no PNG")),
    };
    let rgb: Vec<u8> = pixels
        .chunks_exact(4)
        .flat_map(|p| {
            if swap {
                [p[2], p[1], p[0]]
            } else {
                [p[0], p[1], p[2]]
            }
        })
        .collect();
    let image =
        image::RgbImage::from_raw(size.0, size.1, rgb).ok_or("a picture came back incomplete")?;
    let mut png = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|e| format!("PNG encoding failed: {e}"))?;
    Ok(png.into_inner())
}

/// Hand `flight` to the viewport or the running game.
fn request(state: &EditorState, camera: Camera, flight: CameraFlight) -> Result<(), String> {
    let mut state = state.write();
    match camera {
        Camera::Editor => {
            if state.build.viewport_size.0 == 0 || state.build.viewport_size.1 == 0 {
                return Err(
                    "this level has no viewport that has drawn a frame: open the level in the \
                     Level Editor and wait for the viewport to show the scene"
                        .into(),
                );
            }
            if state.build.screenshot_processing {
                return Err("a screenshot is using this viewport; try again after it".into());
            }
        }
        Camera::Play => {
            if !state.play.pie.active {
                return Err("no game is running in this level: start Play first \
                            (level_editor_play_control) and wait until \
                            level_editor_query_scene says `play.running`"
                    .into());
            }
        }
    }
    let slot = camera.slot(&mut state);
    if slot.is_some() {
        return Err("another flight is waiting here; try again after it".into());
    }
    *slot = Some(flight);
    Ok(())
}

/// Write what the flight sends into `folder` until it is over. The viewport
/// or game has `taken` to take it and `patience` to end it.
fn collect(
    state: &EditorState,
    camera: Camera,
    listener: &FlightListener,
    folder: &Path,
    started: Instant,
    taken: Duration,
    patience: Duration,
) -> Result<FlightReport, String> {
    let mut limit = taken.min(patience);
    loop {
        match listener
            .events
            .recv_timeout(limit.saturating_sub(started.elapsed()))
        {
            Ok(FlightEvent::Picture {
                capture,
                which,
                size,
                format,
                pixels,
            }) => write(
                &folder.join(picture_name(capture, which)),
                &encode(size, format, &pixels)?,
            )?,
            Ok(FlightEvent::Finished(outcome)) => return outcome,
            Err(RecvTimeoutError::Disconnected) => {
                return Err("the viewport or the game closed before the flight ended".into())
            }
            Err(RecvTimeoutError::Timeout) => {
                if camera.slot(&mut state.write()).take().is_some() {
                    return Err(camera.not_taken().into());
                }
                if limit == patience {
                    return Err(format!(
                        "the flight was not over after {} s; pass a longer `timeout_seconds`",
                        patience.as_secs()
                    ));
                }
                limit = patience;
            }
        }
    }
}

/// How the editor's window presents. A profiling recording that lifts the
/// frame-rate cap switches the window to a mode WGPUI does not report.
fn present_mode() -> String {
    if profiling::uncap_frame_rate() {
        "uncapped".into()
    } else {
        gpui::current_present_mode().to_string()
    }
}

fn fly(arguments: &str) -> Result<serde_json::Value, String> {
    let arguments: Arguments = serde_json::from_str(arguments)
        .map_err(|e| format!("the arguments do not describe a flight: {e}"))?;
    let state = super::sessions::find_editor(arguments.viewport.as_deref())
        .map_err(|message| format!("no level viewport to fly: {message}"))?;
    let camera = arguments.camera;
    let from = arguments
        .relative
        .then(|| match camera {
            Camera::Editor => {
                super::tools::query_camera(&state, CAMERA_ANSWER).map_err(|e| e.to_string())
            }
            Camera::Play => state.read().play.pie.start_view.ok_or_else(|| {
                "`relative` needs the camera the running game was started from; it is not known"
                    .to_string()
            }),
        })
        .transpose()?;
    let plan = arguments.plan(from)?;
    let patience = arguments.patience(&plan)?;
    let (flight, listener) = CameraFlight::new(plan.clone())?;
    let project = engine_state::get_project_path().map(PathBuf::from);
    let folder = output_folder(&arguments.folder, project.as_deref())?;
    request(&state, camera, flight)?;
    // A viewport at rest does not look for requests until asked for a frame. Ask for as
    // long as the flight may wait to be taken: a redraw given up on is not made later.
    let asked = Instant::now();
    let _ = ui_common::ui_call::call(FLIGHT_TAKEN.min(patience), |cx| cx.refresh_windows());
    let mut report = collect(
        &state,
        camera,
        &listener,
        &folder,
        asked,
        FLIGHT_TAKEN,
        patience,
    )?;
    report.present_mode = Some(present_mode());
    let document = summary::document(&plan, &report);
    let text = serde_json::to_vec(&document).map_err(|e| format!("flight.json: {e}"))?;
    write(&folder.join("flight.json"), &text)?;
    let mut answer = summary::summary(&plan, &report);
    answer["folder"] = folder.display().to_string().into();
    Ok(answer)
}

fn viewport_flight(arguments: &str) -> ToolResult {
    match fly(arguments) {
        Ok(answer) => ToolResult::json(&answer),
        Err(message) => ToolResult::error(format!("camera flight failed: {message}")),
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "viewport_flight",
        title: "Fly the level viewport's or the running game's camera and measure it",
        description: "Move the Level Editor's viewport camera along a path of timed poses, as its user would (one continuous step a frame, the temporal history kept), and measure every frame: its interval, the render thread's time, the GPU's time and each pass's, and the pose, the render scale and whether shaders were compiling. It records the present mode and FPS limit and lists in `suspect` why a run's times should not be trusted (capped or compiling). The frames at `captures` are kept as moving_NN.png beside settled_NN.png, the same view once everything has streamed in and settled: their difference is what moving did (noise, ghosting, late shadows). Writes the pictures and flight.json into `folder` and returns the resolution, the frame rate and times of each leg between two poses, and its GPU passes. `spikes` lists every frame whose interval is over `limit_ms`, with its CPU phases, GPU passes and, for the worst 64, the CPU profiler's dearest scopes per thread. The world's animation is frozen unless `animate`. The grid, gizmo and overlay lines are hidden, the camera returns afterwards, and the viewport keeps its display's pace even in a background window. Answers when the flight is over; the window must not be minimised. With `camera` `play` it flies the free camera of the game Play is running, its player ejected, and the Game tab must be on screen; Play draws one frame a tick at most (the display's refresh). A game built as a library (native gameplay) cannot be flown.",
        input_schema: r#"{"type":"object","required":["folder","keys"],"properties":{"folder":{"type":"string","description":"Where to write: a new or empty folder, absolute or relative to the project."},"keys":{"type":"array","minItems":2,"description":"The poses passed, in order, the first at 0 seconds. The path between them is smooth and does not overshoot.","items":{"type":"object","required":["seconds","x","y","z","yaw","pitch"],"additionalProperties":false,"properties":{"seconds":{"type":"number"},"x":{"type":"number","description":"Eye position, metres."},"y":{"type":"number"},"z":{"type":"number"},"yaw":{"type":"number","description":"Heading in radians. Between two poses it turns the short way round."},"pitch":{"type":"number","description":"Elevation in radians."}}}},"relative":{"type":"boolean","description":"The poses are from the viewport's camera: x metres to its right, y up, z ahead, the angles added to its own. Up is +Y. Default false: world poses, as level_editor_get_camera gives."},"captures":{"type":"array","items":{"type":"number"},"description":"Seconds into the flight whose frames to keep, in order, at most 64. Default none."},"step_seconds":{"type":"number","description":"Fly this much of the path every frame however long a frame takes, so two builds draw the same frames. Default: the wall clock, where a slow frame moves the camera further."},"animate":{"type":"boolean","description":"Let what moves by itself go on moving. Default false: a moving picture and its settled one then differ by the camera's motion alone."},"settle_limit_seconds":{"type":"number","description":"How long a view may take to come to rest before it is taken as it is (the result says so). Default 60."},"timeout_seconds":{"type":"number","description":"How long to wait for the whole flight. Default: enough for every view to use its limit."},"viewport":{"type":"string","description":"Which level's viewport: the path of an open .level file. Omitted: the only open level."},"limit_ms":{"type":"number","description":"A frame whose interval is over this many milliseconds is a spike. Default 16.7."},"camera":{"type":"string","enum":["editor","play"],"description":"Whose camera flies: the level viewport's (default), or the free camera of the game Play is running. With `play`, `relative` poses are from where the editor camera was when Play started."}}}"#,
        annotations: Annotations::WRITES,
        call: viewport_flight,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn arguments(more: &str) -> Result<Arguments, serde_json::Error> {
        serde_json::from_str(&format!(
            r#"{{"folder":"f","keys":[
                {{"seconds":0,"x":0,"y":0,"z":0,"yaw":0,"pitch":0}},
                {{"seconds":2,"x":1,"y":2,"z":3,"yaw":0.5,"pitch":-0.1}}]{more}}}"#
        ))
    }

    #[test]
    fn a_relative_path_starts_at_the_camera_and_goes_where_it_looks() {
        let camera = EditorCameraState {
            position: [10.0, 100.0, -5.0],
            yaw: std::f32::consts::FRAC_PI_2,
            pitch: -0.2,
        };
        let plan = arguments("").unwrap().plan(Some(camera)).unwrap();
        assert_eq!(plan.keys[0].camera.position, camera.position);
        // Looking along +X: ahead is +X, right is +Z.
        let end = plan.keys[1].camera;
        for (got, wanted) in end.position.iter().zip([13.0, 102.0, -4.0]) {
            assert!((got - wanted).abs() < 1e-6, "{:?}", end.position);
        }
        assert!((end.yaw - camera.yaw - 0.5).abs() < 1e-6);
        assert!((end.pitch + 0.3).abs() < 1e-6);
    }

    #[test]
    fn world_poses_are_taken_as_written() {
        let plan = arguments("").unwrap().plan(None).unwrap();
        assert_eq!(plan.keys[1].camera.position, [1.0, 2.0, 3.0]);
        assert_eq!(plan.keys[1].camera.yaw, 0.5);
        assert!(plan.step.is_none() && !plan.animate);
        assert_eq!(plan.limit_ms, 16.7);
    }

    #[test]
    fn a_misspelt_argument_is_refused() {
        assert!(arguments(r#","capture":[1]"#).is_err());
    }

    #[test]
    fn the_wait_covers_every_views_settling_limit() {
        let arguments = arguments(r#","captures":[0.5,1],"settle_limit_seconds":30"#).unwrap();
        let plan = arguments.plan(None).unwrap();
        let patience = arguments.patience(&plan).unwrap();
        assert_eq!(patience, Duration::from_secs(3 * 30 + 8 + 60));
    }

    #[test]
    fn a_folder_with_files_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let fresh = folder.path().join("flight");
        assert_eq!(output_folder(&fresh, None).unwrap(), fresh);
        write(&fresh.join("moving_00.png"), b"old").unwrap();
        assert!(output_folder(&fresh, None)
            .unwrap_err()
            .contains("not empty"));
        assert!(output_folder(Path::new("a"), None).is_err());
    }

    #[test]
    fn pictures_are_encoded_in_their_formats_order() {
        let pixel = |format| {
            let png = encode((1, 1), format, &[1, 2, 3, 255]).unwrap();
            image::load_from_memory(&png).unwrap().to_rgb8()[(0, 0)].0
        };
        assert_eq!(pixel(wgpu::TextureFormat::Rgba8UnormSrgb), [1, 2, 3]);
        assert_eq!(pixel(wgpu::TextureFormat::Bgra8UnormSrgb), [3, 2, 1]);
        assert!(encode((1, 1), wgpu::TextureFormat::Rgba16Float, &[0; 8]).is_err());
    }

    fn editor(viewport: (u32, u32)) -> EditorState {
        let state: EditorState = Arc::new(parking_lot::RwLock::new(crate::LevelEditorState::new()));
        state.write().build.viewport_size = viewport;
        state
    }

    #[test]
    fn a_viewport_that_never_draws_gives_the_flight_back() {
        let plan = arguments("").unwrap().plan(None).unwrap();
        let state = editor((640, 480));
        let (flight, listener) = CameraFlight::new(plan.clone()).unwrap();
        request(&state, Camera::Editor, flight).unwrap();
        let (second, _listener) = CameraFlight::new(plan.clone()).unwrap();
        assert!(request(&state, Camera::Editor, second).is_err());
        let folder = tempfile::tempdir().unwrap();
        // It is not waited for as long as a whole flight may take.
        let (soon, never) = (Duration::from_millis(50), Duration::from_secs(3600));
        let error = collect(
            &state,
            Camera::Editor,
            &listener,
            folder.path(),
            Instant::now(),
            soon,
            never,
        )
        .unwrap_err();
        assert!(error.contains("did not take the flight"), "{error}");
        assert!(state.read().build.pending_flight.is_none());
        // One it took has the whole time: this one is not over in it.
        let (flight, listener) = CameraFlight::new(plan.clone()).unwrap();
        request(&state, Camera::Editor, flight).unwrap();
        let _flying = state.write().build.pending_flight.take();
        let error = collect(
            &state,
            Camera::Editor,
            &listener,
            folder.path(),
            Instant::now(),
            soon,
            soon * 3,
        )
        .unwrap_err();
        assert!(error.contains("was not over"), "{error}");
        // One never drawn is an error at once.
        let (flight, _listener) = CameraFlight::new(plan).unwrap();
        assert!(request(&editor((0, 0)), Camera::Editor, flight).is_err());
    }

    #[test]
    fn the_running_game_takes_its_own_flight() {
        assert_eq!(arguments("").unwrap().camera, Camera::Editor);
        assert_eq!(
            arguments(r#","camera":"play""#).unwrap().camera,
            Camera::Play
        );
        let plan = arguments("").unwrap().plan(None).unwrap();
        // No editor viewport has drawn: the game's frames do not need one.
        let state = editor((0, 0));
        let (flight, _listener) = CameraFlight::new(plan.clone()).unwrap();
        let error = request(&state, Camera::Play, flight).unwrap_err();
        assert!(error.contains("no game is running"), "{error}");
        state.write().play.pie.active = true;
        let (flight, listener) = CameraFlight::new(plan).unwrap();
        request(&state, Camera::Play, flight).unwrap();
        assert!(state.read().build.pending_flight.is_none());
        let folder = tempfile::tempdir().unwrap();
        let soon = Duration::from_millis(50);
        let error = collect(
            &state,
            Camera::Play,
            &listener,
            folder.path(),
            Instant::now(),
            soon,
            soon,
        )
        .unwrap_err();
        assert!(error.contains("Game tab"), "{error}");
        assert!(state.read().play.pie.pending_flight.is_none());
    }

    #[test]
    fn the_input_schema_names_the_arguments() {
        let tool = pulsar_plugins::registered::<McpToolRegistration>()
            .find(|tool| tool.name == "viewport_flight")
            .unwrap();
        let schema: serde_json::Value = serde_json::from_str(tool.input_schema).unwrap();
        let mut named: Vec<&String> = schema["properties"].as_object().unwrap().keys().collect();
        named.sort();
        assert_eq!(
            named,
            [
                "animate",
                "camera",
                "captures",
                "folder",
                "keys",
                "limit_ms",
                "relative",
                "settle_limit_seconds",
                "step_seconds",
                "timeout_seconds",
                "viewport"
            ]
        );
    }
}
