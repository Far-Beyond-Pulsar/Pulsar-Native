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

// The meshes' features register with the renderer as in the editor.
use installed_plugins as _;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use installed_plugins::meshes_plugin::meshes_component::host_part::impostor_runtime;

#[path = "../tests/common/impostor_scene.rs"]
mod impostor_scene;
use impostor_scene::*;

/// Frames for the temporal resolve to settle.
const SETTLE: usize = 96;
/// Frames written.
const CAPTURES: usize = 8;
/// The longest the atlas, or the tracer, may take.
const PATIENCE: Duration = Duration::from_secs(240);

struct Target {
    device: wgpu::Device,
    queue: wgpu::Queue,
    texture: wgpu::Texture,
}

impl Target {
    fn frames(&self, renderer: &mut HelioRenderer, camera: EditorCameraState, frames: usize) {
        let view = self.texture.create_view(&Default::default());
        for frame in 0..frames {
            // A still camera lets the renderer skip frames.
            let yaw = camera.yaw + if frame % 2 == 0 { 1e-4 } else { 0.0 };
            renderer.set_editor_camera_state(EditorCameraState { yaw, ..camera });
            renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
            renderer.render_frame(&self.device, &self.queue, &view, SIZE, SIZE, FORMAT);
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("the device is alive");
        }
    }

    /// Renders until `done`.
    fn until(
        &self,
        renderer: &mut HelioRenderer,
        camera: EditorCameraState,
        what: &str,
        done: impl Fn(&HelioRenderer) -> bool,
    ) -> Result<(), String> {
        let started = Instant::now();
        loop {
            self.frames(renderer, camera, 4);
            if done(renderer) {
                return Ok(());
            }
            if started.elapsed() > PATIENCE {
                return Err(format!("{what} within {} s", PATIENCE.as_secs()));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn write(&self, path: &Path) -> Result<(), String> {
        let color = read_texture(
            &self.device,
            &self.queue,
            &self.texture,
            wgpu::TextureAspect::All,
        );
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_raw(SIZE, SIZE, color)
            .ok_or("a frame of the wrong size")?
            .write_to(&mut png, image::ImageFormat::Png)
            .map_err(|error| error.to_string())?;
        engine_fs::virtual_fs::write_file(path, &png.into_inner())
            .map_err(|error| format!("{}: {error}", path.display()))
    }
}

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

    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("impostor-regress-target"),
        size: wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target = Target {
        device,
        queue,
        texture,
    };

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
