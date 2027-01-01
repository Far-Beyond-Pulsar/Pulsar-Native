//! Rendering side of the backend: re-exports of the Helio renderer types and the
//! `handle_utils` conversions between handles and `usize`.

pub mod handle_utils;
pub mod helio_renderer;
pub mod picture_blit;

pub use handle_utils::{handle_to_usize, usize_to_handle};
/// The progress of a renderer's pipeline build
/// (`HelioEditorMailbox::build_monitor`).
pub use helio_core::shader::{BuildMonitor, BuildSnapshot};
/// What a host publishes to show another participant's camera in the scene
/// (`GpuRenderer::set_editor_markers`).
pub use helio_frame_api::editor_markers::EditorMarker;
pub use helio_renderer::camera_flight;
pub use helio_renderer::{
    altitude_speed_scale, flight_freedom, AnimatedContentRegistration, CameraGround, CameraInput,
    CameraSync, CaptureView, DeviceOwner, DrawnFieldOfView, DrawnLens, DrawnResolution,
    EditorCameraState, EditorLines, EditorLinesRegistration, EyeView, FlyCamera, FrameCrop,
    FrameProjection, FrameView, GpuProfilerAvailability, GpuProfilerData, HelioEditorMailbox,
    HelioRenderer, OverlayDepth, OverlayLabel, OverlayLine, OverlayPoint, OverlayTriangle,
    PadAction, PadInput, PendingPointerEvent, PipelineBuildMode, PlacedLabel, PlainLens,
    PreparedFrame, RayAction, RenderFeatureRegistration, RenderMetrics, RenderSpikeLogConfig,
    SceneRenderer, SceneRendererOptions, SelectionMove, StaticDragWarning, ToolOverlay, ToolRay,
    ViewCamera, ViewFieldOfViewRegistration, ViewKind, ViewOverscanRegistration, ViewPayload,
    ViewRayMap, ViewRayMapRegistration, ViewSelectionRegistration, ViewWindow, ViewportDebugLegend,
    ViewportDebugView, ViewportEdit, CAMERA_PIVOT_DISTANCE,
};
// pub use native_texture::{NativeTextureHandle, SharedTextureInfo, TextureFormat};

// Stub for compatibility
pub struct WgpuRenderer;

// Re-export common types
pub struct Framebuffer {
    pub width: u32,
    pub height: u32,
    pub buffer: Vec<u8>,
}

impl Framebuffer {
    pub fn new(width: u32, height: u32) -> Self {
        let buffer_size = (width * height * 4) as usize;
        Self {
            width,
            height,
            buffer: vec![0; buffer_size],
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
        let buffer_size = (width * height * 4) as usize;
        self.buffer.resize(buffer_size, 0);
    }

    pub fn clear(&mut self, color: [u8; 4]) {
        for chunk in self.buffer.chunks_exact_mut(4) {
            chunk.copy_from_slice(&color);
        }
    }
}
