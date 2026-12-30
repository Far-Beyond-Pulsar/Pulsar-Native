//! Editor Domain — tool selection, camera preferences, rendering toggles
//!
//! This domain stores the editor's "configuration" preferences — settings that
//! a user would expect to persist across sessions (current tool, camera mode,
//! grid visibility, feature toggles, etc.).
//!
//! These fields are **not** directly related to scene content; they control how
//! the editor itself behaves and renders.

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
    /// Camera movement speed (shared between UI and input thread).
    pub camera_move_speed: f32,
    pub location_snap: f32,
    /// Whether positions typed into the properties panel are rounded to
    /// [`Self::location_snap`] (`viewport/snap_typed_values`).
    pub snap_typed_values: bool,
    pub rotation_snap: f32,
    pub scale_snap: f32,
    /// Whether the move and rotate handles follow the world axes, not the
    /// selected object's (`viewport/gizmo_space`). Set with
    /// [`Self::set_world_gizmo`].
    pub world_gizmo: bool,

    // ── Viewport rendering toggles ────────────────────────────────────────
    pub show_wireframe: bool,
    pub show_lighting: bool,
    pub show_grid: bool,

    // ── Helio feature toggles ─────────────────────────────────────────────
    pub feature_lighting_enabled: bool,
    pub feature_shadows_enabled: bool,
    pub feature_bloom_enabled: bool,
    pub feature_materials_enabled: bool,
    /// The viewport's Realtime toggle: animation (foliage
    /// wind, particles, shader-graph `time`) runs on wall time while it is
    /// on, and the viewport keeps rendering while such content is live; off,
    /// that animation is frozen. Play-in-Editor runs on the game clock.
    pub realtime_viewport: bool,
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

        let world_gizmo = engine_state::settings::global_config()
            .get(engine_state::settings::NS_EDITOR, "viewport", "gizmo_space")
            .ok()
            .is_some_and(|value| value.as_str().is_ok_and(|space| space == "world"));
        engine_backend::subsystems::render::helio_renderer::set_world_gizmo(world_gizmo);

        Self {
            current_tool: TransformTool::Move,
            camera_mode: CameraMode::Perspective,
            camera_move_speed: setting_float("camera_move_speed", 10.0).max(1.0),
            location_snap: setting_float("location_snap", 1.0).clamp(0.01, 1000.0),
            snap_typed_values,
            rotation_snap: setting_float("rotation_snap", 15.0).clamp(0.1, 360.0),
            scale_snap: setting_float("scale_snap", 0.1).clamp(0.01, 10.0),
            world_gizmo,
            show_wireframe: false,
            show_lighting: true,
            show_grid: true,
            feature_lighting_enabled: true,
            feature_shadows_enabled: true,
            feature_bloom_enabled: true,
            feature_materials_enabled: true,
            realtime_viewport: true,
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
            location_snap: self.location_snap,
            snap_typed_values: self.snap_typed_values,
            rotation_snap: self.rotation_snap,
            scale_snap: self.scale_snap,
            world_gizmo: self.world_gizmo,
            show_wireframe: self.show_wireframe,
            show_lighting: self.show_lighting,
            show_grid: self.show_grid,
            feature_lighting_enabled: self.feature_lighting_enabled,
            feature_shadows_enabled: self.feature_shadows_enabled,
            feature_bloom_enabled: self.feature_bloom_enabled,
            feature_materials_enabled: self.feature_materials_enabled,
            realtime_viewport: self.realtime_viewport,
            viewport_debug_mode: self.viewport_debug_mode,
            tool_mode_registry: self.tool_mode_registry.clone(),
            requested_tool_mode: self.requested_tool_mode,
            plugins: self.plugins.clone_for_tool_query(),
            camera_request: None,
            view_eye: self.view_eye,
            view_ortho_half_height: self.view_ortho_half_height,
        }
    }

    pub fn set_tool(&mut self, tool: TransformTool) {
        self.current_tool = tool;
    }

    /// Switch the gizmo between world and object axes, for the handles and
    /// the next start of the editor.
    pub fn set_world_gizmo(&mut self, world: bool) {
        self.world_gizmo = world;
        engine_backend::subsystems::render::helio_renderer::set_world_gizmo(world);
        let space = if world { "world" } else { "local" };
        if let Err(error) = engine_state::GlobalSettings::new().set_and_save(
            "viewport",
            "gizmo_space",
            engine_state::ConfigValue::String(space.into()),
        ) {
            tracing::warn!(%error, "Could not persist the gizmo orientation");
        }
    }

    pub fn set_camera_mode(&mut self, mode: CameraMode) {
        self.camera_mode = mode;
    }

    pub fn toggle_grid(&mut self) {
        self.show_grid = !self.show_grid;
    }

    pub fn toggle_wireframe(&mut self) {
        self.show_wireframe = !self.show_wireframe;
    }

    pub fn toggle_lighting(&mut self) {
        self.show_lighting = !self.show_lighting;
    }
}
