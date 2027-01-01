//! Helio renderer — wgpu-based, renders directly into a WgpuSurface each frame.

mod accumulation;
mod animated_content;
pub mod camera_flight;
pub mod camera_ground;
mod camera_travel;
pub mod core;
mod drawn_lens;
pub mod fly_camera;
mod gizmo_geometry;
mod gpu_trace;
mod gpu_trace_calibrated;
pub mod host_parts;
mod interaction;
pub mod pad_control;
pub use interaction::{
    set_gizmo_pivot, set_gizmo_space, set_surface_snap, set_vertex_snap, GizmoPivot, GizmoSpace,
    SceneInteraction, SelectionMove, ViewIconImageRegistration, ViewIconRegistration, SNAP_OFF,
};
// The pick contract is the scene's; the plugins still name it here.
pub use crate::scene::pick::{
    clear_instance_selection, commit_instance_edit, content_triangles, describe_sub_object,
    despawn_instance_proxies, proxy_move, spawn_instance_proxy, sub_object_summary,
    sync_instance_proxy, EditError, InstanceEdit, InstanceInfo, InstanceProxy, PickHit, PickRay,
    PickRegistration, PickShape, RayTest, SelectionVolume, SubObjectFns, SubObjectSummary,
    VolumeHits, VolumeRelation, MAX_BOX_SUB_OBJECTS,
};
mod pipeline_coverage;
pub mod pipelines;
pub mod project_settings;
pub mod render_features;
pub mod renderer;
pub mod scene_renderer;
mod tool_overlay;
mod view_transition;

pub use animated_content::AnimatedContentRegistration;
pub use camera_ground::{altitude_speed_scale, flight_freedom, CameraGround};
pub use core::{
    CameraInput, DiagnosticMetric, GpuProfilerAvailability, GpuProfilerData, RenderMetrics,
    RenderSpikeLogConfig, DEFAULT_LOOK_SENSITIVITY,
};
pub use drawn_lens::DrawnLens;
pub use fly_camera::FlyCamera;
pub use host_parts::{RenderHostPart, RenderHostPartRegistration};
pub(crate) use interaction::subtree as snap_subtree;
pub use pad_control::{PadAction, PadInput};
pub use render_features::{
    DrawnFieldOfView, DrawnResolution, EditorLines, EditorLinesRegistration,
    RenderFeatureRegistration, ViewCamera, ViewFieldOfViewRegistration, ViewOverscanRegistration,
    ViewRayMap, ViewRayMapRegistration, ViewSelectionRegistration,
};
pub use renderer::{
    CameraSync, CaptureView, CompletedDrag, EditorCameraState, EyeView, HelioEditorMailbox,
    HelioRenderer, PendingPointerEvent, RayAction, RendererCommand, StaticDragWarning, ToolRay,
    ViewKind, ViewPayload, ViewportDebugLegend, ViewportDebugView, ViewportEdit,
    CAMERA_PIVOT_DISTANCE,
};
pub use scene_renderer::ViewResolution;
pub use scene_renderer::{
    DeviceOwner, FrameCrop, FrameProjection, FrameView, HostPartSetup, PipelineBuildMode,
    PlainLens, PreparedFrame, SceneRenderer, SceneRendererOptions, ViewWindow,
};
pub use tool_overlay::{
    OverlayDepth, OverlayLabel, OverlayLine, OverlayPoint, OverlayTriangle, PlacedLabel,
    ToolOverlay,
};
