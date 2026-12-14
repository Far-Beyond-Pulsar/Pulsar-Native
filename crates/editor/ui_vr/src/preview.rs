//! The desktop preview while its card is shown: each step reads the camera
//! and mouse, arranges the workspace, solves the dominant hand's pointer and
//! publishes what to draw. Dropping it lets go of the panel textures and
//! withdraws the overlay from the renderer.

use std::sync::{Arc, Mutex};

use engine_backend::services::gpu_renderer::GpuRenderer;
use engine_backend::subsystems::render::helio_renderer::HelioEditorMailbox;
use engine_backend::subsystems::render::{CameraInput, EditorCameraState};
use glam::{DVec2, DVec3};
use gpui::{Context, Modifiers, Pixels, Point, Subscription, Window};
use pulsar_vr::desktop::{aiming, head, mouse_ray, resting_hand};
use pulsar_vr::{Aim, Handedness, Hands, PanelEvent, PanelEventKind, Pointer, PointerTarget};

use pulsar_vr_overlay::Follows;

use crate::draw::Scene;
use crate::forward::{Forwarder, Held};
use crate::hover::{Hover, Question};
use crate::publish::Publisher;
use crate::workspace::Workspace;

/// The desktop's stand-in for the off hand's shortcut: the next and the
/// previous panel in its dock.
const NEXT_PANEL_KEY: &str = "]";
const PREVIOUS_PANEL_KEY: &str = "[";

/// The viewport's mouse, as the real events reported it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Mouse {
    pub position: Option<Point<Pixels>>,
    pub left_down: bool,
    /// The press began on a panel or its pointer: the viewport does not see
    /// its release either.
    pub captured: bool,
    pub click_count: usize,
    pub modifiers: Modifiers,
}

pub struct VrPreview {
    gpu: Arc<Mutex<GpuRenderer>>,
    mailbox: Option<HelioEditorMailbox>,
    camera_input: Option<Arc<Mutex<CameraInput>>>,
    /// The latest camera read; the renderer is often busy drawing.
    camera: Option<EditorCameraState>,
    surface_hit: Option<[f64; 3]>,
    hover: Hover<Question>,
    pub(crate) workspace: Workspace,
    pub(crate) handedness: Handedness,
    pointer: Pointer,
    pub(crate) mouse: Mouse,
    pub(crate) forwarder: Forwarder,
    publisher: Publisher,
    pub(crate) target: PointerTarget,
    pub(crate) pump_started: bool,
    _keys: Subscription,
}

impl VrPreview {
    pub(crate) fn new(
        gpu: Arc<Mutex<GpuRenderer>>,
        mailbox: Option<HelioEditorMailbox>,
        cx: &mut Context<Self>,
    ) -> Self {
        let entity = cx.entity().downgrade();
        let keys = cx.intercept_keystrokes(move |event, _, cx| {
            let forward = match event.keystroke.key.as_str() {
                NEXT_PANEL_KEY => true,
                PREVIOUS_PANEL_KEY => false,
                _ => return,
            };
            if event.keystroke.modifiers.modified() {
                return;
            }
            let taken = entity.update(cx, |preview, cx| {
                // Only with the mouse over the viewport: elsewhere the key
                // may be text being typed.
                let over = preview
                    .mouse
                    .position
                    .is_some_and(|position| preview.over_viewport(position).is_some());
                if over {
                    preview.workspace.dock.step(forward);
                    cx.notify();
                }
                over
            });
            if taken.unwrap_or(false) {
                cx.stop_propagation();
            }
        });
        // What was drawn only for the preview goes away with it.
        cx.on_release(|preview, cx| {
            preview.workspace.release();
            cx.refresh_windows();
        })
        .detach();
        let handedness = crate::settings::handedness();
        Self {
            gpu,
            mailbox,
            camera_input: None,
            camera: None,
            surface_hit: None,
            hover: Hover::default(),
            workspace: Workspace::default(),
            handedness,
            pointer: Pointer::new(handedness.dominant()),
            mouse: Mouse::default(),
            forwarder: Forwarder::default(),
            publisher: Publisher::default(),
            target: PointerTarget::Hand,
            pump_started: false,
            _keys: keys,
        }
    }

    /// Follow the dominant hand setting, which this preview's card and Editor
    /// Settings both change. The hand that stops pointing lets go.
    fn follow_handedness(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = crate::settings::handedness();
        if chosen == self.handedness {
            return;
        }
        let released = self.pointer.reset();
        self.send_to_panels(&released.events, window, cx);
        self.handedness = chosen;
        self.pointer = Pointer::new(chosen.dominant());
    }

    /// Where the viewport is in its window, in logical pixels:
    /// `(left, top, width, height)`.
    pub(crate) fn viewport(&self) -> Option<[f32; 4]> {
        let input = self.camera_input.as_ref()?.lock().ok()?;
        let rect = [
            input.viewport_x,
            input.viewport_y,
            input.viewport_width,
            input.viewport_height,
        ];
        (rect[2] > 1.0 && rect[3] > 1.0).then_some(rect)
    }

    /// `position` as across and down the viewport, 0..=1 inside it.
    fn in_viewport(&self, position: Point<Pixels>) -> Option<DVec2> {
        let [left, top, width, height] = self.viewport()?;
        Some(DVec2::new(
            f64::from((f32::from(position.x) - left) / width),
            f64::from((f32::from(position.y) - top) / height),
        ))
    }

    /// As [`in_viewport`](Self::in_viewport), when it is over the viewport.
    pub(crate) fn over_viewport(&self, position: Point<Pixels>) -> Option<DVec2> {
        self.in_viewport(position)
            .filter(|point| (0.0..=1.0).contains(&point.x) && (0.0..=1.0).contains(&point.y))
    }

    fn read_renderer(&mut self, mouse: Option<DVec2>) {
        let Ok(gpu) = self.gpu.try_lock() else {
            return;
        };
        if self.camera_input.is_none() {
            self.camera_input = gpu.camera_input();
        }
        if self.mailbox.is_none() {
            self.mailbox = gpu.editor_mailbox();
        }
        self.camera = gpu.editor_camera_state().or(self.camera);
        let question = mouse.zip(self.camera).map(|(mouse, camera)| Question {
            mouse,
            eye: DVec3::from_array(camera.position),
            yaw: camera.yaw,
            pitch: camera.pitch,
        });
        self.surface_hit = self.hover.under(question, |question| {
            gpu.editor_surface_hit(question.mouse.x as f32, question.mouse.y as f32)
        });
    }

    /// Send `events` on, with the mouse as it is.
    fn send_to_panels(
        &mut self,
        events: &[PanelEvent],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let held = Held {
            down: self.mouse.left_down,
            modifiers: self.mouse.modifiers,
            click_count: self.mouse.click_count,
        };
        self.forwarder
            .send_events(&self.workspace, events, held, window, cx);
    }

    /// The pointer's events: on a preview, the trigger shows that panel; the
    /// rest go on to the real panels.
    fn take_events(&mut self, events: &[PanelEvent], window: &mut Window, cx: &mut Context<Self>) {
        let (previews, panels): (Vec<PanelEvent>, Vec<PanelEvent>) =
            events.iter().partition(|event| event.panel.is_preview());
        for event in previews {
            if event.kind == PanelEventKind::Down && self.workspace.dock.select(event.panel.panel())
            {
                cx.notify();
            }
        }
        self.send_to_panels(&panels, window, cx);
    }

    /// One step. Returns whether the mouse is the pointer's (on a panel), so
    /// the viewport should not act on it too.
    pub(crate) fn step(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // The headset has the workspace while it draws.
        if crate::headset::is_active() {
            if let Some(mailbox) = &self.mailbox {
                self.publisher.withdraw(mailbox);
            }
            return false;
        }
        let mouse = self
            .mouse
            .position
            .and_then(|position| self.over_viewport(position));
        self.read_renderer(mouse);
        self.follow_handedness(window, cx);
        let (Some(camera), Some([.., width, height])) = (self.camera, self.viewport()) else {
            return false;
        };
        let eye = DVec3::from_array(camera.position);
        let head_pose = head(eye, f64::from(camera.yaw), f64::from(camera.pitch));
        let dominant = self.handedness.dominant();
        let off_hand = self.handedness.off_hand();
        // A drag that leaves the viewport carries on from where the mouse is.
        let pointing = mouse.or_else(|| {
            let position = self.mouse.position.filter(|_| self.mouse.captured)?;
            self.in_viewport(position)
        });

        // Where the hands are seen. The pointer is solved from the eye along
        // the mouse's ray instead, so it is on what the cursor is on.
        let mut seen = Hands::default();
        for hand in [dominant, off_hand] {
            seen.set(hand, Some(resting_hand(head_pose, hand)));
        }
        let mut solved = seen;
        solved.set(
            dominant,
            pointing.map(|point| {
                aiming(
                    mouse_ray(head_pose, point, f64::from(width / height)),
                    head_pose.up(),
                )
            }),
        );
        self.workspace.sync(head_pose, off_hand, cx);

        let navigating = self
            .camera_input
            .as_ref()
            .and_then(|input| input.lock().ok())
            .is_some_and(|input| input.forward != 0.0 || input.right != 0.0 || input.up != 0.0);
        let result = self.pointer.update(
            &self.workspace.panels,
            &solved,
            Aim {
                trigger: self.mouse.left_down,
                busy: navigating || pointing.is_none(),
                object: self
                    .surface_hit
                    .map(|hit| (DVec3::from_array(hit) - eye).length()),
            },
        );
        self.target = result.target;
        self.take_events(&result.events, window, cx);
        if let Some(mailbox) = &self.mailbox {
            self.publisher.publish_to(
                mailbox,
                &self.workspace,
                Scene {
                    hands: seen,
                    dominant,
                    target: self.target,
                    head: head_pose,
                    // Both rest before the camera: drawn against the view of
                    // each frame, they never trail it.
                    follows: [Follows::View; 2],
                    view: Follows::View,
                },
            );
        }
        matches!(result.target, PointerTarget::Panel { .. }) || !result.events.is_empty()
    }
}

impl Drop for VrPreview {
    fn drop(&mut self) {
        if let Some(mailbox) = &self.mailbox {
            self.publisher.withdraw(mailbox);
        }
    }
}
