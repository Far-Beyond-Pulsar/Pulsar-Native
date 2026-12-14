//! Helio renderer — wgpu-based, renders directly into a WgpuSurface each frame.

mod animated_content;
pub mod camera_ground;
pub mod core;
pub mod fly_camera;
mod gizmo_geometry;
mod gpu_trace;
mod gpu_trace_calibrated;
pub mod host_parts;
mod interaction;
pub mod pad_control;
#[allow(
    deprecated,
    reason = "the old registration is exported for one release"
)]
pub use interaction::{
    commit_instance_edit, content_triangles, describe_sub_object, despawn_instance_proxies,
    spawn_instance_proxy, sub_object_summary, ContentGeometryRegistration, EditError, InstanceEdit,
    InstanceInfo, InstanceProxy, PickHit, PickRegistration, PickShape, SceneInteraction,
    SubObjectFns, SubObjectSummary, ViewIconImageRegistration, ViewIconRegistration,
};
pub mod pipelines;
pub mod project_settings;
pub mod render_features;
pub mod renderer;
pub mod scene_renderer;

pub use animated_content::AnimatedContentRegistration;
pub use camera_ground::{altitude_speed_scale, CameraGround};
pub use core::{
    CameraInput, DiagnosticMetric, GpuProfilerAvailability, GpuProfilerData, RenderMetrics,
    RenderSpikeLogConfig,
};
pub use fly_camera::FlyCamera;
pub use host_parts::{RenderHostPart, RenderHostPartRegistration};
pub use pad_control::{PadAction, PadInput};
pub use render_features::{
    EditorLines, EditorLinesRegistration, RenderFeatureRegistration, ViewFieldOfViewRegistration,
    ViewOverscanRegistration,
};
pub use renderer::{
    CameraSync, CaptureView, CompletedDrag, EditorCameraState, EyeView, HelioEditorMailbox,
    HelioRenderer, PendingPointerEvent, RayAction, RendererCommand, StaticDragWarning, ToolRay,
    ViewKind, ViewPayload, ViewportDebugLegend, ViewportDebugView, ViewportEdit,
    CAMERA_PIVOT_DISTANCE,
};
pub use scene_renderer::{
    DeviceOwner, FrameCrop, FrameProjection, FrameView, HostPartSetup, PipelineBuildMode,
    PreparedFrame, SceneRenderer, SceneRendererOptions,
};
