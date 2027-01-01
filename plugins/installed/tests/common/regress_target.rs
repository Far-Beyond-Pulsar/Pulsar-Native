//! The offscreen target the render regression examples draw the editor's renderer into.

use std::path::Path;
use std::time::{Duration, Instant};

use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};

use super::impostor_scene::{read_texture, FORMAT};

/// The longest a landing (an atlas, a cooked plant, a tracer) may take.
const PATIENCE: Duration = Duration::from_secs(240);

pub struct Target {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub texture: wgpu::Texture,
    pub size: u32,
}

impl Target {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue, size: u32) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("render-regress-target"),
            size: wgpu::Extent3d {
                width: size,
                height: size,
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
        Self {
            device,
            queue,
            texture,
            size,
        }
    }

    pub fn frames(&self, renderer: &mut HelioRenderer, camera: EditorCameraState, frames: usize) {
        let view = self.texture.create_view(&Default::default());
        for frame in 0..frames {
            // A still camera lets the renderer skip frames.
            let yaw = camera.yaw + if frame % 2 == 0 { 1e-4 } else { 0.0 };
            renderer.set_editor_camera_state(EditorCameraState { yaw, ..camera });
            renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
            renderer.render_frame(
                &self.device,
                &self.queue,
                &view,
                self.size,
                self.size,
                FORMAT,
            );
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("the device is alive");
        }
    }

    /// Renders until `done`.
    pub fn until(
        &self,
        renderer: &mut HelioRenderer,
        camera: EditorCameraState,
        what: &str,
        mut done: impl FnMut(&HelioRenderer) -> bool,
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

    /// The frame as rows of RGBA pixels.
    pub fn pixels(&self) -> Vec<u8> {
        read_texture(
            &self.device,
            &self.queue,
            &self.texture,
            wgpu::TextureAspect::All,
        )
    }

    pub fn write(&self, path: &Path) -> Result<(), String> {
        let color = self.pixels();
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_raw(self.size, self.size, color)
            .ok_or("a frame of the wrong size")?
            .write_to(&mut png, image::ImageFormat::Png)
            .map_err(|error| error.to_string())?;
        engine_fs::virtual_fs::write_file(path, &png.into_inner())
            .map_err(|error| format!("{}: {error}", path.display()))
    }
}
