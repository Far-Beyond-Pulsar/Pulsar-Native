//! A level as the editor draws it, read back as a picture.

use std::time::{Duration, Instant};

use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use ui_level_editor::LevelEditorState;

pub const WIDTH: u32 = 640;
pub const HEIGHT: u32 = 360;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

pub struct Screen {
    device: wgpu::Device,
    queue: wgpu::Queue,
    target: wgpu::Texture,
}

impl Screen {
    pub fn new() -> Option<Self> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        // Lavapipe (Mesa 25.2) crashes in the water's underwater shaders,
        // which run until the GPU has said the eye is out of the water.
        if adapter.get_info().device_type == wgpu::DeviceType::Cpu {
            return None;
        }
        let features = helio::usable_adapter_features(&adapter);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: helio::required_wgpu_features(features),
            required_limits: helio::required_wgpu_limits(adapter.limits()),
            experimental_features: helio::required_experimental_features(features),
            ..Default::default()
        }))
        .ok()?;
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("screen-target"),
            size: wgpu::Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        Some(Self {
            device,
            queue,
            target,
        })
    }

    /// The level as it stands (with `SCREEN_DUMP_DIR`, written there as a PNG).
    /// Its assets load and its pipelines compile off
    /// the frame, so the frames that count towards settling come after both.
    pub fn frame(
        &self,
        level: &LevelEditorState,
        renderer: &mut HelioRenderer,
        name: &str,
    ) -> image::RgbaImage {
        let view = self.target.create_view(&Default::default());
        let started = Instant::now();
        let mut settled = 0;
        while settled <= renderer.capture_settling_frames() {
            assert!(
                started.elapsed() < Duration::from_secs(600),
                "{name}: still loading or compiling after ten minutes"
            );
            renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
            renderer.render_frame(&self.device, &self.queue, &view, WIDTH, HEIGHT, FORMAT);
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
            let loading = level.scene.world().asset_work_pending();
            settled = if loading || helio_core::compile::in_flight() > 0 {
                0
            } else {
                settled + 1
            };
        }
        let row = (WIDTH * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("screen-readback"),
            size: u64::from(row * HEIGHT),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            self.target.size(),
        );
        self.queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |mapped| mapped.expect("it maps"));
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let bytes: Vec<u8> = slice
            .get_mapped_range()
            .expect("mapped")
            .chunks_exact(row as usize)
            .flat_map(|line| &line[..WIDTH as usize * 4])
            .copied()
            .collect();
        let image = image::RgbaImage::from_raw(WIDTH, HEIGHT, bytes).expect("a whole frame");
        if let Some(folder) = std::env::var_os("SCREEN_DUMP_DIR") {
            let path = std::path::Path::new(&folder).join(format!("{name}.png"));
            image.save(path).expect("the frame is written");
        }
        image
    }
}

/// The engine as a level needs it, and a renderer that looks at one.
pub fn stage(level: &LevelEditorState, camera: EditorCameraState) -> HelioRenderer {
    let mut renderer = HelioRenderer::new(level.scene.shared_scene());
    renderer.set_editor_camera_state(camera);
    renderer.editor_mailbox().set_viewport_grid(false);
    renderer
        .editor_mailbox()
        .set_render_pipeline(Some(pipelines::migrate_pipeline_id(
            pipelines::LEGACY_DEFAULT_PIPELINE.to_string(),
        )));
    renderer
}

pub fn screen() -> Option<Screen> {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_test_writer()
        .try_init();
    let screen = Screen::new();
    if screen.is_none() {
        eprintln!("skipping: no hardware GPU");
    }
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(env!("CARGO_MANIFEST_DIR").to_string());
    screen
}

/// How many of the pixels in a part of the frame differ. The part is in
/// hundredths of the frame: left, top, right, bottom.
pub fn changed(a: &image::RgbaImage, b: &image::RgbaImage, part: [u32; 4]) -> f64 {
    let [left, top, right, bottom] = part;
    let (mut differ, mut all) = (0, 0);
    for y in top * HEIGHT / 100..bottom * HEIGHT / 100 {
        for x in left * WIDTH / 100..right * WIDTH / 100 {
            let (a, b) = (a.get_pixel(x, y), b.get_pixel(x, y));
            let apart: u32 = (0..3).map(|c| u32::from(a[c].abs_diff(b[c]))).sum();
            differ += u32::from(apart > 9);
            all += 1;
        }
    }
    f64::from(differ) / f64::from(all)
}
