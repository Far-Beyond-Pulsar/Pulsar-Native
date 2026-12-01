//! The two eyes: each an engine renderer of the level, drawing from where the
//! headset puts it.
//!
//! Each eye has its own renderer, and so its own temporal history: sharing one
//! would reproject each eye's frame from the other's. It costs two renders a
//! frame; Helio's single-pass stereo is not used, as not every pass of the
//! editor's pipelines supports it yet.

use std::sync::{Arc, Mutex};

use anyhow::{bail, Context as _};
use engine_backend::services::gpu_renderer::{GpuRenderer, GpuRendererBuilder};
use engine_backend::subsystems::render::helio_renderer::HelioEditorMailbox;
use engine_backend::subsystems::render::EyeView;
use pulsar_vr_overlay::{OverlayFrame, VR_OVERLAY};

use super::controllers::view_pose;
use crate::rig::Rig;

/// The nearest an eye draws, metres: hands and what they hold come close.
const NEAR: f32 = 0.03;

/// The GPU the eyes draw on.
#[derive(Clone, Copy)]
pub(super) struct Gpu<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
}

/// One frame's images: a view per eye, left first.
#[derive(Clone, Copy)]
pub(super) struct Targets<'a> {
    pub eyes: [&'a wgpu::TextureView; 2],
    pub size: [u32; 2],
    pub format: wgpu::TextureFormat,
}

struct Eye {
    renderer: GpuRenderer,
    mailbox: HelioEditorMailbox,
}

pub(super) struct Eyes {
    viewport: Arc<Mutex<GpuRenderer>>,
    eyes: [Eye; 2],
    pipeline: Option<String>,
}

impl Eyes {
    /// Renderers of `viewport`'s level, built for images of `size`: their
    /// graphs and pipelines are made now, not in the headset's first frame.
    pub fn new(
        viewport: &Arc<Mutex<GpuRenderer>>,
        gpu: Gpu<'_>,
        size: [u32; 2],
        format: wgpu::TextureFormat,
    ) -> anyhow::Result<Self> {
        let (scene, pipeline) = {
            let Ok(viewport) = viewport.lock() else {
                bail!("the viewport's renderer failed");
            };
            (viewport.shared_scene(), viewport.render_pipeline_id())
        };
        let scene = scene.context("the viewport has no level")?;
        let eye = |view: &str| -> anyhow::Result<Eye> {
            let mut renderer = GpuRendererBuilder::new(1, 1)
                .scene_db(scene.clone())
                .build();
            // One GPU lane per eye, both in the headset's frames.
            renderer.set_profiler_part(view, super::report::STREAM);
            let mailbox = renderer
                .editor_mailbox()
                .context("the eye's renderer has no mailbox")?;
            mailbox.set_render_pipeline(pipeline.clone());
            Ok(Eye { renderer, mailbox })
        };
        let [left, right] = super::report::EYE_VIEWS;
        let mut eyes = [eye(left)?, eye(right)?];
        // No other renderer of the level draws while these are built.
        let _drawing = engine_backend::services::render_runtimes::global().drawing();
        for eye in &mut eyes {
            eye.renderer
                .prepare_for_render(gpu.device, gpu.queue, size[0], size[1], format);
        }
        Ok(Self {
            viewport: viewport.clone(),
            eyes,
            pipeline,
        })
    }

    /// Follow the level's pipeline. The renderer is not waited for: it is
    /// often busy with the viewport's own frame.
    fn follow_pipeline(&mut self) {
        let Ok(viewport) = self.viewport.try_lock() else {
            return;
        };
        let pipeline = viewport.render_pipeline_id();
        drop(viewport);
        if pipeline != self.pipeline {
            for eye in &self.eyes {
                eye.mailbox.set_render_pipeline(pipeline.clone());
            }
            self.pipeline = pipeline;
        }
    }

    /// What each eye's latest measured frame cost on the GPU: its total and
    /// each pass, in milliseconds. An eye with nothing measured yet is left
    /// out.
    pub fn gpu_timings(
        &self,
    ) -> impl Iterator<Item = (usize, (f32, Vec<(&'static str, f32)>))> + '_ {
        self.eyes
            .iter()
            .enumerate()
            .filter_map(|(index, eye)| Some((index, eye.renderer.gpu_timings()?)))
    }

    pub fn draw(
        &mut self,
        gpu: Gpu<'_>,
        targets: Targets<'_>,
        views: &[openxr::View],
        rig: &Rig,
        overlay: Option<OverlayFrame>,
    ) {
        self.follow_pipeline();
        let overlay = overlay.map(Arc::new);
        for (index, (eye, view)) in self.eyes.iter_mut().zip(views).enumerate() {
            // The left eye first, as `zip` above pairs them.
            // A static name: nothing is allocated while the profiler is off.
            let _eye = profiling::ProfileScope::new_static(if index == 0 {
                "VR::record left eye"
            } else {
                "VR::record right eye"
            });
            let pose = rig.to_world(view_pose(view));
            eye.mailbox
                .set_view_payload(VR_OVERLAY.key(), overlay.clone().map(|frame| frame as _));
            eye.renderer.set_eye_view(Some(EyeView {
                eye: pose.position,
                forward: pose.forward().as_vec3(),
                up: pose.up().as_vec3(),
                projection: helio_xr::camera::projection_from_fov(view.fov, NEAR),
                near: NEAR,
            }));
            eye.renderer.render_frame_to_surface(
                gpu.device,
                gpu.queue,
                targets.eyes[index],
                targets.size[0],
                targets.size[1],
                targets.format,
            );
        }
    }
}

#[cfg(test)]
mod tests;
