//! Overlay Domain — viewport overlay visibility, collapse state and
//! performance metric toggles.
//!
//! This domain collects all the "chrome" state that controls which floating
//! panels are visible in the viewport and which
//! performance graphs are active.
//!
//! Separating this from [`EditorDomain`](super::editor::EditorDomain) keeps
//! rendering preferences (grid, wireframe, lighting) distinct from overlay
//! chrome, making both easier to reason about.

// ── Overlay collapse state ────────────────────────────────────────────────

/// Which viewport overlays have their collapse state and which perf graphs are shown.
#[derive(Clone)]
pub struct OverlayState {
    // ── Overlay visibility ─────────────────────────────────────────────
    pub show_performance_overlay: bool,
    pub show_gpu_pipeline_overlay: bool,
    /// Every named frame stat the renderer counted (`helio::stats`).
    pub show_render_stats_overlay: bool,
    pub show_nerds_overlay: bool,
    pub show_warnings_overlay: bool,
    /// The plugins' debug overlays shown, by id
    /// ([`crate::extend::viewport::DebugOverlay`]).
    pub debug_overlays: Vec<&'static str>,
    pub show_camera_mode_selector: bool,
    pub show_viewport_options: bool,

    // ── Collapse state (when X is clicked, overlay collapses to a button) ─
    pub camera_mode_selector_collapsed: bool,
    pub viewport_options_collapsed: bool,
    /// Whether a split-off viewport's camera is kept in step with the other
    /// viewports' (its lock button). The primary viewport is always locked.
    pub camera_sync_locked: bool,
    /// The resolution this viewport draws at; `None` is the project's.
    pub resolution: Option<engine_backend::subsystems::render::helio_renderer::ViewResolution>,
    /// Sweep camera movement through linked coordinate-space boundaries.
    pub follow_space_transitions: bool,
    pub performance_overlay_collapsed: bool,
}

impl Default for OverlayState {
    fn default() -> Self {
        Self {
            show_performance_overlay: false,
            show_gpu_pipeline_overlay: false,
            show_render_stats_overlay: false,
            show_nerds_overlay: false,
            show_warnings_overlay: true,
            debug_overlays: Vec::new(),
            show_camera_mode_selector: true,
            show_viewport_options: true,
            camera_mode_selector_collapsed: false,
            viewport_options_collapsed: false,
            camera_sync_locked: true,
            resolution: None,
            follow_space_transitions: false,
            performance_overlay_collapsed: false,
        }
    }
}

// ── Overlay domain ────────────────────────────────────────────────────────

/// Overlay UI domain — controls which floating panels and graphs are visible.
#[derive(Clone, Default)]
pub struct OverlayDomain {
    /// Overlay toggle and collapse states.
    pub state: OverlayState,
}

// ── Convenience methods that forward into `state` ─────────────────────────

impl OverlayDomain {
    // ── Visibility toggles ────────────────────────────────────────────────

    pub fn toggle_performance_overlay(&mut self) {
        self.state.show_performance_overlay = !self.state.show_performance_overlay;
    }

    pub fn toggle_camera_mode_selector(&mut self) {
        self.state.show_camera_mode_selector = !self.state.show_camera_mode_selector;
    }

    pub fn toggle_viewport_options(&mut self) {
        self.state.show_viewport_options = !self.state.show_viewport_options;
    }

    // ── Collapse toggles ──────────────────────────────────────────────────

    pub fn set_camera_mode_selector_collapsed(&mut self, collapsed: bool) {
        self.state.camera_mode_selector_collapsed = collapsed;
    }

    pub fn set_viewport_options_collapsed(&mut self, collapsed: bool) {
        self.state.viewport_options_collapsed = collapsed;
    }

    pub fn set_performance_overlay_collapsed(&mut self, collapsed: bool) {
        self.state.performance_overlay_collapsed = collapsed;
    }

    // ── Setter methods (for bindings) ──────────────────────────────────────

    pub fn set_show_performance_overlay(&mut self, show: bool) {
        self.state.show_performance_overlay = show;
    }

    pub fn set_show_gpu_pipeline_overlay(&mut self, show: bool) {
        self.state.show_gpu_pipeline_overlay = show;
    }

    pub fn set_show_render_stats_overlay(&mut self, show: bool) {
        self.state.show_render_stats_overlay = show;
    }

    pub fn set_show_nerds_overlay(&mut self, show: bool) {
        self.state.show_nerds_overlay = show;
    }

    pub fn set_show_warnings_overlay(&mut self, show: bool) {
        self.state.show_warnings_overlay = show;
    }

    pub fn set_show_camera_mode_selector(&mut self, show: bool) {
        self.state.show_camera_mode_selector = show;
    }
}
