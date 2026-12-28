//! An offscreen output with an asynchronous readback (thumbnails, captures).
use super::{global, FrameTarget};
use crate::gpu::{TextureCopy, TextureReadback};

/// An offscreen output: a texture on the engine's device, read back without
/// blocking the frame (thumbnails, captures). [`OffscreenTarget::take_image`]
/// returns the last frame's pixels once its copy finished.
pub struct OffscreenTarget {
    device: wgpu::Device,
    queue: wgpu::Queue,
    format: wgpu::TextureFormat,
    size: (u32, u32),
    texture: wgpu::Texture,
    readback: TextureReadback,
}

impl OffscreenTarget {
    /// A `width` x `height` RGBA8 (sRGB) output on the engine's device.
    pub fn new(width: u32, height: u32) -> Option<Self> {
        let (device, queue) = global().device()?;
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Offscreen runtime output"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let readback = TextureReadback::new(&device, "Offscreen runtime readback", (width, height));
        Some(Self {
            device,
            queue,
            format,
            size: (width, height),
            texture,
            readback,
        })
    }

    /// The last frame's RGBA8 pixels (tightly packed rows), once its readback
    /// finished; `None` before. The device is polled without waiting.
    pub fn take_image(&self) -> Option<Vec<u8>> {
        let _ = self.device.poll(wgpu::PollType::Poll);
        match self.readback.take() {
            TextureCopy::Ready(pixels) => Some(pixels),
            _ => None,
        }
    }
}

impl FrameTarget for OffscreenTarget {
    fn device(&self) -> wgpu::Device {
        self.device.clone()
    }

    fn queue(&self) -> wgpu::Queue {
        self.queue.clone()
    }

    fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn ready(&self) -> bool {
        if !self.readback.is_pending() {
            return true;
        }
        // The readback ends in a callback that runs only when the device is
        // polled or submitted to. With nothing else drawing and no
        // `take_image` caller, asking here is what lets the next frame start.
        let _ = self.device.poll(wgpu::PollType::Poll);
        !self.readback.is_pending()
    }

    fn draw(
        &self,
        draw: &mut dyn FnMut(&wgpu::TextureView, u32, u32) -> Option<wgpu::SubmissionIndex>,
    ) -> bool {
        let view = self.texture.create_view(&Default::default());
        let (width, height) = self.size;
        if draw(&view, width, height).is_none() {
            return false;
        }
        self.readback.copy(&self.device, &self.queue, &self.texture);
        true
    }
}
