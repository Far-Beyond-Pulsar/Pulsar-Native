//! Impostor frames for the meshes' render regression cases
//! (`plugins/vendor/meshes/regression/cases.toml`): the editor's real renderer
//! over the impostor tests' scenes, the atlas baked afresh, a fixed frame step
//! and no camera jitter.
//!
//! `HELIO_IMPOSTOR_CASE`: `far` (drawn from the atlas), `near` (switched back to
//! the triangles), `shadow` (the impostor casting on a ground through the sun's
//! maps), `traced` (the same with `impostors.traced_shadows`).
//! `HELIO_IMPOSTOR_PROJECT`: a folder for the project and its atlas cache, emptied.
//! `HELIO_CAPTURE`: `<path>.png`, written as `<path>_000.png` onwards.

#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "an example run from a terminal: what it prints is its report"
)]

// The meshes' features register with the renderer as in the editor.
use installed_plugins as _;

use std::path::PathBuf;

use engine_backend::subsystems::render::HelioRenderer;
use installed_plugins::meshes_plugin::meshes_component::host_part::impostor_runtime;

#[path = "../tests/common/mod.rs"]
mod common;
use common::impostor_scene::*;
use common::regress_target::Target;

/// Frames for the temporal resolve to settle.
const SETTLE: usize = 96;
/// Frames written.
const CAPTURES: usize = 8;
fn run() -> Result<(), String> {
    let variable = |name: &str| std::env::var(name).map_err(|_| format!("{name} is not set"));
    let case = variable("HELIO_IMPOSTOR_CASE")?;
    let project = PathBuf::from(variable("HELIO_IMPOSTOR_PROJECT")?);
    let capture = PathBuf::from(variable("HELIO_CAPTURE")?);
    let (radii, shadowed, traced) = match case.as_str() {
        "far" => (6.0, false, false),
        "near" => (1.6, false, false),
        "shadow" => (6.0, true, false),
        "traced" => (6.0, true, true),
        other => return Err(format!("no case {other:?}")),
    };

    let (device, queue) = device().ok_or("there is no GPU adapter")?;
    // Only the run's own folder, and only what an earlier run put there.
    let _ = engine_fs::virtual_fs::delete_path(&project);
    engine_fs::virtual_fs::create_dir_all(&project).map_err(|error| error.to_string())?;
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.to_string_lossy().into_owned());

    let target = Target::new(device, queue, SIZE);

    let _setting = traced_shadows(traced);
    let camera = camera(radii);
    let state = if shadowed {
        shadowed_scene(true)
    } else {
        scene(lumpy_mesh(true))
    };
    let mut renderer = HelioRenderer::new(state.scene.shared_scene());
    renderer.set_editor_camera_state(camera);
    renderer
        .editor_mailbox()
        .set_render_pipeline(Some(shipped_pipeline()));
    renderer.set_camera_jitter_override(Some([0.0, 0.0]));
    renderer.set_frame_delta_override(Some(1.0 / 60.0));
    // The case measures the scene: a grid on the ground is two surfaces at one
    // height, drawn on one GPU and not on another.
    renderer.editor_mailbox().set_viewport_grid(false);

    target.until(
        &mut renderer,
        camera,
        "the atlas was not resident",
        |renderer| impostor_runtime(renderer).is_some_and(|runtime| !runtime.ready().is_empty()),
    )?;
    if traced {
        target.until(
            &mut renderer,
            camera,
            "the caster was not traced",
            |renderer| {
                let stat = |name| {
                    renderer
                        .frame_stats()
                        .and_then(|stats| stats.get(name))
                        .unwrap_or(0)
                };
                stat("impostors.traced_casters") == 1 && stat("impostors.traced_image_bytes") > 0
            },
        )?;
    }
    target.frames(&mut renderer, camera, SETTLE);

    let stem = capture
        .file_stem()
        .ok_or("HELIO_CAPTURE names no file")?
        .to_string_lossy()
        .into_owned();
    for index in 0..CAPTURES {
        // Two frames a capture: the camera is where it was for the last one.
        target.frames(&mut renderer, camera, 2);
        target.write(&capture.with_file_name(format!("{stem}_{index:03}.png")))?;
    }
    println!("impostor_regress: {case}: {CAPTURES} frames written");
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("impostor_regress: {error}");
        std::process::exit(1);
    }
}
