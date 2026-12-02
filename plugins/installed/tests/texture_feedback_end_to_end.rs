//! The texture feedback through the real frame path, headless: a project's
//! level is loaded as the editor loads it, its textures stream in, and the
//! frames the editor's renderer draws (`HelioRenderer::render_frame`) run the
//! materials' host part, the kinds' feedback passes, the readback ring, the
//! engine's decode and `helio_component::texture_demand::submit`, which trims
//! a texture the views do not need in its own slot. The test shows the result
//! the whole way down: the textures' resident bytes fall below what they take
//! at full detail, with the detail bias untouched (the budget is far off), so
//! only demand can have done it.
//!
//! It needs a project with textured meshes: `FEEDBACK_PROJECT` and
//! `FEEDBACK_LEVEL` (a level file), else the voxel reference project's Coin
//! Town level when it is on this machine, else it skips. `FEEDBACK_SECONDS`
//! (default 40) is how long it runs. It also prints the frame times
//! (`FEEDBACK_FRAMES median ... mean ...`), which an A/B between builds
//! compares (`helio_mats::feedback::PERIOD`).

use installed_plugins as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_backend::scene::RuntimeLevel;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};

const SIZE: u32 = 960;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

fn project() -> Option<(PathBuf, PathBuf)> {
    if let (Ok(project), Ok(level)) = (std::env::var("FEEDBACK_PROJECT"), std::env::var("FEEDBACK_LEVEL")) {
        return Some((project.into(), level.into()));
    }
    let project = PathBuf::from(r"C:\Users\redst\Downloads\voxel-reference-project");
    let level = project.join("scene").join("coin_town.level");
    (level.exists()).then_some((project, level))
}

fn totals() -> pulsar_scenedb::gpu::shared_textures::TextureTotals {
    pulsar_scenedb::gpu::shared_textures::totals()
}

#[test]
fn demand_measured_by_the_feedback_passes_trims_resident_textures() {
    let Some((project, level)) = project() else {
        eprintln!("FEEDBACK_PROJECT/FEEDBACK_LEVEL unset and no reference project; skipping");
        return;
    };
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        assert!(std::env::var("PULSAR_REQUIRE_GPU").as_deref() != Ok("1"), "no adapter");
        eprintln!("no adapter; skipping");
        return;
    };
    let features = helio::required_wgpu_features(adapter.features());
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("feedback end to end"),
        required_features: features,
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        experimental_features: helio::required_experimental_features(features),
        ..Default::default()
    }))
    .unwrap();
    let errors = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    {
        let errors = Arc::clone(&errors);
        device.on_uncaptured_error(Arc::new(move |error| {
            errors.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            eprintln!("FEEDBACK WGPU ERROR: {error}");
        }));
    }
    let (device, queue) = (Arc::new(device), Arc::new(queue));

    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.display().to_string());
    let prepared = RuntimeLevel::prepare_for_project(Path::new(&level)).expect("level prepares");
    let camera = prepared.editor_camera();
    let scene: engine_backend::scene::SharedScene =
        Arc::new(parking_lot::RwLock::new(engine_backend::scene::new_scene()));
    RuntimeLevel::apply_prepared(prepared, &mut scene.write().world).expect("level applies");

    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("feedback target"),
        size: wgpu::Extent3d { width: SIZE, height: SIZE, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    let mut renderer = HelioRenderer::new(Arc::clone(&scene));
    {
        use engine_backend::subsystems::render::helio_renderer::pipelines;
        renderer
            .editor_mailbox()
            .set_render_pipeline(Some(pipelines::migrate_pipeline_id(
                pipelines::LEGACY_DEFAULT_PIPELINE.to_string(),
            )));
    }
    if let Some(camera) = camera {
        renderer.set_editor_camera_state(EditorCameraState {
            position: camera.position,
            yaw: camera.yaw,
            pitch: camera.pitch,
        });
    }

    let seconds: u64 = std::env::var("FEEDBACK_SECONDS").ok().and_then(|s| s.parse().ok()).unwrap_or(40);
    let start = Instant::now();
    let mut last_report = Instant::now();
    let mut times: Vec<f32> = Vec::new();
    let mut peak_resident = 0u64;
    let mut peak_native = 0u64;
    while start.elapsed() < Duration::from_secs(seconds) {
        let frame_start = Instant::now();
        renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
        renderer.render_frame(&device, &queue, &view, SIZE, SIZE, FORMAT);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        times.push(frame_start.elapsed().as_secs_f32() * 1000.0);
        let now = totals();
        peak_resident = peak_resident.max(now.resident_bytes);
        peak_native = peak_native.max(now.native_bytes);
        if last_report.elapsed() > Duration::from_secs(5) {
            last_report = Instant::now();
            eprintln!(
                "FEEDBACK t={:.0}s native={} MiB resident={} MiB (peak {} MiB) bias={}",
                start.elapsed().as_secs_f32(),
                now.native_bytes >> 20,
                now.resident_bytes >> 20,
                peak_resident >> 20,
                helio_component::texture_detail::detail_bias(),
            );
        }
    }
    let end = totals();
    let warm = times.len().min(60);
    let mut steady: Vec<f32> = times[warm..].to_vec();
    steady.sort_by(f32::total_cmp);
    let mean = steady.iter().sum::<f32>() / steady.len().max(1) as f32;
    eprintln!(
        "FEEDBACK_FRAMES median={:.3} p99={:.3} mean={:.3} frames={} native={} MiB resident={} MiB peak_resident={} MiB",
        steady[steady.len() / 2],
        steady[(steady.len() * 99 / 100).min(steady.len() - 1)],
        mean,
        steady.len(),
        end.native_bytes >> 20,
        end.resident_bytes >> 20,
        peak_resident >> 20,
    );
    assert_eq!(errors.load(std::sync::atomic::Ordering::Relaxed), 0, "wgpu errors while rendering");
    assert!(end.native_bytes > 0, "the level holds textures");
    assert!(
        end.resident_bytes < end.native_bytes,
        "demand trimmed nothing: resident {} of native {}",
        end.resident_bytes,
        end.native_bytes
    );
}
