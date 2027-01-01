//! Viewport panel with 3D rendering and camera controls.
//!
//! This module provides the main viewport panel for the level editor, featuring:
//! - Direct GPU rendering via Helio
//! - Professional camera controls (FPS, pan, orbit, zoom)
//! - Performance monitoring and overlays
//! - Lock-free input processing on dedicated thread
//!
//! The viewport has been refactored into focused, reusable components for maintainability.

mod build;
mod build_handlers;
mod build_mouse;
pub mod components;
mod controller;
// The pointer capture moved to `ui_helio_viewport` (the Clade editor's preview uses it too); same code.
pub use ui_helio_viewport::cursor;
mod cells_overlay;
pub mod game_viewport;
pub mod helio_viewport;
pub(crate) mod input_latch;
pub mod input_state;
mod input_thread;
mod overlays;
pub mod performance;
pub(crate) mod remote_selection;
pub(crate) mod renderer_lock;
mod spaces_overlay;
mod tool_overlay;
pub(crate) mod view_settings;
mod zones_overlay;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

use device_query::{DeviceState, Keycode};
use engine_backend::services::gpu_renderer::GpuRenderer;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use helio_viewport::HelioViewport;
use ui::menu::popup_menu::PopupMenu;
use ui::ActiveTheme;
use ui::Sizable;

use crate::state::LevelEditorState;
use crate::ui::viewport::components::camera_selector::CameraSpeedControl;
use components::gpu_pipeline_overlay::render_gpu_pipeline_overlay;
use components::nerds_overlay::{render_nerds_overlay, NerdsOverlay};
use components::performance_overlay::{render_performance_overlay, PerformanceOverlay};
use input_state::InputState;
use performance::*;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum ViewportCursorCapture {
    #[default]
    Released,
    Rotate,
    Pan,
    PanRight,
}

impl ViewportCursorCapture {
    fn load(right: &AtomicBool, middle: &AtomicBool) -> Self {
        if right.load(Ordering::Acquire) {
            // Right-drag may pan when Shift is held. Preserve the initiating
            // button so Windows can stop capture if that button is released.
            if middle.load(Ordering::Acquire) {
                Self::PanRight
            } else {
                Self::Rotate
            }
        } else if middle.load(Ordering::Acquire) {
            Self::Pan
        } else {
            Self::Released
        }
    }

    fn store(self, right: &AtomicBool, middle: &AtomicBool) {
        right.store(
            matches!(self, Self::Rotate | Self::PanRight),
            Ordering::Release,
        );
        middle.store(
            matches!(self, Self::Pan | Self::PanRight),
            Ordering::Release,
        );
    }

    /// The button that took the pointer; only its release gives it back.
    fn held_button(self) -> Option<ui_helio_viewport::capture::Button> {
        use ui_helio_viewport::capture::Button;
        match self {
            Self::Released => None,
            Self::Rotate | Self::PanRight => Some(Button::Right),
            Self::Pan => Some(Button::Middle),
        }
    }

    fn is_rotating(self) -> bool {
        self == Self::Rotate
    }

    fn is_panning(self) -> bool {
        matches!(self, Self::Pan | Self::PanRight)
    }

    #[cfg(target_os = "windows")]
    fn initiating_button_vk(self) -> i32 {
        if self == Self::Pan {
            0x04
        } else {
            0x02
        }
    }

    fn is_active(self) -> bool {
        self != Self::Released
    }
}

/// Route one viewport pointer event through the active tool mode (design doc
/// §4.5).
///
/// All three pointer handlers below funnel through here so the dispatch
/// contract stays in one place: `Consumed` means the mode fully handled the
/// event and the default pick/gizmo mailbox path must be skipped;
/// `PassThrough` means carry on exactly as before. Level Edit passes through
/// too, unless a tool that works on the selection takes the event.
#[expect(clippy::too_many_arguments)]
fn dispatch_tool_pointer(
    state_arc: &Arc<parking_lot::RwLock<LevelEditorState>>,
    gpu_engine: &Arc<Mutex<GpuRenderer>>,
    camera: crate::tool_modes::CameraFrame,
    ortho_half_height: Option<f32>,
    viewport_size: (f32, f32),
    kind: crate::tool_modes::PointerKind,
    button: Option<gpui::MouseButton>,
    norm_x: f32,
    norm_y: f32,
    modifiers: gpui::Modifiers,
) -> crate::tool_modes::ToolPointerResult {
    let pointer_event = crate::tool_modes::ToolPointerEvent {
        kind,
        button,
        norm_x,
        norm_y,
        holding_mods: modifiers,
    };
    let viewport_frame = crate::tool_modes::ViewportFrame {
        width: viewport_size.0,
        height: viewport_size.1,
    };
    let mut state = state_arc.write();
    state.editor.view_ortho_half_height = ortho_half_height;
    crate::tool_modes::ToolModeDispatcher::dispatch_pointer(
        &mut state,
        gpu_engine,
        &pointer_event,
        camera,
        viewport_frame,
    )
}

/// The last camera frame read for one viewport's renderer. Reading it takes
/// the renderer's lock without waiting, so while a frame is drawn the tool mode
/// gets the last one instead of a default camera.
#[derive(Default)]
pub(crate) struct CameraFrameCache {
    frame: std::cell::Cell<crate::tool_modes::CameraFrame>,
    ortho: std::cell::Cell<Option<f32>>,
}

impl CameraFrameCache {
    /// The camera now when `engine` is at hand, else the last one read.
    pub(crate) fn latest(&self, engine: Option<&GpuRenderer>) -> crate::tool_modes::CameraFrame {
        if let Some(engine) = engine {
            self.ortho.set(engine.editor_ortho_half_height());
        }
        self.keep(tool_camera_frame(engine))
    }

    /// Half the world height of the orthographic view, as of the last
    /// [`Self::latest`]; `None` in a perspective view.
    pub(crate) fn ortho_half_height(&self) -> Option<f32> {
        self.ortho.get()
    }

    fn keep(&self, read: Option<crate::tool_modes::CameraFrame>) -> crate::tool_modes::CameraFrame {
        if let Some(frame) = read {
            self.frame.set(frame);
        }
        self.frame.get()
    }
}

/// Where window point `position` is in the viewport at `bounds`, and the
/// viewport's size: `(norm_x, norm_y, width, height)`, the first two 0..1 from
/// the top left (outside that for a point outside the viewport).
fn pointer_in_viewport(position: Point<Pixels>, bounds: Bounds<Pixels>) -> (f32, f32, f32, f32) {
    let width: f32 = bounds.size.width.into();
    let height: f32 = bounds.size.height.into();
    let x: f32 = (position.x - bounds.origin.x).into();
    let y: f32 = (position.y - bounds.origin.y).into();
    (x / width.max(1.0), y / height.max(1.0), width, height)
}

/// Build a [`CameraFrame`](crate::tool_modes::CameraFrame) from
/// the renderer's editor camera and the vertical field of view its last frame
/// drew with (`GpuRenderer::editor_fov_y`: the viewport's setting, or the one
/// the view's lens sets). `None` when the renderer is not at hand or has
/// drawn nothing yet; read it through a [`CameraFrameCache`].
fn tool_camera_frame(engine: Option<&GpuRenderer>) -> Option<crate::tool_modes::CameraFrame> {
    engine
        .and_then(|engine| Some((engine.editor_camera_state()?, engine.editor_fov_y()?)))
        .map(|(c, fov_y)| crate::tool_modes::CameraFrame {
            position: c.position,
            yaw: c.yaw,
            pitch: c.pitch,
            fov: fov_y.to_degrees(),
        })
}

/// Viewport panel with zero-copy GPU rendering and professional camera controls.
///
/// This panel manages:
/// - Direct GPU rendering through Helio (no CPU copies)
/// - Dedicated input thread for high-frequency polling
/// - Performance metrics tracking and visualization
/// - Camera mode selection and controls
/// - Visual option toggles (grid, wireframe, lighting)
pub struct ViewportPanel {
    cached_frame_snapshot: EngineFrameSnapshot,
    /// Helio viewport entity for GPU rendering
    viewport: Entity<HelioViewport>,
    toolbar: Entity<crate::ui::toolbar::ToolbarView>,

    /// The renderer this viewport draws with. Each viewport has its own
    /// (camera, gizmo and input state are per renderer); they all read one
    /// scene.
    gpu_engine: Arc<Mutex<GpuRenderer>>,

    /// What this viewport's own controls read and write: its overlays,
    /// camera mode and debug view. The editor's shared state for the primary
    /// viewport, a state of its own for a split-off one (see
    /// [`view_settings`]).
    view_state: Arc<parking_lot::RwLock<LevelEditorState>>,

    /// Whether `view_state` is a state of its own rather than the shared one.
    /// The shared state is already read-locked by the caller when the panel
    /// renders, so the panel must not lock it a second time.
    own_view: bool,

    /// Mailbox into `gpu_engine`, fetched once the renderer exists.
    mailbox: Option<engine_backend::subsystems::render::HelioEditorMailbox>,

    /// The frames this viewport's window presented (the UI frame rate), taken
    /// on the first frame pump; the overlays' samplers share it.
    ui_frames: Rc<std::cell::OnceCell<gpui::PresentedFrames>>,

    /// View-mode picker of a split-off viewport.
    own_picker: Option<view_settings::OwnViewPicker>,

    /// The camera tool modes get while the renderer is drawing a frame.
    camera_frame: Rc<CameraFrameCache>,

    /// The tool overlay's labels where the renderer last placed them.
    tool_labels: Vec<engine_backend::subsystems::render::PlacedLabel>,

    /// Element bounds for coordinate conversion
    element_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,

    /// Per-frame performance samples, read by the overlay's sections at their
    /// own refresh rates.
    stats: SharedStats,

    /// The performance overlay, alive only while it is shown (so its refresh
    /// timers run only then).
    perf_overlay: RefCell<Option<Entity<PerformanceOverlay>>>,

    /// The render pipeline overlay, alive only while it is shown.
    gpu_overlay: RefCell<Option<Entity<components::gpu_pipeline_overlay::GpuPipelineOverlay>>>,

    /// The render stats overlay, alive only while it is shown.
    render_stats_overlay:
        RefCell<Option<Entity<components::render_stats_overlay::RenderStatsOverlay>>>,
    warnings_overlay: RefCell<Option<Entity<components::warnings_overlay::WarningsOverlay>>>,

    /// Editor diagnostics overlay, alive only while it is shown.
    nerds_overlay: RefCell<Option<Entity<NerdsOverlay>>>,

    /// Where this viewport's movable overlays are: the Panel Canvas's slots,
    /// the cards' placements and sizes, and the drag or resize in flight.
    overlay_canvas: Entity<ui::panel_canvas::PanelCanvasState>,

    /// Lock-free input state
    input_state: Arc<InputState>,

    /// Game controller input (the primary viewport's only), started once the
    /// renderer exists.
    controller: Option<controller::ViewportController>,
    /// Tells the controller about key presses, so the keyboard takes over.
    controller_keys: Option<Subscription>,

    /// Input thread spawn tracking
    input_thread_spawned: Arc<AtomicBool>,

    /// Signals the input thread to exit
    input_thread_stop: Arc<AtomicBool>,

    /// Join handle for the input thread
    input_thread_handle: Option<editor_task_queue::ServiceHandle<()>>,

    /// Mouse tracking (all atomic for lock-free access)
    last_mouse_x: Arc<AtomicI32>,
    last_mouse_y: Arc<AtomicI32>,
    mouse_right_captured: Arc<AtomicBool>,
    mouse_middle_captured: Arc<AtomicBool>,
    right_mouse_down_position: Rc<RefCell<Option<Point<Pixels>>>>,
    right_mouse_dragged: Arc<AtomicBool>,
    context_menu: Rc<RefCell<Option<(Point<Pixels>, Entity<PopupMenu>)>>>,
    /// A Shift + left-drag selection box in progress: where it started and
    /// where the pointer is now (window coordinates).
    box_select: Rc<RefCell<Option<(Point<Pixels>, Point<Pixels>)>>>,

    /// Locked cursor position for infinite mouse movement
    locked_cursor_x: Arc<AtomicI32>,
    locked_cursor_y: Arc<AtomicI32>,
    locked_cursor_screen_x: Arc<AtomicI32>,
    locked_cursor_screen_y: Arc<AtomicI32>,
}

impl ViewportPanel {
    /// The view that shows this panel's renderer.
    pub(crate) fn helio_viewport(&self) -> &Entity<HelioViewport> {
        &self.viewport
    }

    /// The camera for a tool mode: the renderer's now, or the last one read.
    pub(crate) fn tool_camera(&self) -> crate::tool_modes::CameraFrame {
        self.camera_frame
            .latest(self.gpu_engine.try_lock().ok().as_deref())
    }

    pub(crate) fn is_camera_navigating(&self) -> bool {
        ViewportCursorCapture::load(&self.mouse_right_captured, &self.mouse_middle_captured)
            .is_active()
    }

    /// Create a new viewport panel.
    pub fn new<V>(
        viewport: Entity<HelioViewport>,
        input_state: Arc<InputState>,
        toolbar: Entity<crate::ui::toolbar::ToolbarView>,
        gpu_engine: Arc<Mutex<GpuRenderer>>,
        view_state: Arc<parking_lot::RwLock<LevelEditorState>>,
        own_view: bool,
        _window: &mut Window,
        cx: &mut Context<V>,
    ) -> Self
    where
        V: 'static,
    {
        Self {
            viewport,
            toolbar,
            gpu_engine,
            view_state,
            own_view,
            mailbox: None,
            ui_frames: Rc::default(),
            own_picker: None,
            cached_frame_snapshot: EngineFrameSnapshot::default(),
            camera_frame: Rc::default(),
            tool_labels: Vec::new(),
            element_bounds: Rc::new(RefCell::new(None)),
            stats: SharedStats::default(),
            perf_overlay: RefCell::new(None),
            gpu_overlay: RefCell::new(None),
            render_stats_overlay: RefCell::new(None),
            warnings_overlay: RefCell::new(None),
            nerds_overlay: RefCell::new(None),
            overlay_canvas: cx.new(|_| {
                ui::panel_canvas::PanelCanvasState::new()
                    .with_groups(overlays::overlay_groups())
                    .with_slots(overlays::overlay_slots())
            }),
            input_state,
            controller: None,
            controller_keys: None,
            input_thread_spawned: Arc::new(AtomicBool::new(false)),
            input_thread_stop: Arc::new(AtomicBool::new(false)),
            input_thread_handle: None,
            last_mouse_x: Arc::new(AtomicI32::new(0)),
            last_mouse_y: Arc::new(AtomicI32::new(0)),
            mouse_right_captured: Arc::new(AtomicBool::new(false)),
            mouse_middle_captured: Arc::new(AtomicBool::new(false)),
            right_mouse_down_position: Rc::new(RefCell::new(None)),
            right_mouse_dragged: Arc::new(AtomicBool::new(false)),
            context_menu: Rc::new(RefCell::new(None)),
            box_select: Rc::new(RefCell::new(None)),
            locked_cursor_x: Arc::new(AtomicI32::new(0)),
            locked_cursor_y: Arc::new(AtomicI32::new(0)),
            // MIN marks that the platform has no global cursor coordinate
            // (Wayland); (0, 0) and negative multi-monitor coordinates are valid.
            locked_cursor_screen_x: Arc::new(AtomicI32::new(i32::MIN)),
            locked_cursor_screen_y: Arc::new(AtomicI32::new(i32::MIN)),
        }
    }

    /// Start the primary viewport's controller input once the renderer
    /// exists, and say whether it takes the controller now. Called from the
    /// panel's frame pump.
    fn sync_controller<V: 'static>(
        &mut self,
        shared: &Arc<parking_lot::RwLock<LevelEditorState>>,
        window: &Window,
        cx: &mut Context<V>,
    ) {
        if self.own_view {
            return;
        }
        if self.controller.is_none() {
            let sinks = self.gpu_engine.try_lock().ok().and_then(|engine| {
                Some(controller::ControllerSinks {
                    camera_input: engine.camera_input()?,
                    pointer_events: engine.pointer_event_queue()?,
                })
            });
            let Some(sinks) = sinks else {
                return;
            };
            match controller::ViewportController::spawn(sinks) {
                Ok(controller) => {
                    let key_pressed = controller.key_reporter();
                    self.controller_keys =
                        Some(cx.intercept_keystrokes(move |_, _, _| key_pressed()));
                    self.controller = Some(controller);
                }
                Err(error) => {
                    tracing::warn!(%error, "could not start the viewport controller thread");
                    return;
                }
            }
        }
        let Some(controller) = &self.controller else {
            return;
        };
        let shown = self.viewport.read(cx).is_shown();
        let state = shared.read();
        // While a game plays, the controller is the game's.
        let playing = state.play.pie.active || !state.scene.is_edit_mode();
        controller.set_gate(controller::Gate {
            enabled: shown && window.is_window_active() && !playing,
            edit: state.editor.tool_mode_registry.selected_id()
                == crate::tool_modes::ToolModeId::LEVEL_EDIT,
        });
    }

    /// Whether the controller is the input in use, so the crosshair shows.
    fn shows_crosshair(&self) -> bool {
        self.controller
            .as_ref()
            .is_some_and(controller::ViewportController::shows_crosshair)
    }

    /// Render the viewport panel.
    ///
    /// The state is read once here and passed down as `&LevelEditorState`.
    /// Nothing below may lock it again: a second `read` on this thread waits
    /// behind any thread already waiting to write, which waits for this one,
    /// and the editor hangs. Plugin overlays do read it, so they come first.
    pub fn render<V>(
        &mut self,
        state_arc: Arc<parking_lot::RwLock<LevelEditorState>>,
        gpu_engine: &Arc<Mutex<engine_backend::services::gpu_renderer::GpuRenderer>>,
        action_context: FocusHandle,
        cx: &mut Context<V>,
    ) -> impl IntoElement
    where
        V: 'static + EventEmitter<ui::dock::PanelEvent> + Render,
    {
        // Spawn dedicated input thread (once)
        self.spawn_input_thread_once(gpu_engine);

        let snapshot = EngineFrameSnapshot::gather(
            gpu_engine,
            self.input_state.get_move_speed(),
            self.input_state.take_zoom_delta(),
        );

        let plugin_panels = self.plugin_debug_overlays(&state_arc, gpu_engine, cx);

        // Build the viewport UI
        let state = state_arc.read();
        self.build_viewport_ui(
            &state,
            state_arc.clone(),
            snapshot,
            plugin_panels,
            gpu_engine,
            action_context,
            cx,
        )
    }
}

impl Drop for ViewportPanel {
    fn drop(&mut self) {
        self.input_thread_stop.store(true, Ordering::Release);
        if let Some(handle) = self.input_thread_handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{pointer_in_viewport, CameraFrameCache, ViewportCursorCapture};
    use crate::tool_modes::CameraFrame;
    use gpui::{point, px, size, Bounds};
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn a_busy_renderer_leaves_the_last_camera() {
        let cache = CameraFrameCache::default();
        assert_eq!(cache.keep(None), CameraFrame::default());
        let read = CameraFrame {
            position: [1.0, 2.0, 3.0],
            yaw: 0.5,
            pitch: -0.25,
            fov: 70.0,
        };
        assert_eq!(cache.keep(Some(read)), read);
        assert_eq!(cache.keep(None), read);
    }

    #[test]
    fn a_pointer_is_measured_from_the_viewport_corner() {
        let bounds = Bounds::new(point(px(100.0), px(50.0)), size(px(200.0), px(100.0)));
        assert_eq!(
            pointer_in_viewport(point(px(150.0), px(125.0)), bounds),
            (0.25, 0.75, 200.0, 100.0)
        );
        // Released outside: still measured, not clamped.
        assert_eq!(
            pointer_in_viewport(point(px(50.0), px(50.0)), bounds).0,
            -0.25
        );
    }

    #[test]
    fn cursor_capture_modes_store_exclusive_flags() {
        let right = AtomicBool::new(false);
        let middle = AtomicBool::new(false);

        for mode in [
            ViewportCursorCapture::Rotate,
            ViewportCursorCapture::Pan,
            ViewportCursorCapture::Released,
        ] {
            mode.store(&right, &middle);
            assert_eq!(ViewportCursorCapture::load(&right, &middle), mode);
            assert_eq!(mode.is_active(), mode != ViewportCursorCapture::Released);
            assert!(!(right.load(Ordering::Acquire) && middle.load(Ordering::Acquire)));
        }
    }

    #[test]
    fn each_capture_is_held_by_the_button_that_started_it() {
        use ui_helio_viewport::capture::Button;
        for (mode, button) in [
            (ViewportCursorCapture::Released, None),
            (ViewportCursorCapture::Rotate, Some(Button::Right)),
            (ViewportCursorCapture::PanRight, Some(Button::Right)),
            (ViewportCursorCapture::Pan, Some(Button::Middle)),
        ] {
            assert_eq!(mode.held_button(), button, "{mode:?}");
        }
    }

    #[test]
    fn cursor_capture_load_reads_both_buttons_as_a_right_drag_pan() {
        // Shift + right-drag pan stores both capture flags.
        let right = AtomicBool::new(true);
        let middle = AtomicBool::new(true);

        assert_eq!(
            ViewportCursorCapture::load(&right, &middle),
            ViewportCursorCapture::PanRight
        );
    }
}
