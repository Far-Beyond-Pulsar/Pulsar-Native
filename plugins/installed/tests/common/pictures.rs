//! A level drawn small by the editor's headless `HelioRenderer`, and its
//! picture.

use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use std::time::{Duration, Instant};
use ui_level_editor::LevelEditorState;

pub const SIDE: u32 = 256;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// A device as the engine asks for one; `None` without an adapter. A software
/// one will do.
pub fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    let features = helio::required_wgpu_features(helio::usable_adapter_features(&adapter));
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        experimental_features: helio::required_experimental_features(features),
        ..Default::default()
    }))
    .ok()
}

fn read(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<[u8; 4]> {
    // 1024 bytes a row: aligned as the copy asks.
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(SIDE * SIDE * 4),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(SIDE * 4),
                rows_per_image: None,
            },
        },
        texture.size(),
    );
    queue.submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let mapped = buffer.slice(..).get_mapped_range().expect("mapped");
    mapped
        .chunks_exact(4)
        .map(|p| [p[0], p[1], p[2], p[3]])
        .collect()
}

/// The picture `state` settles on from `position`, looking along -Z, as rows
/// of [`SIDE`] pixels. Assets load off the frame and are waited for.
pub fn picture(
    gpu: &(wgpu::Device, wgpu::Queue),
    state: &LevelEditorState,
    position: [f64; 3],
) -> Vec<[u8; 4]> {
    debug_picture(gpu, state, position, 0, 16)
}

/// How long the renderer's pipelines may take to compile.
const PATIENCE: Duration = Duration::from_secs(270);

/// [`picture`] in the debug view `mode`, after `frames` frames with every
/// pipeline there: they compile beside the frames, which draw without them.
pub fn debug_picture(
    (device, queue): &(wgpu::Device, wgpu::Queue),
    state: &LevelEditorState,
    position: [f64; 3],
    mode: u32,
    frames: usize,
) -> Vec<[u8; 4]> {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("picture"),
        size: wgpu::Extent3d {
            width: SIDE,
            height: SIDE,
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
    let mut renderer = HelioRenderer::new(state.scene.shared_scene());
    renderer.set_editor_camera_state(EditorCameraState {
        position,
        yaw: 0.0,
        pitch: 0.0,
    });
    let pipeline = pipelines::migrate_pipeline_id(pipelines::LEGACY_DEFAULT_PIPELINE.to_string());
    renderer
        .editor_mailbox()
        .set_render_pipeline(Some(pipeline));
    renderer.editor_mailbox().set_viewport_debug_mode(mode);
    let started = Instant::now();
    let mut drawn = 0;
    while drawn < frames {
        let quiet = helio_core::compile::in_flight() == 0;
        let asked = helio_core::compile::started();
        renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
        let _ = renderer.render_frame(device, queue, &view, SIDE, SIDE, FORMAT);
        let loaded = state
            .scene
            .world_mut()
            .resolve_assets_blocking(Duration::from_secs(30));
        assert!(loaded, "the level's assets did not load");
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        drawn = if quiet && helio_core::compile::started() == asked {
            drawn + 1
        } else {
            0
        };
        assert!(
            started.elapsed() < PATIENCE,
            "pipelines still compile after {PATIENCE:?}"
        );
    }
    read(device, queue, &texture)
}
