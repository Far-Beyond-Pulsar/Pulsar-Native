//! The desktop's view of the headset: a small copy of the left eye, made a
//! few times a second, which the viewport shows instead of drawing the level
//! a third time.

use std::time::{Duration, Instant};

use engine_backend::services::render_runtimes::{HeadsetClaim, Picture};
use engine_backend::subsystems::render::picture_blit::PictureBlit;

use super::eyes::{Gpu, Targets};

/// How often the desktop's copy is made.
const EVERY: Duration = Duration::from_millis(33);
/// The copy is this fraction of the eye's width and height.
const SHRINK: u32 = 2;

pub(super) struct Mirror {
    claim: HeadsetClaim,
    blit: PictureBlit,
    picture: Picture,
    made: Option<Instant>,
}

impl Mirror {
    pub fn new(claim: HeadsetClaim, gpu: Gpu<'_>, eye: [u32; 2]) -> Self {
        let size = eye.map(|edge| (edge / SHRINK).max(1));
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let view = gpu
            .device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("Headset mirror"),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                // COPY_SRC: for tests and captures to read it.
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&Default::default());
        Self {
            claim,
            blit: PictureBlit::new(gpu.device, format),
            picture: Picture { view, size },
            made: None,
        }
    }

    #[cfg(test)]
    pub fn picture(&self) -> &Picture {
        &self.picture
    }

    /// After the eyes of `targets` are drawn: copy the left one, when due,
    /// and show it.
    pub fn update(&mut self, gpu: Gpu<'_>, targets: Targets<'_>) {
        if self.made.is_some_and(|made| made.elapsed() < EVERY) {
            // Still showing the last one.
            self.claim.show(self.picture.clone());
            return;
        }
        let left = targets.eyes[0];
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Headset mirror copy"),
            });
        self.blit.draw(
            gpu.queue,
            &mut encoder,
            (left, targets.size),
            (&self.picture.view, self.picture.size),
        );
        // Reading the eye's image left it laid out for reading, and OpenXR
        // takes it back laid out to be drawn into: an empty pass that keeps
        // its pixels puts it back.
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Headset image back to drawing"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: left,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        }));
        gpu.queue.submit([encoder.finish()]);
        self.made = Some(Instant::now());
        self.claim.show(self.picture.clone());
    }
}
