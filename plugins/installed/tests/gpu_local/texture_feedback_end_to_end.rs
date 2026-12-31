//! The texture feedback through the real frame path, headless: a project's
//! level is loaded as the editor loads it, its textures stream in, and the
//! frames the editor's renderer draws (`HelioRenderer::render_frame`) run the
//! materials' host part, the kinds' feedback passes, the readback ring, the
//! engine's decode and `helio_textures::texture_demand::submit`, which trims
//! a texture the views do not need in its own slot. The test shows the result
//! the whole way down: textures a view named are held from a level past the
//! budget's detail bias (the texture table's own rows, `helio_textures::texture_report`),
//! so only demand can have done it.
//!
//! It needs a project with textured meshes: `FEEDBACK_PROJECT` and
//! `FEEDBACK_LEVEL` (a level file), else the voxel reference project's Coin
//! Town level when it is on this machine, else it skips. It runs for at least
//! `FEEDBACK_SECONDS` (default 40), and on until the level's textures have
//! stopped arriving (the reference level streams about 8 GiB, which takes
//! longer than that; demand trims them once they are in). It also prints the frame times
//! (`FEEDBACK_FRAMES median ... mean ...`), which an A/B between builds
//! compares (`FEEDBACK_OFF=1` runs it with the feedback passes off, `texture_feedback.enabled`).

use crate::common::session::session;

use installed_plugins as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_backend::scene::RuntimeLevel;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};

const SIZE: u32 = 960;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

fn project() -> Option<(PathBuf, PathBuf)> {
    if let (Ok(project), Ok(level)) = (
        std::env::var("FEEDBACK_PROJECT"),
        std::env::var("FEEDBACK_LEVEL"),
    ) {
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
    let _session = session();
    let Some((project, level)) = project() else {
        eprintln!("FEEDBACK_PROJECT/FEEDBACK_LEVEL unset and no reference project; skipping");
        return;
    };
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        assert!(
            std::env::var("PULSAR_REQUIRE_GPU").as_deref() != Ok("1"),
            "no adapter"
        );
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
    // `FEEDBACK_OFF=1`: the project's `texture_feedback.enabled` is off, for the A/B of the
    // passes' cost on a real scene (the demand then never arrives, so nothing is trimmed).
    if std::env::var("FEEDBACK_OFF").as_deref() == Ok("1") {
        let config = engine_state::settings::global_config();
        pulsar_settings::project::rendering::register(config);
        config
            .owner_handle(engine_state::settings::NS_PROJECT, "texture_feedback")
            .expect("the texture feedback settings are registered")
            .set("enabled", false)
            .expect("set");
    }
    engine_state::set_project_path(project.display().to_string());
    let prepared = RuntimeLevel::prepare_for_project(Path::new(&level)).expect("level prepares");
    let camera = prepared.editor_camera();
    let scene: engine_backend::scene::SharedScene =
        Arc::new(parking_lot::RwLock::new(engine_backend::scene::new_scene()));
    RuntimeLevel::apply_prepared(prepared, &mut scene.write().world).expect("level applies");

    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("feedback target"),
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
        texture_binding_view_dimension: None,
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

    let seconds: u64 = std::env::var("FEEDBACK_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(40);
    let start = Instant::now();
    let mut last_report = Instant::now();
    let mut times: Vec<f32> = Vec::new();
    let mut peak_resident = 0u64;
    let mut peak_native = 0u64;
    // When the textures last grew past their peak: the level is still loading
    // while they do.
    let mut grew = Instant::now();
    while start.elapsed() < Duration::from_secs(seconds)
        || (grew.elapsed() < Duration::from_secs(20) && start.elapsed() < Duration::from_secs(600))
    {
        let frame_start = Instant::now();
        renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
        renderer.render_frame(&device, &queue, &view, SIZE, SIZE, FORMAT);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        times.push(frame_start.elapsed().as_secs_f32() * 1000.0);
        let now = totals();
        peak_resident = peak_resident.max(now.resident_bytes);
        if now.native_bytes > peak_native {
            peak_native = now.native_bytes;
            grew = Instant::now();
        }
        if last_report.elapsed() > Duration::from_secs(5) {
            last_report = Instant::now();
            eprintln!(
                "FEEDBACK t={:.0}s native={} MiB resident={} MiB (peak {} MiB) bias={}",
                start.elapsed().as_secs_f32(),
                now.native_bytes >> 20,
                now.resident_bytes >> 20,
                peak_resident >> 20,
                helio_textures::texture_detail::detail_bias(),
            );
        }
    }
    let end = totals();
    // The last third of the run: the scene has loaded, and (feedback on) the textures have
    // been trimmed, so this is the steady state an A/B compares.
    let mut late: Vec<f32> = times[times.len() * 2 / 3..].to_vec();
    late.sort_by(f32::total_cmp);
    if !late.is_empty() {
        eprintln!(
            "FEEDBACK_LATE median={:.3} p99={:.3} mean={:.3} frames={}",
            late[late.len() / 2],
            late[(late.len() * 99 / 100).min(late.len() - 1)],
            late.iter().sum::<f32>() / late.len() as f32,
            late.len()
        );
    }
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
    assert_eq!(
        errors.load(std::sync::atomic::Ordering::Relaxed),
        0,
        "wgpu errors while rendering"
    );
    assert!(end.native_bytes > 0, "the level holds textures");
    if std::env::var("FEEDBACK_OFF").as_deref() == Ok("1") {
        eprintln!(
            "FEEDBACK_OFF: nothing is measured, so nothing is trimmed (resident {} of native {})",
            end.resident_bytes, end.native_bytes
        );
        return;
    }
    // The totals are not comparable here (native bytes are counted as the cook's format
    // at the base level, resident bytes as the GPU texture with its chain), so the check
    // is the table's own: a texture some view named is held from a level past the first.
    let report = helio_textures::texture_report::snapshot();
    let demanded = report
        .rows
        .iter()
        .filter(|row| row.demand.is_some())
        .count();
    // Strict: the budget's detail bias drops the same levels from every texture; a texture
    // held from a level past it was trimmed by what a view needs.
    let bias = helio_textures::texture_detail::detail_bias();
    let trimmed = report
        .rows
        .iter()
        .filter(|row| row.first_level.unwrap_or(0) > bias)
        .count();
    eprintln!(
        "FEEDBACK_TABLE textures={} demanded={demanded} trimmed_past_the_bias={trimmed} bias={bias}",
        report.rows.len()
    );
    assert!(
        demanded > 0,
        "no texture was named by a view: the feedback measured nothing"
    );
    assert!(
        trimmed > 0,
        "demand named {demanded} textures and trimmed none of them"
    );
}
