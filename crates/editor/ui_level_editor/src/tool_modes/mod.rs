//! Level Editor Tool Modes
//!
//! Provides modular editing modes (e.g. Level Edit, Terrain) via a pluggable
//! registry pattern. Each mode encapsulates its identity, presentational widgets,
//! brush cursor rendering, status bar readouts, and pointer event handling.

pub mod dispatcher;
pub mod level_edit;
pub mod registry;

use std::sync::Arc;
use std::sync::Mutex;

use engine_backend::services::gpu_renderer::GpuRenderer;
pub use engine_backend::subsystems::render::{
    OverlayDepth, OverlayLabel, OverlayLine, OverlayPoint, OverlayTriangle, ToolOverlay,
};

pub use dispatcher::*;
pub use level_edit::*;
pub use registry::*;

use crate::state::LevelEditorState;

// ── Frames & Cursor ────────────────────────────────────────────────────────

/// Camera snapshot for mode raycasting and spatial math.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraFrame {
    /// World position in double precision: a mode takes what it needs
    /// relative to this, so picking and projection stay exact far from the
    /// origin.
    pub position: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    /// The vertical field of view the viewport's last frame drew with, in
    /// degrees (the viewport's setting, or the one the view's lens sets).
    pub fov: f32,
}

impl Default for CameraFrame {
    fn default() -> Self {
        Self {
            position: [0.0, 0.0, 0.0],
            yaw: 0.0,
            pitch: 0.0,
            fov: 60.0,
        }
    }
}

/// Viewport dimensions in logical/screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct ViewportFrame {
    pub width: f32,
    pub height: f32,
}

/// Visual brush cursor ring or disk for spatial editing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrushCursor {
    pub center: [f32; 3],
    pub radius: f32,
    pub color: [f32; 4],
}

// ── Pointer Events & Results ───────────────────────────────────────────────

/// Type of pointer action.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PointerKind {
    Down,
    Up,
    Drag,
    Hover,
    Scroll { delta_y: f32 },
}

/// Normalized viewport coordinates and input state passed to active tool mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ToolPointerEvent {
    pub kind: PointerKind,
    pub button: Option<gpui::MouseButton>,
    pub norm_x: f32,
    pub norm_y: f32,
    pub holding_mods: gpui::Modifiers,
}

/// Result returned from [`ToolMode::on_pointer`].
#[derive(Clone, Debug)]
pub enum ToolPointerResult {
    /// Mode consumed the event; default editor interaction will not run.
    Consumed,
    /// Mode passed the event through; editor will perform default object pick/transform gizmo.
    PassThrough,
    /// Act along the ray under the pointer on the render thread, where the
    /// camera keeps its double-precision planetary position (the sculpt
    /// tool's strokes, through the terrain component's methods).
    Ray(engine_backend::subsystems::render::ToolRay),
}

impl PartialEq for ToolPointerResult {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Consumed, Self::Consumed) | (Self::PassThrough, Self::PassThrough) => true,
            (Self::Ray(a), Self::Ray(b)) => std::sync::Arc::ptr_eq(&a.0, &b.0),
            _ => false,
        }
    }
}

// ── Editor Commands ──────────────────────────────────────────────────────

/// An editor command the active mode is offered before the editor runs it.
/// A mode that edits something inside an object (faces, points) consumes the
/// ones meant for that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorCommand {
    /// Delete, from its menu entries or a bound key.
    Delete,
    /// Duplicate, from its menu entries or a bound key.
    Duplicate,
    /// Escape: stop the running operation. Unconsumed, the editor clears the
    /// selection.
    Cancel,
}

// ── Declarative Toolbar Widgets ────────────────────────────────────────────

/// Declarative toolbar widget that a mode requests the toolbar shell to render.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolWidget {
    Slider {
        id: &'static str,
        /// The mode's own (translated) text.
        label: String,
        value: f32,
        min: f32,
        max: f32,
        step: f32,
    },
    Segmented {
        id: &'static str,
        /// `(text, value)` per option.
        options: Vec<(String, &'static str)>,
        selected: &'static str,
    },
    Toggle {
        id: &'static str,
        /// The mode's own (translated) text.
        label: String,
        on: bool,
    },
    /// A one-shot command button. Unlike the other widgets it carries no
    /// value: pressing it is the whole message, dispatched as
    /// [`ToolWidgetEdit::Invoke`].
    ///
    /// No icon field on purpose — `ui::IconName` is not `PartialEq`, and this
    /// enum's `PartialEq` is what `ToolbarSignature` uses to notice that a
    /// mode's controls changed.
    Action {
        id: &'static str,
        /// The mode's own (translated) text.
        label: String,
    },
    Divider,
    /// A warning from the mode, shown beside a warning icon: what it did has
    /// no effect to see, or could not be done.
    Note {
        /// The mode's own (translated) text.
        text: String,
    },
}

// ── Status Bar Readout ─────────────────────────────────────────────────────

/// Mode-provided status text and tooltip for the editor status bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusReadout {
    pub text: String,
    pub tooltip: Option<String>,
}

// ── Mode Layout ─────────────────────────────────────────────────────────────

/// Declarative panel layout a tool mode wants the editor shell to show.
///
/// Pure data, like [`ToolWidget`]/[`StatusReadout`] — modes never touch dock
/// panel entities directly, keeping the trait object-safe and GPUI-agnostic
/// (§4.1's contract). The shell (`ui/panel.rs`'s `LevelEditorPanel::sync_mode_layout`)
/// reconciles the actual dock area to match whenever the active mode changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModeLayout {
    /// Whether the right-hand dock (Hierarchy / Properties / World Settings)
    /// should be visible while this mode is active. `false` lets a mode that
    /// wants the whole window for itself (e.g. a full-viewport paint tool)
    /// ask for a cleaner canvas.
    pub show_right_dock: bool,
    /// The right dock's width while this mode is active (`None`: the
    /// editor's default).
    pub dock_width: Option<f32>,
}

impl Default for ModeLayout {
    /// Today's behavior for every mode that doesn't override `layout()`:
    /// right dock visible. Matches `LevelEditMode`
    /// exactly, so adding this method to the trait was a no-op for it.
    fn default() -> Self {
        Self {
            show_right_dock: true,
            dock_width: None,
        }
    }
}

// ── Mode Context ───────────────────────────────────────────────────────────

/// Execution context provided to tool mode operations.
pub struct ToolModeContext<'a> {
    pub state: &'a mut LevelEditorState,
    pub gpu_engine: &'a Mutex<GpuRenderer>,
    pub camera: CameraFrame,
    pub viewport: ViewportFrame,
}

/// GPUI construction context for panels owned by a tool mode.
pub struct ModePanelContext<'cx, 'window> {
    pub state: Arc<parking_lot::RwLock<LevelEditorState>>,
    pub owner: gpui::WeakEntity<crate::ui::LevelEditorPanel>,
    pub window: &'cx mut gpui::Window,
    pub cx: &'cx mut gpui::Context<'window, crate::ui::LevelEditorPanel>,
}

// ── ToolMode Trait ─────────────────────────────────────────────────────────

/// One entry of a tool mode's viewport context menu.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolMenuItem {
    /// What [`ToolMode::on_menu`] receives. An empty id draws a separator.
    pub id: &'static str,
    /// The mode's own (translated) text.
    pub label: String,
    /// A disabled entry is shown dimmed, with `label` saying why.
    pub enabled: bool,
}

/// Contract implemented by all level editor tool modes.
pub trait ToolMode: Send + Sync {
    /// Unique identifier for this tool mode.
    fn id(&self) -> ToolModeId;

    /// The mode's display label (the mode translates its own text).
    fn label(&self) -> String;

    /// Icon representing this mode in the toolbar and mode indicator.
    fn icon(&self) -> ui::IconName;

    /// The mode's description tooltip.
    fn description(&self) -> String;

    /// Whether the mode picker lists this mode.
    fn listed(&self) -> bool {
        true
    }

    /// Whether this mode works on what is selected while Level Edit is the
    /// mode: its overlay, toolbar controls, pointer and Escape then act on top
    /// of Level Edit's. It must pass through every event it has no use for.
    fn applies_to_selection(&self, _state: &LevelEditorState) -> bool {
        false
    }

    /// Called when switching into this mode.
    fn on_mode_entered(&mut self, ctx: &mut ToolModeContext);

    /// Called when switching out of this mode.
    fn on_mode_exited(&mut self, ctx: &mut ToolModeContext);

    /// Optional 3D brush cursor ring/mesh to display in the viewport.
    fn brush_cursor(&self, _ctx: &ToolModeContext) -> Option<BrushCursor> {
        None
    }

    /// Lines, points, triangles and labels to draw over the viewport, from
    /// the mode's and the editor's state: a selected edge, a manipulator, a
    /// dimension. Asked on every UI frame while the mode is active, so return
    /// what is kept rather than deriving it here.
    fn overlay(&self, _state: &LevelEditorState) -> ToolOverlay {
        ToolOverlay::default()
    }

    /// Declarative widgets to display in the editor toolbar when active.
    fn toolbar_controls(&self, _ctx: &ToolModeContext) -> Vec<ToolWidget> {
        Vec::new()
    }

    /// One of [`Self::toolbar_controls`] was used.
    fn on_widget(&mut self, _edit: &ToolWidgetEdit, _ctx: &mut ToolModeContext) {}

    /// Status readout to surface on the status bar when active.
    fn status(&self, _ctx: &ToolModeContext) -> Option<StatusReadout> {
        None
    }

    /// Panel layout this mode wants while active. See [`ModeLayout`].
    fn layout(&self) -> ModeLayout {
        ModeLayout::default()
    }

    /// Construct dock panels owned by this mode. The editor shell only docks
    /// the returned views; it does not need to know mode or panel types.
    fn build_panels(
        &self,
        _ctx: &mut ModePanelContext<'_, '_>,
    ) -> Vec<Arc<dyn ui::dock::PanelView>> {
        Vec::new()
    }

    /// Handle pointer events occurring within the viewport.
    fn on_pointer(
        &mut self,
        event: &ToolPointerEvent,
        ctx: &mut ToolModeContext,
    ) -> ToolPointerResult;

    /// A key pressed in the level editor, offered before the editor's own
    /// shortcuts (modified keys included, repeats not). Return `true` to
    /// consume it. Not called while a text field has the keys or the camera is
    /// being flown. Escape arrives as [`EditorCommand::Cancel`] instead, and a
    /// key bound to an action runs that action.
    fn on_key(&mut self, _key: &gpui::Keystroke, _ctx: &mut ToolModeContext) -> bool {
        false
    }

    /// The key context the mode's
    /// [`ModeShortcut`](crate::extend::ModeShortcut)s are bound in, added to
    /// the level editor's own. Empty: the mode has none.
    fn key_context(&self, _state: &LevelEditorState) -> &'static str {
        ""
    }

    /// A key released, after [`Self::on_key`] saw it pressed: for keys that
    /// act while held. Not consumable.
    fn on_key_up(&mut self, _key: &gpui::Keystroke, _ctx: &mut ToolModeContext) {}

    /// The entries of the viewport's right-click menu. Empty (the default)
    /// leaves the editor's own menu.
    fn context_menu(&self, _state: &LevelEditorState) -> Vec<ToolMenuItem> {
        Vec::new()
    }

    /// An entry of [`Self::context_menu`] was chosen.
    fn on_menu(&mut self, _id: &str, _ctx: &mut ToolModeContext) {}

    /// An editor command, offered before the editor runs it. Return `true` to
    /// consume it.
    fn on_command(&mut self, _command: EditorCommand, _ctx: &mut ToolModeContext) -> bool {
        false
    }

    /// Helper for boxing clones in the trait registry.
    fn clone_box(&self) -> Box<dyn ToolMode>;
}
