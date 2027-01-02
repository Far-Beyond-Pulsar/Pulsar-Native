use super::*;
use engine_backend::subsystems::render::helio_renderer::SceneInteraction as GizmoPointer;
use ui_helio_viewport::capture::{self, LockError};

pub(super) fn handle_mouse_move(
    event: &gpui::MouseMoveEvent,
    input_state_clone: Arc<InputState>,
    last_mouse_x: Arc<AtomicI32>,
    last_mouse_y: Arc<AtomicI32>,
    mouse_right_captured: Arc<AtomicBool>,
    mouse_middle_captured: Arc<AtomicBool>,
    state_arc_move: Arc<parking_lot::RwLock<LevelEditorState>>,
    gpu_engine_move: Arc<Mutex<GpuRenderer>>,
    pointer_events_move: Option<
        Arc<Mutex<Vec<engine_backend::subsystems::render::PendingPointerEvent>>>,
    >,
    element_bounds_move: Rc<RefCell<Option<Bounds<Pixels>>>>,
    last_mouse_pos: Rc<RefCell<Option<(f32, f32)>>>,
    camera_frame: Rc<CameraFrameCache>,
) {
    let capture = ViewportCursorCapture::load(&mouse_right_captured, &mouse_middle_captured);
    let is_rotating = capture.is_rotating();
    let is_panning = capture.is_panning();

    if is_rotating || is_panning {
        #[cfg(target_os = "windows")]
        {
            // Cursor stays hidden on Windows
        }

        #[cfg(not(target_os = "windows"))]
        {
            let pos_x: f32 = event.position.x.into();
            let pos_y: f32 = event.position.y.into();
            let x = (pos_x * 1000.0) as i32;
            let y = (pos_y * 1000.0) as i32;
            input_state_clone.mouse_x.store(x, Ordering::Relaxed);
            input_state_clone.mouse_y.store(y, Ordering::Relaxed);
        }
    } else {
        let pos_x: f32 = event.position.x.into();
        let pos_y: f32 = event.position.y.into();
        let x = (pos_x * 1000.0) as i32;
        let y = (pos_y * 1000.0) as i32;
        last_mouse_x.store(x, Ordering::Relaxed);
        last_mouse_y.store(y, Ordering::Relaxed);
        input_state_clone.mouse_x.store(x, Ordering::Relaxed);
        input_state_clone.mouse_y.store(y, Ordering::Relaxed);
    }

    // Update Helio mouse input
    let bounds_opt = element_bounds_move.borrow();
    let Some(bounds) = bounds_opt.as_ref() else {
        return;
    };
    let (norm_x, norm_y, viewport_width, viewport_height) = {
        let origin_x: f32 = bounds.origin.x.into();
        let origin_y: f32 = bounds.origin.y.into();
        let width: f32 = bounds.size.width.into();
        let height: f32 = bounds.size.height.into();
        let pos_x: f32 = event.position.x.into();
        let pos_y: f32 = event.position.y.into();
        // Subtract viewport origin; event.position is window-relative.
        let local_x = pos_x - origin_x;
        let local_y = pos_y - origin_y;
        (
            local_x / width.max(1.0),
            local_y / height.max(1.0),
            width,
            height,
        )
    };
    drop(bounds_opt);

    let mut last_pos = last_mouse_pos.borrow_mut();
    *last_pos = Some((norm_x, norm_y));
    drop(last_pos);

    // Read the live camera in the same non-blocking pass for
    // tool-mode dispatch. Gizmo interaction itself is queued
    // above and runs on the render thread.
    let camera = camera_frame.latest(gpu_engine_move.try_lock().ok().as_deref());

    // Tool-mode dispatch for continuous input. `Drag` is what
    // makes a sculpt stroke continuous; `Hover` only refreshes
    // the brush ring. Skipped entirely while the camera has
    // the cursor captured -- that is a camera gesture, not an
    // authoring one.
    if is_rotating || is_panning {
        return;
    }
    let kind = if event.pressed_button == Some(gpui::MouseButton::Left) {
        crate::tool_modes::PointerKind::Drag
    } else {
        crate::tool_modes::PointerKind::Hover
    };
    let tool_result = dispatch_tool_pointer(
        &state_arc_move,
        &gpu_engine_move,
        camera,
        camera_frame.ortho_half_height(),
        (viewport_width, viewport_height),
        kind,
        event.pressed_button,
        norm_x,
        norm_y,
        event.modifiers,
    );
    match tool_result {
        crate::tool_modes::ToolPointerResult::Consumed => return,
        crate::tool_modes::ToolPointerResult::Ray(tool) => {
            // A drag stroke keeps only the latest sample queued.
            if let Some(events) = &pointer_events_move {
                if let Ok(mut events) = events.lock() {
                    engine_backend::subsystems::render::PendingPointerEvent::queue(
                        &mut events,
                        engine_backend::subsystems::render::PendingPointerEvent::ToolRay {
                            norm_x,
                            norm_y,
                            start: false,
                            tool,
                        },
                    );
                }
            }
            // A tool that only follows the pointer takes nothing from the editor: the
            // move still reaches the gizmo's hover highlight.
            if kind != crate::tool_modes::PointerKind::Hover {
                return;
            }
        }
        crate::tool_modes::ToolPointerResult::PassThrough => {}
    }
    // Queue the latest hover/drag position for the render
    // thread. The old direct try_lock path dropped movement
    // whenever a frame was rendering, which made gizmos feel
    // one or more frames behind the cursor.
    if let Some(events) = &pointer_events_move {
        if let Ok(mut events) = events.lock() {
            engine_backend::subsystems::render::PendingPointerEvent::queue(
                &mut events,
                engine_backend::subsystems::render::PendingPointerEvent::MouseMove {
                    norm_x,
                    norm_y,
                },
            );
        }
    }
}

/// Takes the pointer for a camera drag starting at `event` and records where it
/// was taken. Returns whether it was taken; the caller then marks which drag
/// holds it and starts relative motion.
#[expect(clippy::too_many_arguments)]
fn take_pointer(
    event: &gpui::MouseDownEvent,
    window: &mut gpui::Window,
    last_mouse_x: &AtomicI32,
    last_mouse_y: &AtomicI32,
    mouse_right_captured: &Arc<AtomicBool>,
    mouse_middle_captured: &Arc<AtomicBool>,
    locked_cursor_x: &AtomicI32,
    locked_cursor_y: &AtomicI32,
    locked_cursor_screen_x: &AtomicI32,
    locked_cursor_screen_y: &AtomicI32,
    input_state: &InputState,
) -> bool {
    // One button holds the camera at a time: a second press neither moves the lock nor takes over.
    if ViewportCursorCapture::load(mouse_right_captured, mouse_middle_captured).is_active() {
        return false;
    }
    let locked = capture::lock(window, event.position);
    let window_x: f32 = event.position.x.into();
    let window_y: f32 = event.position.y.into();
    let x = (window_x * 1000.0) as i32;
    let y = (window_y * 1000.0) as i32;
    let record = |anchor: Option<(i32, i32)>| {
        locked_cursor_x.store(x, Ordering::Relaxed);
        locked_cursor_y.store(y, Ordering::Relaxed);
        if let Some((screen_x, screen_y)) = anchor {
            locked_cursor_screen_x.store(screen_x, Ordering::Relaxed);
            locked_cursor_screen_y.store(screen_y, Ordering::Relaxed);
        }
    };

    match locked {
        Ok(anchor) => record(anchor),
        Err(LockError::Prepare) => {
            ViewportCursorCapture::Released.store(mouse_right_captured, mouse_middle_captured);
            return false;
        }
        Err(LockError::Lock { reason, anchor }) => {
            tracing::error!("[VIEWPORT] {reason}");
            // The release that follows still puts the cursor back here.
            record(anchor);
            return false;
        }
    }

    last_mouse_x.store(x, Ordering::Relaxed);
    last_mouse_y.store(y, Ordering::Relaxed);
    input_state.mouse_x.store(x, Ordering::Relaxed);
    input_state.mouse_y.store(y, Ordering::Relaxed);
    true
}

/// Whether the capture in progress was started by a button other than `released`. Nothing captured
/// (a lock that failed) is nobody's: the release still puts the cursor back.
fn held_by_the_other(right: &AtomicBool, middle: &AtomicBool, released: capture::Button) -> bool {
    let held = ViewportCursorCapture::load(right, middle).held_button();
    held.is_some() && !capture::released_ends(held, released)
}

pub(super) fn handle_right_mouse_down(
    event: &gpui::MouseDownEvent,
    window: &mut gpui::Window,
    last_mouse_x: Arc<AtomicI32>,
    last_mouse_y: Arc<AtomicI32>,
    mouse_right_captured: Arc<AtomicBool>,
    mouse_middle_captured: Arc<AtomicBool>,
    locked_cursor_x: Arc<AtomicI32>,
    locked_cursor_y: Arc<AtomicI32>,
    locked_cursor_screen_x: Arc<AtomicI32>,
    locked_cursor_screen_y: Arc<AtomicI32>,
    input_state_clone: Arc<InputState>,
) {
    if !take_pointer(
        event,
        window,
        &last_mouse_x,
        &last_mouse_y,
        &mouse_right_captured,
        &mouse_middle_captured,
        &locked_cursor_x,
        &locked_cursor_y,
        &locked_cursor_screen_x,
        &locked_cursor_screen_y,
        &input_state_clone,
    ) {
        return;
    }

    let capture = if event.modifiers.shift {
        ViewportCursorCapture::PanRight
    } else {
        ViewportCursorCapture::Rotate
    };
    capture.store(&mouse_right_captured, &mouse_middle_captured);

    crate::ui::viewport::cursor::begin_relative_mouse_mode();
}

pub(super) fn handle_right_mouse_up(
    last_mouse_x: Arc<AtomicI32>,
    last_mouse_y: Arc<AtomicI32>,
    locked_cursor_x: Arc<AtomicI32>,
    locked_cursor_y: Arc<AtomicI32>,
    mouse_right_captured: Arc<AtomicBool>,
    mouse_middle_captured: Arc<AtomicBool>,
    locked_cursor_screen_x: Arc<AtomicI32>,
    locked_cursor_screen_y: Arc<AtomicI32>,
) -> bool {
    if held_by_the_other(
        &mouse_right_captured,
        &mouse_middle_captured,
        capture::Button::Right,
    ) {
        return false;
    }
    let restore_x = locked_cursor_screen_x.load(Ordering::Relaxed);
    let restore_y = locked_cursor_screen_y.load(Ordering::Relaxed);
    last_mouse_x.store(0, Ordering::Relaxed);
    last_mouse_y.store(0, Ordering::Relaxed);
    locked_cursor_x.store(0, Ordering::Relaxed);
    locked_cursor_y.store(0, Ordering::Relaxed);
    ViewportCursorCapture::Released.store(&mouse_right_captured, &mouse_middle_captured);
    locked_cursor_screen_x.store(i32::MIN, Ordering::Relaxed);
    locked_cursor_screen_y.store(i32::MIN, Ordering::Relaxed);

    capture::release(
        (restore_x != i32::MIN && restore_y != i32::MIN).then_some((restore_x, restore_y)),
    );
    true
}

pub(super) fn handle_middle_mouse_down(
    event: &gpui::MouseDownEvent,
    window: &mut gpui::Window,
    last_mouse_x: Arc<AtomicI32>,
    last_mouse_y: Arc<AtomicI32>,
    mouse_right_captured: Arc<AtomicBool>,
    mouse_middle_captured: Arc<AtomicBool>,
    locked_cursor_x: Arc<AtomicI32>,
    locked_cursor_y: Arc<AtomicI32>,
    locked_cursor_screen_x: Arc<AtomicI32>,
    locked_cursor_screen_y: Arc<AtomicI32>,
    input_state_clone: Arc<InputState>,
) {
    if !take_pointer(
        event,
        window,
        &last_mouse_x,
        &last_mouse_y,
        &mouse_right_captured,
        &mouse_middle_captured,
        &locked_cursor_x,
        &locked_cursor_y,
        &locked_cursor_screen_x,
        &locked_cursor_screen_y,
        &input_state_clone,
    ) {
        return;
    }

    // Middle mouse always pans along the current view plane.
    ViewportCursorCapture::Pan.store(&mouse_right_captured, &mouse_middle_captured);

    crate::ui::viewport::cursor::begin_relative_mouse_mode();
}

pub(super) fn handle_middle_mouse_up(
    last_mouse_x: Arc<AtomicI32>,
    last_mouse_y: Arc<AtomicI32>,
    locked_cursor_x: Arc<AtomicI32>,
    locked_cursor_y: Arc<AtomicI32>,
    mouse_right_captured: Arc<AtomicBool>,
    mouse_middle_captured: Arc<AtomicBool>,
    locked_cursor_screen_x: Arc<AtomicI32>,
    locked_cursor_screen_y: Arc<AtomicI32>,
) {
    if held_by_the_other(
        &mouse_right_captured,
        &mouse_middle_captured,
        capture::Button::Middle,
    ) {
        return;
    }
    let restore_x = locked_cursor_screen_x.load(Ordering::Relaxed);
    let restore_y = locked_cursor_screen_y.load(Ordering::Relaxed);
    last_mouse_x.store(0, Ordering::Relaxed);
    last_mouse_y.store(0, Ordering::Relaxed);
    locked_cursor_x.store(0, Ordering::Relaxed);
    locked_cursor_y.store(0, Ordering::Relaxed);
    ViewportCursorCapture::Released.store(&mouse_right_captured, &mouse_middle_captured);
    locked_cursor_screen_x.store(i32::MIN, Ordering::Relaxed);
    locked_cursor_screen_y.store(i32::MIN, Ordering::Relaxed);

    capture::release(
        (restore_x != i32::MIN && restore_y != i32::MIN).then_some((restore_x, restore_y)),
    );
}

pub(super) fn handle_scroll_wheel(
    event: &gpui::ScrollWheelEvent,
    mouse_right_captured: Arc<AtomicBool>,
    mouse_middle_captured: Arc<AtomicBool>,
    input_state_scroll: Arc<InputState>,
    zoom_camera: Option<Arc<Mutex<engine_backend::subsystems::render::CameraInput>>>,
) {
    let scroll_delta: f32 = event.delta.pixel_delta(px(1.0)).y.into();

    // Check if right-click is held (camera rotation mode)
    let is_rotating = ViewportCursorCapture::load(&mouse_right_captured, &mouse_middle_captured)
        == ViewportCursorCapture::Rotate;

    if is_rotating {
        // Right-click held: adjust camera move speed
        let speed_delta = scroll_delta * 0.5; // Scale for reasonable adjustment
        input_state_scroll.adjust_move_speed(speed_delta);
        tracing::info!("[VIEWPORT] 🎚️ Camera speed adjusted by {:.2}", speed_delta);
    } else if let Some(camera) = zoom_camera {
        // An orthographic view has no depth to fly through: the wheel zooms it.
        if let Ok(mut input) = camera.lock() {
            input.zoom_delta += scroll_delta * 0.02;
        }
    }
}

pub(super) fn handle_left_mouse_down(
    event: &gpui::MouseDownEvent,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
    pointer_events: Option<
        Arc<Mutex<Vec<engine_backend::subsystems::render::PendingPointerEvent>>>,
    >,
    element_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    mouse_right_captured: Arc<AtomicBool>,
    mouse_middle_captured: Arc<AtomicBool>,
    state_arc_click: Arc<parking_lot::RwLock<LevelEditorState>>,
    gpu_engine_click: Arc<Mutex<GpuRenderer>>,
    box_select: Rc<RefCell<Option<(Point<Pixels>, Point<Pixels>)>>>,
    camera_frame: Rc<CameraFrameCache>,
    pointer: Option<&crate::state::moving::ViewportPointer>,
) {
    if ViewportCursorCapture::load(&mouse_right_captured, &mouse_middle_captured).is_active() {
        return;
    }

    let bounds_opt = element_bounds.borrow();
    // Normalize cursor to [0,1] relative to the viewport element.
    // event.position is window-relative; subtract the viewport origin.
    let Some(ref bounds) = *bounds_opt else {
        return;
    };
    let (norm_x, norm_y, viewport_width, viewport_height) = {
        let origin_x: f32 = bounds.origin.x.into();
        let origin_y: f32 = bounds.origin.y.into();
        let width: f32 = bounds.size.width.into();
        let height: f32 = bounds.size.height.into();
        let pos_x: f32 = event.position.x.into();
        let pos_y: f32 = event.position.y.into();
        let local_x = pos_x - origin_x;
        let local_y = pos_y - origin_y;
        if width <= 0.0
            || height <= 0.0
            || local_x < 0.0
            || local_y < 0.0
            || local_x >= width
            || local_y >= height
        {
            return;
        }
        (local_x / width, local_y / height, width, height)
    };
    drop(bounds_opt);

    if viewport_width <= 0.0 || viewport_height <= 0.0 || !norm_x.is_finite() || !norm_y.is_finite()
    {
        return;
    }

    // Tool-mode dispatch: give the active mode first refusal on the
    // click (design doc §4.5). LevelEdit always returns `PassThrough`,
    // so this is byte-for-byte the prior behavior for today's default mode.
    // Mouse-down must stay non-blocking.  The render thread
    // owns the authoritative gizmo interaction and the click
    // is queued below; waiting for a whole frame here makes a
    // press look like it only registered after the user has
    // already started dragging.
    let camera = camera_frame.latest(gpu_engine_click.try_lock().ok().as_deref());
    let dispatch_result = dispatch_tool_pointer(
        &state_arc_click,
        &gpu_engine_click,
        camera,
        camera_frame.ortho_half_height(),
        (viewport_width, viewport_height),
        crate::tool_modes::PointerKind::Down,
        Some(gpui::MouseButton::Left),
        norm_x,
        norm_y,
        event.modifiers,
    );
    if let Some(pointer) = pointer {
        pointer.set_tool_held(dispatch_result != crate::tool_modes::ToolPointerResult::PassThrough);
    }
    match dispatch_result {
        crate::tool_modes::ToolPointerResult::Consumed => return,
        crate::tool_modes::ToolPointerResult::Ray(tool) => {
            if let Some(events) = &pointer_events {
                if let Ok(mut events) = events.lock() {
                    events.push(
                        engine_backend::subsystems::render::PendingPointerEvent::ToolRay {
                            norm_x,
                            norm_y,
                            start: true,
                            tool,
                        },
                    );
                }
            }
            return;
        }
        crate::tool_modes::ToolPointerResult::PassThrough => {}
    }

    // The first click of a double-click selected what is under the pointer:
    // the second goes there, as F does.
    if event.click_count == 2 && !event.modifiers.modified() {
        window.dispatch_action(Box::new(crate::ui::actions::FocusSelected), cx);
        return;
    }

    // Shift + drag draws a selection box; the render thread picks what it
    // covers on release (`PendingPointerEvent::BoxSelect`). A Shift-click
    // without a drag adds or removes the object under the pointer.
    // With Shift on a gizmo handle the press is the gizmo's (a tool may make
    // that drag extrude).
    if event.modifiers.shift && !GizmoPointer::handle_under_pointer() {
        *box_select.borrow_mut() = Some((event.position, event.position));
        return;
    }

    if let Some(events) = &pointer_events {
        if let Ok(mut events) = events.lock() {
            tracing::info!(
                "[VIEWPORT] Left click: screen=({:.1},{:.1}) norm=({:.4},{:.4})",
                event.position.x,
                event.position.y,
                norm_x,
                norm_y
            );
            events.push(
                engine_backend::subsystems::render::PendingPointerEvent::LeftClick {
                    norm_x,
                    norm_y,
                },
            );
        }
    }
}

/// Finish a Shift + drag selection box, if one is in progress: hand its
/// corners (normalized to the viewport, clamped to it) to the render thread,
/// which selects what it covers. Returns whether there was a box.
pub(super) fn finish_box_select(
    box_select: &Rc<RefCell<Option<(Point<Pixels>, Point<Pixels>)>>>,
    element_bounds: &Rc<RefCell<Option<Bounds<Pixels>>>>,
    pointer_events: &Option<
        Arc<Mutex<Vec<engine_backend::subsystems::render::PendingPointerEvent>>>,
    >,
    end: Point<Pixels>,
) -> bool {
    let Some((start, _)) = box_select.borrow_mut().take() else {
        return false;
    };
    let Some(bounds) = *element_bounds.borrow() else {
        return true;
    };
    let normalize = |p: Point<Pixels>| -> [f32; 2] {
        let x: f32 = (p.x - bounds.origin.x) / bounds.size.width.max(px(1.0));
        let y: f32 = (p.y - bounds.origin.y) / bounds.size.height.max(px(1.0));
        [x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)]
    };
    if let Some(events) = pointer_events {
        if let Ok(mut events) = events.lock() {
            events.push(
                engine_backend::subsystems::render::PendingPointerEvent::BoxSelect {
                    from: normalize(start),
                    to: normalize(end),
                },
            );
        }
    }
    true
}

pub(super) fn handle_left_mouse_up(
    event: &gpui::MouseUpEvent,
    pointer_events: Option<
        Arc<Mutex<Vec<engine_backend::subsystems::render::PendingPointerEvent>>>,
    >,
    state_arc_up: Arc<parking_lot::RwLock<LevelEditorState>>,
    gpu_engine_up: Arc<Mutex<GpuRenderer>>,
    element_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    camera_frame: Rc<CameraFrameCache>,
) {
    // Close the active tool-mode gesture before the release
    // reaches the renderer, with where it was released. A viewport that was
    // never laid out has no position to give.
    let (norm_x, norm_y, width, height) = element_bounds
        .borrow()
        .map(|bounds| pointer_in_viewport(event.position, bounds))
        .unwrap_or_default();
    let camera = camera_frame.latest(gpu_engine_up.try_lock().ok().as_deref());
    let consumed = dispatch_tool_pointer(
        &state_arc_up,
        &gpu_engine_up,
        camera,
        camera_frame.ortho_half_height(),
        (width, height),
        crate::tool_modes::PointerKind::Up,
        Some(gpui::MouseButton::Left),
        norm_x,
        norm_y,
        event.modifiers,
    ) == crate::tool_modes::ToolPointerResult::Consumed;
    if consumed {
        return;
    }

    // This push is the actual fix for the drag-release
    // freeze: previously this was `gpu_engine_up.try_lock()`
    // then `engine.handle_left_release()` directly -- a
    // non-blocking lock with no retry, racing the render
    // thread's own unconditional per-frame `gpu_engine.lock()`.
    // A lost race silently dropped the release, which
    // permanently wedged `EditorState::is_dragging()` (only
    // `handle_left_release` ever calls `end_drag()`), gating
    // out all future scene sync. This queue push can't lose
    // that race -- there's no lock left to lose it on.
    if let Some(events) = &pointer_events {
        if let Ok(mut events) = events.lock() {
            events.push(engine_backend::subsystems::render::PendingPointerEvent::LeftRelease);
        }
    }
}
