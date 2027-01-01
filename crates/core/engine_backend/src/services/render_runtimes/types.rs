//! What a runtime is and what it draws into: update modes, states, the output
//! trait and the description its owner gives.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::services::gpu_renderer::GpuRenderer;

/// How often a runtime draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateMode {
    /// Every frame, visible or not (a capture, a game view that must advance).
    Always,
    /// Every frame while its output is shown; nothing while hidden.
    WhenVisible,
    /// The next `n` frames, then nothing until asked again
    /// ([`RuntimeHandle::request_frames`]).
    OnDemand(u32),
    /// Never.
    Disabled,
}

impl UpdateMode {
    pub(super) fn label(self) -> String {
        match self {
            Self::Always => "Always".into(),
            Self::WhenVisible => "When visible".into(),
            Self::OnDemand(n) => format!("On demand ({n} left)"),
            Self::Disabled => "Disabled".into(),
        }
    }
}

/// Where a runtime is in its life.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeState {
    /// Waiting for an output, or building its renderer (pipelines compile).
    Starting,
    /// Drawing as its update mode says.
    Running,
    /// Not drawing; its renderer and GPU resources are kept.
    Paused,
    /// Not drawing; its renderer's GPU resources were freed. Resuming builds
    /// them again from the same description.
    Stopped,
    /// Its output's device was lost; it builds again on the next output.
    Lost,
    /// Its renderer could not be built.
    Failed(String),
}

impl RuntimeState {
    pub(super) fn label(&self) -> String {
        match self {
            Self::Starting => "Starting".into(),
            Self::Running => "Running".into(),
            Self::Paused => "Paused".into(),
            Self::Stopped => "Stopped".into(),
            Self::Lost => "Device lost".into(),
            Self::Failed(reason) => format!("Failed: {reason}"),
        }
    }
}

/// What a runtime draws into. Implemented by each kind of output: a UI
/// triple buffer (the editor's), an offscreen texture.
pub trait FrameTarget: Send + Sync + 'static {
    /// The device and queue frames for it are drawn on.
    fn device(&self) -> wgpu::Device;
    fn queue(&self) -> wgpu::Queue;
    fn format(&self) -> wgpu::TextureFormat;
    /// Its size in pixels; `(0, 0)` while it has none.
    fn size(&self) -> (u32, u32);
    /// Whether its device was lost.
    fn is_lost(&self) -> bool {
        false
    }
    /// Whether it can take a frame now (its last one's readback is done). A
    /// view on screen always can: a new frame replaces one not shown yet.
    fn ready(&self) -> bool {
        true
    }
    /// How long one frame lasts at its consumer's pace (a display's refresh).
    /// The pace of a runtime the frame policy does not set
    /// ([`super::PacingPolicy`] sets [`UpdateMode::WhenVisible`] ones), and the
    /// time a frame is meant to take where nothing limits the rate.
    fn frame_interval(&self) -> Duration {
        Duration::from_secs_f64(1.0 / 60.0)
    }
    /// Draw one frame: `draw` records into the view it is given (with its
    /// size) and returns its submission; the target then publishes it.
    /// Returns whether a frame was published.
    fn draw(
        &self,
        draw: &mut dyn FnMut(&wgpu::TextureView, u32, u32) -> Option<wgpu::SubmissionIndex>,
    ) -> bool;
}

/// What a runtime is: who asked for it and how it runs.
pub struct RuntimeDescription {
    /// Shown in the Tasks window ("Level viewport", "Render graph preview").
    pub label: String,
    /// The code that asked for it: `pulsar_plugins::origin!()`.
    pub origin: &'static str,
    /// The scene it draws, as the Renderers view names it.
    pub scene_label: String,
    /// Higher draws first in a pass.
    pub priority: i32,
    pub mode: UpdateMode,
}

/// What the scheduler draws. [`GpuRenderer`] is the editor-style one (a scene,
/// a camera, its mailbox); a host whose frame is made another way (a game in
/// the editor) implements it too.
pub trait RuntimeRenderer: Send + 'static {
    /// Whether the next [`Self::prepare_for_render`] compiles on its thread.
    fn needs_build(&mut self) -> bool {
        false
    }
    /// Build what drawing at this size needs; `false`: it could not.
    fn prepare_for_render(
        &mut self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _width: u32,
        _height: u32,
        _format: wgpu::TextureFormat,
    ) -> bool {
        true
    }
    /// Draw one frame into `view`; `None`: nothing was drawn.
    fn render_frame_to_surface(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
    ) -> Option<wgpu::SubmissionIndex>;
    fn is_initialized(&self) -> bool {
        true
    }
    /// Free what [`Self::prepare_for_render`] builds again.
    fn release_gpu_resources(&mut self) {}
    fn frame_kind(&self) -> super::FrameKind {
        super::FrameKind::Interactive
    }
    fn reset_taa(&mut self) {}
    fn set_stand_in(&mut self, _picture: Option<super::Picture>) {}
    fn set_frame_budget(&mut self, _budget: Option<Duration>) {}
    fn graph_texture_bytes(&self) -> Option<u64> {
        None
    }
    fn stats_feed(&self) -> Option<crate::services::gpu_renderer::RendererStatsFeed> {
        None
    }
    /// The current render graph's passes, textures and times.
    fn graph_timeline(&self) -> Option<helio_core::GraphTimelineData> {
        None
    }
}

impl RuntimeRenderer for GpuRenderer {
    fn needs_build(&mut self) -> bool {
        GpuRenderer::needs_build(self)
    }
    fn prepare_for_render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
    ) -> bool {
        GpuRenderer::prepare_for_render(self, device, queue, width, height, format)
    }
    fn render_frame_to_surface(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
    ) -> Option<wgpu::SubmissionIndex> {
        GpuRenderer::render_frame_to_surface(self, device, queue, view, width, height, format)
    }
    fn is_initialized(&self) -> bool {
        GpuRenderer::is_initialized(self)
    }
    fn release_gpu_resources(&mut self) {
        GpuRenderer::release_gpu_resources(self)
    }
    fn frame_kind(&self) -> super::FrameKind {
        GpuRenderer::frame_kind(self)
    }
    fn reset_taa(&mut self) {
        GpuRenderer::reset_taa(self)
    }
    fn set_stand_in(&mut self, picture: Option<super::Picture>) {
        GpuRenderer::set_stand_in(self, picture)
    }
    fn set_frame_budget(&mut self, budget: Option<Duration>) {
        GpuRenderer::set_frame_budget(self, budget)
    }
    fn graph_texture_bytes(&self) -> Option<u64> {
        GpuRenderer::graph_texture_bytes(self)
    }
    fn graph_timeline(&self) -> Option<helio_core::GraphTimelineData> {
        GpuRenderer::graph_timeline(self)
    }
    fn stats_feed(&self) -> Option<crate::services::gpu_renderer::RendererStatsFeed> {
        Some(GpuRenderer::stats_feed(self))
    }
}

/// A runtime's editor-style renderer, shared with the owner.
pub type SharedRenderer = Arc<Mutex<GpuRenderer>>;

/// Any runtime's renderer, shared with the owner.
pub type AnyRenderer = Arc<Mutex<dyn RuntimeRenderer>>;
