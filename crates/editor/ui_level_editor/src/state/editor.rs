//! Editor Domain — tool selection, camera preferences, rendering toggles
//!
//! This domain stores the editor's "configuration" preferences — settings that
//! a user would expect to persist across sessions (current tool, camera mode,
//! grid visibility, feature toggles, etc.).
//!
//! These fields are **not** directly related to scene content; they control how
//! the editor itself behaves and renders.

use engine_backend::subsystems::render::helio_renderer::{GizmoPivot, GizmoSpace, SNAP_OFF};
use serde::{Deserialize, Serialize};

// ── Transform Tool ─────────────────────────────────────────────────────────

/// Active transform gizmo mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransformTool {
    Select,
    Move,
    Rotate,
    Scale,
}

// ── Camera Mode ───────────────────────────────────────────────────────────

/// Viewport camera projection / orientation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CameraMode {
    Perspective,
    Orthographic,
    Top,
    Front,
    Side,
}

pub use engine_state::playback::MultiplayerMode;

// ── Editor domain ─────────────────────────────────────────────────────────

/// Editor configuration — tool, camera, rendering preferences.
///
/// These fields control **how** the editor behaves, not **what** the scene contains.
#[derive(Clone)]
pub struct EditorDomain {
    /// Current transform tool (Select, Move, Rotate, Scale).
    pub current_tool: TransformTool,
    /// Viewport camera projection / orientation.
    pub camera_mode: CameraMode,
    /// The fly camera's speed, mirrored from the viewport's controls.
    pub camera_move_speed: f32,
    /// A speed asked for without the viewport at hand (the AI tools), applied
    /// by the panel.
    pub camera_speed_request: Option<f32>,
    pub location_snap: f32,
    /// Whether positions typed into the properties panel are rounded to
    /// [`Self::location_snap`] (`viewport/snap_typed_values`).
    pub snap_typed_values: bool,
    pub rotation_snap: f32,
    pub scale_snap: f32,
    /// The axes the move and rotate handles follow
    /// (`viewport/gizmo_space`). Set with [`Self::set_gizmo_space`].
    pub gizmo_space: GizmoSpace,
    /// Where the handles stand for several objects (`viewport/gizmo_pivot`).
    /// Set with [`Self::set_gizmo_pivot`].
    pub gizmo_pivot: GizmoPivot,
    /// Whether a move rests what it drags on the surface under it. Set with
    /// [`Self::set_surface_snap`].
    pub surface_snap: bool,

    // ── Viewport rendering toggles ────────────────────────────────────────
    pub show_grid: bool,
    /// Draw a box around each selected object.
    pub show_bounds: bool,
    /// The view of the selection alone, while one is on.
    pub(crate) isolation: Option<crate::core::scene_edit::view_aids::Isolation>,

    // ── Helio feature toggles ─────────────────────────────────────────────
    pub feature_bloom_enabled: bool,
    /// The viewport's Realtime toggle: animation (foliage
    /// wind, particles, shader-graph `time`) runs on wall time while it is
    /// on, and the viewport keeps rendering while such content is live; off,
    /// that animation is frozen. Play-in-Editor runs on the game clock.
    pub realtime_viewport: bool,
    /// How many times as fast as real time the level's time runs while it is
    /// edited, or none. This person's, for this session: never saved.
    pub preview_speed: Option<u32>,
    /// The viewport's buffer view (the toolbar's Depth and Normals toggles):
    /// the renderer debug mode shown instead of the lit image, 0 for lit.
    pub viewport_debug_mode: u32,

    // ── Tool Modes ────────────────────────────────────────────────────────
    pub tool_mode_registry: crate::tool_modes::ToolModeRegistry,

    /// A mode asked to switch (Escape out of its last level): applied after
    /// the key, command or menu entry it is handling.
    pub requested_tool_mode: Option<crate::tool_modes::ToolModeId>,
    /// The plugins' tool states (a sculpt brush, the spline tool's
    /// selection, the foliage palette): they persist across mode switches.
    pub plugins: crate::extend::PluginStates,
    /// Where an edit asked the viewport camera to go (a new voxel world's
    /// view of its ground); the viewport takes it on its next poll.
    pub camera_request: Option<crate::scene_edit::LevelEditorCameraState>,
    /// Where the viewport camera is, for a tool view that depends on it.
    /// Updated while a viewport draws.
    pub view_eye: Option<[f64; 3]>,
    /// Half the world height the viewport under the pointer shows, when its
    /// view is orthographic. Set for each pointer event a tool mode gets.
    pub view_ortho_half_height: Option<f32>,
}

/// The `viewport/gizmo_pivot` value of `pivot`.
fn setting_of_pivot(pivot: GizmoPivot) -> &'static str {
    match pivot {
        GizmoPivot::Average => "average",
        GizmoPivot::BoundsCenter => "bounds",
        GizmoPivot::Active => "active",
        GizmoPivot::Individual => "individual",
    }
}

fn pivot_from_setting(value: &str) -> GizmoPivot {
    match value {
        "bounds" => GizmoPivot::BoundsCenter,
        "active" => GizmoPivot::Active,
        "individual" => GizmoPivot::Individual,
        _ => GizmoPivot::Average,
    }
}

/// The pivot after `pivot`, as the toolbar button steps through them.
pub(crate) fn next_gizmo_pivot(pivot: GizmoPivot) -> GizmoPivot {
    match pivot {
        GizmoPivot::Average => GizmoPivot::BoundsCenter,
        GizmoPivot::BoundsCenter => GizmoPivot::Active,
        GizmoPivot::Active => GizmoPivot::Individual,
        GizmoPivot::Individual => GizmoPivot::Average,
    }
}

/// The `viewport/gizmo_space` value of `space`.
fn setting_of_space(space: GizmoSpace) -> &'static str {
    match space {
        GizmoSpace::Local => "local",
        GizmoSpace::World => "world",
        GizmoSpace::Parent => "parent",
    }
}

fn space_from_setting(value: &str) -> GizmoSpace {
    match value {
        "world" => GizmoSpace::World,
        "parent" => GizmoSpace::Parent,
        _ => GizmoSpace::Local,
    }
}

/// The space after `space`, as the toolbar button and X step through them.
pub(crate) fn next_gizmo_space(space: GizmoSpace) -> GizmoSpace {
    match space {
        GizmoSpace::Local => GizmoSpace::World,
        GizmoSpace::World => GizmoSpace::Parent,
        GizmoSpace::Parent => GizmoSpace::Local,
    }
}

impl Default for EditorDomain {
    fn default() -> Self {
        // The built-in level mode is extended by registered modes.
        let mut tool_mode_registry = crate::tool_modes::ToolModeRegistry::builtin();
        crate::tool_modes::register_tool_modes(&mut tool_mode_registry);

        let setting_float = |key: &str, fallback: f32| {
            engine_state::settings::global_config()
                .get(engine_state::settings::NS_EDITOR, "viewport", key)
                .ok()
                .and_then(|value| value.as_float().ok())
                .filter(|value| value.is_finite() && value.abs() <= f32::MAX as f64)
                .unwrap_or(fallback as f64) as f32
        };

        let snap_typed_values = engine_state::settings::global_config()
            .get(
                engine_state::settings::NS_EDITOR,
                "viewport",
                "snap_typed_values",
            )
            .ok()
            .and_then(|value| value.as_bool().ok())
            .unwrap_or(false);

        let gizmo_space = engine_state::settings::global_config()
            .get(engine_state::settings::NS_EDITOR, "viewport", "gizmo_space")
            .ok()
            .and_then(|value| value.as_str().ok().map(space_from_setting))
            .unwrap_or_default();
        engine_backend::subsystems::render::helio_renderer::set_gizmo_space(gizmo_space);

        let gizmo_pivot = engine_state::settings::global_config()
            .get(engine_state::settings::NS_EDITOR, "viewport", "gizmo_pivot")
            .ok()
            .and_then(|value| value.as_str().ok().map(pivot_from_setting))
            .unwrap_or_default();
        engine_backend::subsystems::render::helio_renderer::set_gizmo_pivot(gizmo_pivot);

        // Zero turns a snap off; anything else is held to the setting's range.
        let snap = |key: &str, fallback: f32, low: f32, high: f32| {
            let value = setting_float(key, fallback);
            if value == 0.0 {
                0.0
            } else {
                value.clamp(low, high)
            }
        };

        Self {
            current_tool: TransformTool::Move,
            camera_mode: CameraMode::Perspective,
            camera_move_speed: setting_float("camera_move_speed", 10.0).max(1.0),
            camera_speed_request: None,
            location_snap: snap("location_snap", 1.0, 0.01, 1000.0),
            snap_typed_values,
            rotation_snap: snap("rotation_snap", 15.0, 0.1, 360.0),
            scale_snap: snap("scale_snap", 0.1, 0.01, 10.0),
            gizmo_space,
            gizmo_pivot,
            surface_snap: false,
            show_grid: true,
            show_bounds: false,
            isolation: None,
            feature_bloom_enabled: true,
            realtime_viewport: true,
            preview_speed: None,
            viewport_debug_mode: 0,
            tool_mode_registry,
            requested_tool_mode: None,
            plugins: Default::default(),
            camera_request: None,
            view_eye: None,
            view_ortho_half_height: None,
        }
    }
}

impl EditorDomain {
    /// Copy the editor inputs needed by read-only tool UI queries without
    /// copying plugin state that holds history (an in-progress stroke).
    pub(crate) fn clone_for_tool_query(&self) -> Self {
        Self {
            current_tool: self.current_tool,
            camera_mode: self.camera_mode,
            camera_move_speed: self.camera_move_speed,
            camera_speed_request: None,
            location_snap: self.location_snap,
            snap_typed_values: self.snap_typed_values,
            rotation_snap: self.rotation_snap,
            scale_snap: self.scale_snap,
            gizmo_space: self.gizmo_space,
            gizmo_pivot: self.gizmo_pivot,
            surface_snap: self.surface_snap,
            show_grid: self.show_grid,
            show_bounds: self.show_bounds,
            isolation: self.isolation.clone(),
            feature_bloom_enabled: self.feature_bloom_enabled,
            realtime_viewport: self.realtime_viewport,
            preview_speed: self.preview_speed,
            viewport_debug_mode: self.viewport_debug_mode,
            tool_mode_registry: self.tool_mode_registry.clone(),
            requested_tool_mode: self.requested_tool_mode,
            plugins: self.plugins.clone_for_tool_query(),
            camera_request: None,
            view_eye: self.view_eye,
            view_ortho_half_height: self.view_ortho_half_height,
        }
    }

    /// Stand a multi-object gizmo on `pivot`, now and at the next start of
    /// the editor.
    pub fn set_gizmo_pivot(&mut self, pivot: GizmoPivot) {
        self.gizmo_pivot = pivot;
        engine_backend::subsystems::render::helio_renderer::set_gizmo_pivot(pivot);
        if let Err(error) = engine_state::GlobalSettings::new().set_and_save(
            "viewport",
            "gizmo_pivot",
            engine_state::ConfigValue::String(setting_of_pivot(pivot).into()),
        ) {
            tracing::warn!(%error, "Could not persist the gizmo pivot");
        }
    }

    /// The snaps as the renderer takes them: zero here is off.
    pub fn gizmo_snaps(&self) -> (f32, f32, f32) {
        let sent = |value: f32| if value > 0.0 { value } else { SNAP_OFF };
        (
            sent(self.location_snap),
            sent(self.rotation_snap),
            sent(self.scale_snap),
        )
    }

    pub fn set_tool(&mut self, tool: TransformTool) {
        self.current_tool = tool;
    }

    /// Lay the gizmo on the axes of `space`, for the handles and the next
    /// start of the editor.
    pub fn set_gizmo_space(&mut self, space: GizmoSpace) {
        self.gizmo_space = space;
        engine_backend::subsystems::render::helio_renderer::set_gizmo_space(space);
        let space = setting_of_space(space);
        if let Err(error) = engine_state::GlobalSettings::new().set_and_save(
            "viewport",
            "gizmo_space",
            engine_state::ConfigValue::String(space.into()),
        ) {
            tracing::warn!(%error, "Could not persist the gizmo orientation");
        }
    }

    pub fn set_surface_snap(&mut self, on: bool) {
        self.surface_snap = on;
        engine_backend::subsystems::render::helio_renderer::set_surface_snap(on);
    }

    pub fn set_camera_mode(&mut self, mode: CameraMode) {
        self.camera_mode = mode;
    }

    pub fn toggle_grid(&mut self) {
        self.show_grid = !self.show_grid;
    }
}
