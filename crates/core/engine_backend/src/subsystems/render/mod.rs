//! Rendering side of the backend: re-exports of the Helio renderer types.

pub mod helio_renderer;
pub mod picture_blit;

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
