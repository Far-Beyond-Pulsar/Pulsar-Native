//! Sub-sample accumulation for a host that renders offline (a movie render):
//! it says which sample of a picture the next frame is, and reads the mean in
//! linear HDR. The averaging is the render graph's `accumulate` node
//! (`helio_pass_postprocess::AccumulatePass`).

use std::sync::Arc;

use helio_pass_postprocess::{Accumulation, ACCUMULATED, ACCUMULATION};

use super::scene_renderer::SceneRenderer;
use super::ViewPayload;

impl SceneRenderer {
    /// The next frames are sample `sample` (from 0, in order) of one picture;
    /// `None`: ordinary frames.
    pub fn set_accumulation(&mut self, sample: Option<u32>) {
        let payload = sample.map(|index| Arc::new(Accumulation { index }) as ViewPayload);
        self.set_view_payload(ACCUMULATION.key(), payload);
    }

    /// The mean of the samples drawn so far, `Rgba32Float` and `COPY_SRC`;
    /// `None` when the render pipeline has no accumulation node.
    pub fn accumulated_image(&self) -> Option<wgpu::Texture> {
        self.renderer.offered(ACCUMULATED)?.texture()
    }
}
