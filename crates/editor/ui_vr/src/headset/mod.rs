//! The editor in the headset. While a session draws, this turns its tracking
//! and presses into what the editor does: the panel workspace on the hands,
//! the pointer on panels, selecting and moving objects, and what to draw.
//!
//! It runs on the UI thread, once per window frame, since panels are the
//! UI's. What must follow the hands every headset frame does not wait for it:
//! the overlay's points say which hand they follow, and the session places
//! them with the newest poses.
//!
//! One of these lives for as long as the editor, in a global, so the panel
//! placements chosen for one session are there for the next.

mod clicks;
mod grab;
mod reconnect;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine_backend::services::gpu_renderer::GpuRenderer;
use engine_backend::subsystems::render::{PadAction, PendingPointerEvent, RayAction};
use glam::DVec3;
use gpui::{point, px, App, AppContext as _, Context, Entity, Global, ScrollDelta, Window};
use pulsar_vr::controls::VrAction;
use pulsar_vr::{Aim, Handedness, PanelEvent, PanelEventKind, Pointer, PointerTarget, Pose, Ray};
use pulsar_vr_overlay::Follows;
use pulsar_vr_runtime::{SessionSetup, Status, Tracking};
use ui::notification::Notification;
use ui::ContextModal as _;

use crate::draw::Scene;
use crate::forward::{Forwarder, Held};
use crate::hover::Hover;
use crate::publish::Publisher;
use crate::quick::{QuickAction, QuickMenu, QuickRun};
use crate::workspace::Workspace;
use clicks::Clicks;
use grab::{GrabStep, RayGrab};
use reconnect::{Reconnect, Retries, Wait};

/// How often a held stick steps through the dock's previews.
const STEP_EVERY: Duration = Duration::from_millis(280);

static ACTIVE: AtomicBool = AtomicBool::new(false);
static RECONNECTING: AtomicBool = AtomicBool::new(false);

fn notify(title: &str, message: &str, window: &mut Window, cx: &mut App) {
    let notification = Notification::info(title.to_owned()).message(message.to_owned());
    window.push_notification(notification, cx);
}

/// Whether a headset session has the editor's panels now.
pub(crate) fn is_active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

/// The editor's renderer and its queue, for one session.
struct Viewport {
    gpu: Arc<Mutex<GpuRenderer>>,
    events: Arc<Mutex<Vec<PendingPointerEvent>>>,
}

impl Viewport {
    fn queue(&self, event: PendingPointerEvent) {
        if let Ok(mut events) = self.events.lock() {
            events.push(event);
        }
    }
}

pub(crate) struct Headset {
    viewport: Option<Viewport>,
    pub(crate) workspace: Workspace,
    handedness: Handedness,
    pointer: Pointer,
    forwarder: Forwarder,
    clicks: Clicks,
    publisher: Publisher,
    /// The editor's quick menu, and its picture.
    quick: QuickMenu,
    quick_art: crate::quick_art::Art,
    quick_actions: Arc<[QuickAction]>,
    hover: Hover<(DVec3, DVec3)>,
    grab: RayGrab,
    trigger_was: bool,
    last_step: Instant,
    dock_stepped: Option<Instant>,
    /// Counts the times VR was entered by hand: an earlier one's pump stops.
    session: u64,
    /// Where the user's head was last, to come back to.
    last_head: Option<Pose>,
    retries: Retries,
    /// VR dropped out and is being entered again.
    reconnect: Option<Reconnect>,
}

struct Current(Entity<Headset>);

impl Global for Current {}

/// The editor's headset state, made on first use.
pub(crate) fn headset(cx: &mut App) -> Entity<Headset> {
    if let Some(current) = cx.try_global::<Current>() {
        return current.0.clone();
    }
    let handedness = crate::settings::handedness();
    let headset = cx.new(|_| Headset {
        viewport: None,
        workspace: Workspace::default(),
        handedness,
        pointer: Pointer::new(handedness.dominant()),
        forwarder: Forwarder::default(),
        clicks: Clicks::default(),
        publisher: Publisher::default(),
        quick: QuickMenu::default(),
        quick_art: Default::default(),
        quick_actions: Arc::from([]),
        hover: Hover::default(),
        grab: RayGrab::default(),
        trigger_was: false,
        last_step: Instant::now(),
        dock_stepped: None,
        session: 0,
        last_head: None,
        retries: Retries::default(),
        reconnect: None,
    });
    cx.set_global(Current(headset.clone()));
    headset
}

/// Put the user in the headset, looking from `gpu`'s editor camera, with the
/// editor's `quick_actions` in the quick menu.
pub(crate) fn enter(
    gpu: Arc<Mutex<GpuRenderer>>,
    quick_actions: Arc<[QuickAction]>,
    window: &mut Window,
    cx: &mut App,
) -> anyhow::Result<()> {
    let camera = gpu
        .lock()
        .map_err(|_| anyhow::anyhow!("the viewport's renderer failed"))?
        .editor_camera_state()
        .ok_or_else(|| anyhow::anyhow!("the viewport has no camera yet"))?;
    let headset = headset(cx);
    let session = headset.update(cx, |headset, cx| {
        headset.connect(
            gpu,
            DVec3::from_array(camera.position),
            f64::from(camera.yaw),
            cx,
        )?;
        // Entered by hand: it starts over.
        headset.retries = Retries::default();
        headset.set_reconnect(None);
        headset.last_head = None;
        headset.quick_actions = quick_actions;
        headset.session += 1;
        anyhow::Ok(headset.session)
    })?;
    ui_common::frame_pump::spawn_frame_pump(&headset, window, move |headset, window, cx| {
        if headset.session != session {
            return;
        }
        if headset.viewport.is_some() {
            headset.step(window, cx);
        } else if headset.reconnect.is_some() {
            headset.poll_reconnect(window, cx);
        } else {
            return;
        }
        // The user's head and hands move whether or not the window has work.
        ui_common::frame_pump::keep_running(window);
    });
    Ok(())
}

/// Whether VR dropped out and is being entered again.
pub(crate) fn is_reconnecting() -> bool {
    RECONNECTING.load(Ordering::Acquire)
}

impl Headset {
    /// Start a session of `gpu`'s level, with the user at `eye` looking
    /// along `yaw`.
    fn connect(
        &mut self,
        gpu: Arc<Mutex<GpuRenderer>>,
        eye: DVec3,
        yaw: f64,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let events = gpu
            .lock()
            .map_err(|_| anyhow::anyhow!("the viewport's renderer failed"))?
            .pointer_event_queue()
            .ok_or_else(|| anyhow::anyhow!("the viewport takes no input yet"))?;
        pulsar_vr_runtime::set_handedness(crate::settings::handedness());
        pulsar_vr_runtime::start(SessionSetup {
            viewport: gpu.clone(),
            eye,
            yaw,
        })?;
        ACTIVE.store(true, Ordering::Release);
        self.viewport = Some(Viewport { gpu, events });
        self.publisher.forget();
        self.grab = RayGrab::default();
        self.quick = QuickMenu::default();
        self.trigger_was = false;
        self.last_step = Instant::now();
        self.retries.entered(Instant::now());
        cx.notify();
        Ok(())
    }

    fn set_reconnect(&mut self, reconnect: Option<Reconnect>) {
        RECONNECTING.store(reconnect.is_some(), Ordering::Release);
        self.reconnect = reconnect;
    }

    /// The session ended by itself, on an error or a lost GPU: enter again,
    /// where the user was, once everything is ready. Not for ever.
    fn drop_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let gpu = self.viewport.as_ref().map(|viewport| viewport.gpu.clone());
        self.end(window, cx);
        let Some((gpu, head)) = gpu.zip(self.last_head) else {
            return;
        };
        if !self.retries.allow(Instant::now()) {
            notify(
                "VR keeps dropping out",
                "It was not entered again. Press Enter VR to try once more.",
                window,
                cx,
            );
            return;
        }
        notify(
            "VR dropped out",
            "Entering again once the editor has recovered.",
            window,
            cx,
        );
        self.set_reconnect(Some(Reconnect::new(gpu, head, Instant::now())));
    }

    fn poll_reconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(reconnect) = &mut self.reconnect else {
            return;
        };
        let status = pulsar_vr_runtime::status();
        // No GPU could be made for the headset: waiting will not bring one.
        if let Status::NeedsRestart { why: Some(why) } = &status {
            let why = why.clone();
            self.set_reconnect(None);
            notify("VR needs an editor restart", &why, window, cx);
            cx.notify();
            return;
        }
        let ready = if matches!(status, Status::Ready { .. } | Status::Failed { .. }) {
            pulsar_vr_runtime::ready_to_draw(&reconnect.gpu)
        } else {
            Some(false)
        };
        match reconnect.poll(ready, Instant::now()) {
            Wait::Longer => {}
            Wait::GiveUp => {
                self.set_reconnect(None);
                notify(
                    "VR did not come back",
                    "Press Enter VR to try again.",
                    window,
                    cx,
                );
                cx.notify();
            }
            Wait::Enter { eye, yaw } => {
                let gpu = reconnect.gpu.clone();
                self.set_reconnect(None);
                if let Err(error) = self.connect(gpu, eye, yaw, cx) {
                    tracing::error!("Could not enter VR again: {error:#}");
                    notify("VR did not come back", &format!("{error:#}"), window, cx);
                }
            }
        }
    }

    /// Stop trying to come back.
    pub(crate) fn cancel_reconnect(&mut self, cx: &mut Context<Self>) {
        self.set_reconnect(None);
        cx.notify();
    }

    /// The session ended: finish a move, let go of the panels and their
    /// textures.
    fn end(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let released = self.pointer.reset();
        self.send(&released.events, false, window, cx);
        if self.grab.is_holding() {
            self.grab.cancel();
            if let Some(viewport) = &self.viewport {
                viewport.queue(PendingPointerEvent::Ray(RayAction::EndMove));
            }
        }
        self.viewport = None;
        self.workspace.release();
        pulsar_vr_runtime::set_overlay(None);
        ACTIVE.store(false, Ordering::Release);
        // What was drawn only for VR goes away.
        cx.refresh_windows();
        cx.notify();
    }

    fn send(
        &mut self,
        events: &[PanelEvent],
        down: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for event in events {
            let panel = self.workspace.panels.get(event.panel);
            if let (PanelEventKind::Down, Some(panel)) = (event.kind, panel) {
                self.clicks
                    .down(event.panel, event.uv * panel.size, Instant::now());
            }
        }
        let held = Held {
            down,
            modifiers: Default::default(),
            click_count: self.clicks.count(),
        };
        self.forwarder
            .send_events(&self.workspace, events, held, window, cx);
    }

    fn follow_handedness(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = crate::settings::handedness();
        pulsar_vr_runtime::set_handedness(chosen);
        if chosen == self.handedness {
            return;
        }
        let released = self.pointer.reset();
        self.send(&released.events, false, window, cx);
        self.handedness = chosen;
        self.pointer = Pointer::new(chosen.dominant());
    }

    /// How far along `ray` the first object is. The renderer is not waited
    /// for: busy, the last answer stands.
    fn object_along(&mut self, ray: Option<Ray>) -> Option<f64> {
        let ray = ray?;
        let viewport = self.viewport.as_ref()?;
        let hit = match viewport.gpu.try_lock() {
            Ok(gpu) => {
                self.hover
                    .under(Some((ray.origin, ray.direction)), |(origin, direction)| {
                        gpu.editor_ray_hit(origin, direction.as_vec3())
                            .map(|hit| hit.to_array())
                    })
            }
            Err(_) => self.hover.latest(),
        };
        hit.map(|hit| (DVec3::from_array(hit) - ray.origin).dot(ray.direction))
            .filter(|distance| *distance > 0.0)
    }

    fn act(&mut self, action: VrAction, ray: Option<Ray>, cx: &mut Context<Self>) {
        let Some(viewport) = &self.viewport else {
            return;
        };
        match action {
            VrAction::NextPanel => {
                self.workspace.dock.step(true);
                cx.notify();
            }
            VrAction::Undo => viewport.queue(PendingPointerEvent::Controller(PadAction::Undo)),
            VrAction::Redo => viewport.queue(PendingPointerEvent::Controller(PadAction::Redo)),
            VrAction::ToggleSelect => {
                if let Some(ray) = ray {
                    viewport.queue(PendingPointerEvent::Ray(RayAction::Toggle {
                        origin: ray.origin,
                        direction: ray.direction.as_vec3(),
                    }));
                }
            }
            VrAction::Back if self.quick.is_held() => self.quick.cancel(),
            VrAction::Back => {
                // Cancels the move in progress, else clears the selection.
                viewport.queue(PendingPointerEvent::Controller(PadAction::Back));
                self.grab.cancel();
            }
        }
    }

    /// The dominant stick pushed up or down over a panel scrolls it; over the
    /// previews it steps through them.
    fn scroll(
        &mut self,
        push: f64,
        target: PointerTarget,
        scroll_pixels: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let PointerTarget::Panel { panel, uv, .. } = target else {
            return;
        };
        if push == 0.0 {
            self.dock_stepped = None;
        } else if panel.is_preview() {
            if self
                .dock_stepped
                .is_none_or(|at| at.elapsed() >= STEP_EVERY)
            {
                self.dock_stepped = Some(Instant::now());
                self.workspace.dock.step(push < 0.0);
                cx.notify();
            }
        } else {
            let delta = ScrollDelta::Pixels(point(px(0.0), px(push as f32 * scroll_pixels)));
            self.forwarder
                .scroll(&self.workspace, (panel, uv), delta, window, cx);
        }
    }

    fn step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match pulsar_vr_runtime::status() {
            Status::Running { .. } => {}
            // Left on purpose, by the user or the runtime.
            Status::Ready { .. } => {
                self.end(window, cx);
                return;
            }
            // An error, a lost GPU, or no GPU the headset can use any more.
            _ => {
                self.drop_out(window, cx);
                return;
            }
        }
        self.follow_handedness(window, cx);
        let Some(tracking) = pulsar_vr_runtime::tracking() else {
            return;
        };
        self.last_head = Some(tracking.head);
        let dt = self.last_step.elapsed().as_secs_f32().min(0.1);
        self.last_step = Instant::now();
        let Tracking {
            head,
            hands,
            trigger,
            grab,
            scroll,
            moving,
            menu,
            menu_stick,
        } = tracking;
        let dominant = self.handedness.dominant();
        let preferences = self.workspace.sync(head, self.handedness.off_hand(), cx);
        let ray = hands.get(dominant).map(|pose| pose.ray());
        let actions = self.quick_actions.clone();
        let chosen = self
            .quick
            .update(menu, ray, menu_stick, head.position, actions.len());
        for action in pulsar_vr_runtime::take_actions() {
            self.act(action, ray, cx);
        }
        if let Some(action) = chosen.and_then(|index| actions.get(index)) {
            match &action.run {
                QuickRun::Call(run) => run(cx),
                QuickRun::ToggleInView(panel) => self.toggle_in_view(*panel, cx),
            }
        }
        // While the menu is held the hand works nothing else.
        let in_menu = self.quick.is_held();
        let object = if in_menu {
            None
        } else {
            self.object_along(ray)
        };
        let result = self.pointer.update(
            &self.workspace.panels,
            &hands,
            Aim {
                trigger,
                busy: self.grab.is_holding() || in_menu,
                object,
            },
        );
        // On a preview the trigger shows that panel.
        let (previews, panels): (Vec<PanelEvent>, Vec<PanelEvent>) = result
            .events
            .iter()
            .partition(|event| event.panel.is_preview());
        for event in previews {
            if event.kind == PanelEventKind::Down && self.workspace.dock.select(event.panel.panel())
            {
                cx.notify();
            }
        }
        self.send(&panels, trigger, window, cx);
        // Pointing into the menu, the pointer's own line and cursor give way
        // to the menu's.
        let target = if in_menu {
            PointerTarget::Hand
        } else {
            result.target
        };
        let on_panel = matches!(target, PointerTarget::Panel { .. });
        self.scroll(
            scroll,
            target,
            dt * preferences.panel_scroll_speed as f32,
            window,
            cx,
        );

        // The trigger away from panels selects what the ray hits; over empty
        // space that clears the selection. Not while flying.
        let pulled = trigger && !std::mem::replace(&mut self.trigger_was, trigger);
        let step = self.grab.update(grab, !on_panel, ray, object);
        if let (Some(viewport), Some(ray)) = (&self.viewport, ray) {
            if pulled && !on_panel && !moving && !in_menu && !self.grab.is_holding() {
                viewport.queue(PendingPointerEvent::Ray(RayAction::Select {
                    origin: ray.origin,
                    direction: ray.direction.as_vec3(),
                }));
            }
        }
        if let (Some(viewport), Some(step)) = (&self.viewport, step) {
            viewport.queue(PendingPointerEvent::Ray(match step {
                GrabStep::Move(delta) => RayAction::Move { delta },
                GrabStep::End => RayAction::EndMove,
            }));
        }

        let view = Follows::Head;
        let follows = [
            Follows::Hand(pulsar_vr::Hand::Left),
            Follows::Hand(pulsar_vr::Hand::Right),
        ];
        let quick_menu = self.quick.open().and_then(|open| {
            let texture = self.quick_art.picture(&actions, open.picked, window)?;
            Some(crate::draw::Menu {
                panel: pulsar_vr_overlay::OverlayPanel {
                    corners: open.place.corners(),
                    texture: Some(texture),
                    follows: Follows::World,
                    translucent: true,
                },
                cursor: ray
                    .and_then(|ray| open.place.crossed_by(ray))
                    .map(|offset| open.place.at(offset)),
            })
        });
        let overlay = self.publisher.changed(
            &self.workspace,
            Scene {
                hands,
                dominant,
                target,
                head,
                follows,
                view,
            },
            quick_menu,
        );
        if let Some(overlay) = overlay {
            pulsar_vr_runtime::set_overlay(Some(overlay));
        }
    }

    fn toggle_in_view(&mut self, panel: crate::PanelKind, cx: &mut Context<Self>) {
        // It may never have been drawn.
        crate::panels::declare(panel, cx);
        self.workspace.list_new(cx);
        let placement = match self.workspace.placement_of(panel) {
            crate::Placement::View => crate::Placement::Off,
            _ => crate::Placement::View,
        };
        self.workspace.place(panel, placement);
        cx.refresh_windows();
        cx.notify();
    }

    /// The panel placed where the toolbar's menu asks.
    pub(crate) fn place(&mut self, panel: crate::PanelKind, placement: crate::Placement) {
        self.workspace.place(panel, placement);
    }

    /// The panels that are off screen in the editor, so show nothing new and
    /// take no input.
    pub(crate) fn off_screen(&self) -> Vec<&'static str> {
        self.workspace.off_screen()
    }

    /// Every panel and where it is asked to be.
    pub(crate) fn listed(&mut self, cx: &App) -> Vec<(crate::PanelKind, crate::Placement)> {
        self.workspace.list_new(cx);
        self.workspace.listed()
    }
}
