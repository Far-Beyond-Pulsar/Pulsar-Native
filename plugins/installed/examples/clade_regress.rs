//! Clade frames for the meshes' render regression case
//! (`plugins/vendor/meshes/regression/cases.toml`): the editor's real renderer over one stored
//! foliage layer drawing its near plants as Clades, the plant generated and cooked in the run
//! (`tests/common/clade_plant.rs`), no wind, a fixed frame step and no camera jitter.
//!
//! Four cameras, frames `<pose>_000.png` onwards: `far` just past the hand-over (the impostor
//! alone), `band` inside the hand-over's dissolve (real parts and impostor together), `near` at a
//! quarter of the hand-over (real parts), `under` looking straight up into the crown.
//!
//! `HELIO_CLADE_PROJECT`: a folder for the project and its caches, emptied.
//! `HELIO_CLADE_CAPTURE`: the folder the frames are written into.

#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "an example run from a terminal: what it prints is its report"
)]

// The meshes' and foliage's features register with the renderer as in the editor.
use installed_plugins as _;

use std::path::PathBuf;

use engine_backend::scene::SceneWorldExt;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use engine_state::settings::ConfigValue;
use helio_foliage_api::stats::{STORED_AS_IMPOSTORS, STORED_LISTED, STORED_VG_INSTANCES};
use installed_plugins::foliage_plugin::foliage_component::FoliageVolume;
use installed_plugins::meshes_plugin::meshes_component::host_part::impostor_runtime;
use ui_level_editor::scene_edit::Transform;
use ui_level_editor::LevelEditorState;

#[path = "../tests/common/mod.rs"]
mod common;
use common::clade_plant;
use common::impostor_scene::{add_object, add_sun, device, shipped_pipeline};
use common::regress_target::Target;

/// Frames for the temporal resolve and the cluster stream to settle at a camera.
const SETTLE: usize = 96;
/// Frames written at a camera.
const CAPTURES: usize = 8;
/// Looks in a row (four frames each) the counters must hold still.
const STILL: usize = 8;

struct Pose {
    name: &'static str,
    camera: EditorCameraState,
    /// The subject tree is drawn as real parts.
    parts: bool,
}

fn look(from: [f64; 3], to: [f64; 3]) -> EditorCameraState {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    EditorCameraState {
        position: from,
        yaw: d[0].atan2(-d[2]) as f32,
        pitch: d[1].atan2(d[0].hypot(d[2])) as f32,
    }
}

fn poses(stand: &clade_plant::Stand, fov_y: f32) -> [Pose; 4] {
    let handover = stand.handover(fov_y);
    let middle = f64::from(stand.height) * 0.55;
    let level = |distance: f64| look([0.0, middle, distance], [0.0, middle, 0.0]);
    [
        Pose {
            name: "far",
            camera: level(handover * 1.15),
            parts: false,
        },
        Pose {
            name: "band",
            camera: level(handover / (1.0 + clade_plant::DISSOLVE_BAND * 0.5)),
            parts: true,
        },
        Pose {
            name: "near",
            camera: level(handover * 0.25),
            parts: true,
        },
        Pose {
            name: "under",
            // Beside the trunk, 89 degrees up: the fly camera's pitch limit.
            camera: EditorCameraState {
                position: [0.5, 1.2, 0.0],
                yaw: 0.0,
                pitch: 1.553,
            },
            parts: true,
        },
    ]
}

/// The level: the sun and the stored layer drawing its near plants with virtual geometry.
fn level() -> Result<LevelEditorState, String> {
    let mut state = LevelEditorState::new();
    let id = add_object(&mut state, "stand");
    {
        let mut world = state.scene.world_mut();
        let object = world.entity_for(&id).ok_or("the stand object")?;
        let layer = FoliageVolume {
            file: clade_plant::STAND_FILE.into(),
            enabled: true,
            ..Default::default()
        };
        let entity = pulsar_world_registry::attach_value(&mut world, object, layer)
            .map_err(|error| format!("the stored layer was not attached: {error:?}"))?;
        // Through the class's write path: its property_written hook binds the file.
        pulsar_world_registry::values::set_world_component_property(
            "FoliageVolume",
            &mut world,
            entity,
            "virtual_geometry",
            Box::new(true),
        )
        .map_err(|_| "virtual_geometry was not set")?;
    }
    let mut sun = Transform::default();
    sun.rotation = [-50.0, 35.0, 0.0];
    add_sun(&mut state, sun);
    Ok(state)
}

fn stat(renderer: &HelioRenderer, name: &'static str) -> u64 {
    renderer
        .frame_stats()
        .and_then(|stats| stats.get(name))
        .unwrap_or(0)
}

/// Renders at the pose until the subject is drawn as the pose expects and the counters hold.
fn land(target: &Target, renderer: &mut HelioRenderer, pose: &Pose) -> Result<(), String> {
    let mut last = [0; 3];
    let mut still = 0;
    target.until(
        renderer,
        pose.camera,
        &format!("{}: the stand did not land", pose.name),
        |renderer| {
            let now = [STORED_LISTED, STORED_AS_IMPOSTORS, STORED_VG_INSTANCES]
                .map(|name| stat(renderer, name));
            still = if now == last { still + 1 } else { 0 };
            last = now;
            // Past the hand-over nothing is a Clade; nearer, the subject must be one.
            now[0] > 0 && (now[2] > 0) == pose.parts && still >= STILL
        },
    )?;
    println!(
        "clade_regress: {}: listed {}, as impostors {}, virtual geometry instances {}",
        pose.name, last[0], last[1], last[2]
    );
    Ok(())
}

fn run() -> Result<(), String> {
    let variable = |name: &str| std::env::var(name).map_err(|_| format!("{name} is not set"));
    let project = PathBuf::from(variable("HELIO_CLADE_PROJECT")?);
    let capture = PathBuf::from(variable("HELIO_CLADE_CAPTURE")?);

    let (device, queue) = device().ok_or("there is no GPU adapter")?;
    // Only the run's own folder, and only what an earlier run put there.
    let _ = engine_fs::virtual_fs::delete_path(&project);
    engine_fs::virtual_fs::create_dir_all(&project).map_err(|error| error.to_string())?;
    engine_state::EngineContext::new().set_global();
    pulsar_settings::register_all_settings(engine_state::global_config());
    engine_state::set_project_path(project.to_string_lossy().into_owned());
    for (key, value) in [
        ("switch_size", ConfigValue::Int(clade_plant::SWITCH_SIZE)),
        (
            "dissolve_band",
            ConfigValue::Float(clade_plant::DISSOLVE_BAND),
        ),
    ] {
        engine_state::settings::renderer_settings::set(
            engine_state::global_config(),
            "impostors",
            key,
            value,
        )
        .map_err(|error| format!("impostors.{key}: {error:?}"))?;
    }
    let stand = clade_plant::write(&project)?;
    let target = Target::new(device, queue, clade_plant::SIZE);

    let state = level()?;
    let mut renderer = HelioRenderer::new(state.scene.shared_scene());
    renderer
        .editor_mailbox()
        .set_render_pipeline(Some(shipped_pipeline()));
    renderer.editor_mailbox().set_viewport_realtime(false);
    renderer.set_camera_jitter_override(Some([0.0, 0.0]));
    renderer.set_frame_delta_override(Some(1.0 / 60.0));

    // The first frames build the renderer; then its field of view places the cameras.
    let first = poses(&stand, std::f32::consts::FRAC_PI_4);
    renderer.set_editor_camera_state(first[0].camera);
    target.frames(&mut renderer, first[0].camera, 4);
    let poses = poses(&stand, renderer.drawn_fov_y());
    // The atlas is baked from a far camera, the Clade cooked and streamed from a near one.
    target.until(
        &mut renderer,
        poses[0].camera,
        "the atlas was not resident",
        |renderer| impostor_runtime(renderer).is_some_and(|runtime| !runtime.ready().is_empty()),
    )?;

    for pose in &poses {
        land(&target, &mut renderer, pose)?;
        target.frames(&mut renderer, pose.camera, SETTLE);
        for index in 0..CAPTURES {
            // Two frames a capture: the camera is where it was for the last one.
            target.frames(&mut renderer, pose.camera, 2);
            target.write(&capture.join(format!("{}_{index:03}.png", pose.name)))?;
        }
    }
    println!(
        "clade_regress: {} frames written at each of {} cameras",
        CAPTURES,
        poses.len()
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("clade_regress: {error}");
        std::process::exit(1);
    }
}
