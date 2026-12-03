//! Sending a pointer's events on to the real panels, and the viewport's
//! mouse while the desktop preview is shown.
//!
//! A panel is part of an editor window, so an event on its copy in the scene
//! is an ordinary mouse event at the same place in that window: everything in
//! the panel works as it does with the mouse.

use std::cell::Cell;
use std::rc::Rc;

use glam::DVec2;
use gpui::{
    point, px, AnyWindowHandle, App, DispatchPhase, Entity, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, ScrollDelta, ScrollWheelEvent,
    TouchPhase, Window,
};
use pulsar_vr::{PanelEvent, PanelEventKind, PanelId, PointerTarget};

use crate::preview::VrPreview;
use crate::workspace::Workspace;

/// What is held down as a pointer's events are made.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Held {
    pub down: bool,
    pub modifiers: Modifiers,
    pub click_count: usize,
}

/// A pointer's way to the real panels.
#[derive(Default)]
pub(crate) struct Forwarder {
    /// Set while an event is being sent on, so a pointer that listens to the
    /// mouse does not read its own.
    pub forwarding: Rc<Cell<bool>>,
    /// The uv each panel last got a move at, to send only changes.
    last_move: Option<(PanelId, DVec2)>,
}

/// Where `uv` of `panel` is on screen: its window and the position there.
/// `None` while the panel is not on screen.
fn place(
    workspace: &Workspace,
    panel: PanelId,
    uv: DVec2,
) -> Option<(AnyWindowHandle, Point<Pixels>)> {
    let surface = workspace.surface_of(panel)?;
    let (window, bounds) = surface.window().zip(surface.export().window_bounds())?;
    let position = bounds.origin
        + point(
            px(f32::from(bounds.size.width) * uv.x as f32),
            px(f32::from(bounds.size.height) * uv.y as f32),
        );
    Some((window, position))
}

impl Forwarder {
    /// Send `events` to their panels, after the work being done now.
    pub fn send_events(
        &mut self,
        workspace: &Workspace,
        events: &[PanelEvent],
        held: Held,
        window: &mut Window,
        cx: &mut App,
    ) {
        for event in events {
            if event.kind == PanelEventKind::Move {
                let at = Some((event.panel, event.uv));
                if std::mem::replace(&mut self.last_move, at) == at {
                    continue;
                }
            } else {
                self.last_move = None;
            }
            let Some((target, position)) = place(workspace, event.panel, event.uv) else {
                continue;
            };
            let modifiers = held.modifiers;
            let click_count = held.click_count.max(1);
            let input = match event.kind {
                PanelEventKind::Move => PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    modifiers,
                    pressed_button: held.down.then_some(MouseButton::Left),
                }),
                PanelEventKind::Down => PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers,
                    click_count,
                    first_mouse: false,
                }),
                PanelEventKind::Up => PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers,
                    click_count,
                }),
                // The mouse's own next move ends the panel's hover.
                PanelEventKind::Leave => continue,
            };
            self.send(target, input, window, cx);
        }
    }

    /// Scroll `panel` at `uv`. Returns whether it is on screen to scroll.
    pub fn scroll(
        &self,
        workspace: &Workspace,
        (panel, uv): (PanelId, DVec2),
        delta: ScrollDelta,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let Some((target, position)) = place(workspace, panel, uv) else {
            return false;
        };
        let scroll = ScrollWheelEvent {
            position,
            delta,
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
        };
        self.send(target, PlatformInput::ScrollWheel(scroll), window, cx);
        true
    }

    /// Dispatch `input` in `target` once the current work is done with.
    fn send(
        &self,
        target: AnyWindowHandle,
        input: PlatformInput,
        window: &mut Window,
        cx: &mut App,
    ) {
        let forwarding = self.forwarding.clone();
        window.defer(cx, move |window, cx| {
            forwarding.set(true);
            if window.window_handle() == target {
                window.dispatch_event(input, cx);
            } else if target
                .update(cx, |_, window, cx| {
                    window.dispatch_event(input, cx);
                })
                .is_err()
            {
                // The panel's window closed.
            }
            forwarding.set(false);
        });
    }
}

/// Listen to the viewport window's mouse ahead of the viewport. What the
/// pointer takes (a panel under it) the viewport never sees; everything else,
/// such as clicking an object to select it, works as usual.
pub(crate) fn listen(preview: Entity<VrPreview>, window: &mut Window) {
    let entity = preview.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture || entity.read(cx).forwarder.forwarding.get() {
            return;
        }
        let taken = entity.update(cx, |preview, cx| {
            preview.mouse.position = Some(event.position);
            preview.mouse.modifiers = event.modifiers;
            if event.pressed_button != Some(MouseButton::Left) {
                // A release the preview missed.
                preview.mouse.left_down = false;
            }
            preview.step(window, cx) && preview.over_viewport(event.position).is_some()
        });
        if taken {
            cx.stop_propagation();
        }
    });

    let entity = preview.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture
            || event.button != MouseButton::Left
            || entity.read(cx).forwarder.forwarding.get()
        {
            return;
        }
        let taken = entity.update(cx, |preview, cx| {
            if preview.over_viewport(event.position).is_none() {
                return false;
            }
            preview.mouse.position = Some(event.position);
            preview.mouse.modifiers = event.modifiers;
            preview.mouse.click_count = event.click_count;
            preview.mouse.left_down = true;
            preview.mouse.captured = preview.step(window, cx);
            preview.mouse.captured
        });
        if taken {
            cx.stop_propagation();
        }
    });

    let entity = preview.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture
            || event.button != MouseButton::Left
            || entity.read(cx).forwarder.forwarding.get()
        {
            return;
        }
        let taken = entity.update(cx, |preview, cx| {
            if !preview.mouse.left_down {
                return false;
            }
            preview.mouse.position = Some(event.position);
            preview.mouse.left_down = false;
            preview.step(window, cx);
            std::mem::take(&mut preview.mouse.captured)
        });
        if taken {
            cx.stop_propagation();
        }
    });

    window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture || preview.read(cx).forwarder.forwarding.get() {
            return;
        }
        let taken = preview.update(cx, |preview, cx| {
            if preview.over_viewport(event.position).is_none() {
                return false;
            }
            let PointerTarget::Panel { panel, uv, .. } = preview.target else {
                return false;
            };
            if panel.is_preview() {
                // Scrolling over the previews steps through them.
                let down = f32::from(event.delta.pixel_delta(px(1.0)).y);
                if down != 0.0 {
                    preview.workspace.dock.step(down < 0.0);
                    cx.notify();
                }
                return true;
            }
            preview
                .forwarder
                .scroll(&preview.workspace, (panel, uv), event.delta, window, cx)
        });
        if taken {
            cx.stop_propagation();
        }
    });
}
