//! Game controller input for the level viewport (see [`mapping`] for what
//! each control does).
//!
//! A service thread reads the controllers and publishes the shaped state into
//! the renderer's camera input, beside the keyboard's, and queues button
//! actions with the pointer events. The render thread applies both
//! (`engine_backend::subsystems::render::helio_renderer::pad_control`).
//! The primary viewport takes the controller; split-off ones do not.
//!
//! The UI tells the thread each frame whether the viewport takes input
//! ([`ViewportController::set_gate`]) and when a key is pressed, and reads
//! back whether to show the crosshair.

mod device;
mod mapping;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine_backend::subsystems::render::{CameraInput, PadInput, PendingPointerEvent};
use gpui::{div, px, white, IntoElement, ParentElement, Styled};

pub(crate) use mapping::Gate;
use mapping::Mapper;

/// How often a connected controller is read.
const POLL: Duration = Duration::from_millis(8);
/// How often the thread looks for one when none is connected.
const IDLE_POLL: Duration = Duration::from_millis(100);
/// The gate closes when the UI stops renewing it: a minimized window stops
/// its frames.
const GATE_TIMEOUT: Duration = Duration::from_millis(500);

/// What the UI and the controller thread share.
#[derive(Default)]
struct Link {
    gate: parking_lot::Mutex<Option<(Gate, Instant)>>,
    /// Counts key presses.
    keys: AtomicU64,
    crosshair: AtomicBool,
    stop: AtomicBool,
}

impl Link {
    fn gate(&self) -> Gate {
        self.gate
            .lock()
            .filter(|(_, at)| at.elapsed() < GATE_TIMEOUT)
            .map_or(Gate::default(), |(gate, _)| gate)
    }
}

/// Where the thread sends what the controller asks for.
pub(crate) struct ControllerSinks {
    pub camera_input: Arc<Mutex<CameraInput>>,
    pub pointer_events: Arc<Mutex<Vec<PendingPointerEvent>>>,
}

impl ControllerSinks {
    fn publish(&self, input: PadInput) {
        if let Ok(mut camera) = self.camera_input.lock() {
            camera.pad = input;
        }
    }
}

/// One viewport's controller input. Dropping it stops the thread.
pub(crate) struct ViewportController {
    link: Arc<Link>,
    service: Option<editor_task_queue::ServiceHandle<()>>,
}

impl ViewportController {
    pub fn spawn(sinks: ControllerSinks) -> std::io::Result<Self> {
        let link = Arc::new(Link::default());
        let thread_link = link.clone();
        let service = editor_task_queue::spawn_service(
            editor_task_queue::ServiceDescription::new(
                "Viewport controller input",
                "input",
                "Controller Thread",
                editor_task_queue::ThreadRole::Io,
            )
            .owner("level editor viewport")
            .heartbeat(Duration::from_secs(3)),
            move |ctx| run(ctx, &thread_link, &sinks),
        )?;
        Ok(Self {
            link,
            service: Some(service),
        })
    }

    /// Say whether the viewport takes the controller; to be renewed every
    /// frame.
    pub fn set_gate(&self, gate: Gate) {
        *self.link.gate.lock() = Some((gate, Instant::now()));
    }

    /// A handle that reports a key press, for the keystroke observer.
    pub fn key_reporter(&self) -> impl Fn() + 'static {
        let link = self.link.clone();
        move || {
            link.keys.fetch_add(1, Ordering::AcqRel);
            link.crosshair.store(false, Ordering::Release);
        }
    }

    /// Whether the controller is the input in use here.
    pub fn shows_crosshair(&self) -> bool {
        self.link.crosshair.load(Ordering::Acquire)
    }
}

impl Drop for ViewportController {
    fn drop(&mut self) {
        self.link.stop.store(true, Ordering::Release);
        if let Some(service) = self.service.take() {
            let _ = service.join();
        }
    }
}

/// The thread body.
fn run(ctx: &editor_task_queue::TaskContext, link: &Link, sinks: &ControllerSinks) {
    profiling::set_thread_name("Controller Thread");
    let Some(mut controllers) = device::Controllers::open() else {
        return;
    };
    let mut mapper = Mapper::default();
    let mut keys = 0;
    let mut published = PadInput::default();
    while !link.stop.load(Ordering::Acquire) {
        ctx.heartbeat();
        controllers.drain(|id, event| mapper.event(id, event));
        // After the reports: a key pressed since the last poll wins over
        // them.
        let pressed = link.keys.load(Ordering::Acquire);
        if std::mem::replace(&mut keys, pressed) != pressed {
            mapper.keyboard_used();
        }
        let gate = link.gate();
        link.crosshair
            .store(mapper.shows_crosshair(gate), Ordering::Release);
        let (input, actions) = mapper.poll(gate);
        if input != published {
            published = input;
            sinks.publish(input);
        }
        if !actions.is_empty() {
            if let Ok(mut events) = sinks.pointer_events.lock() {
                events.extend(actions.into_iter().map(PendingPointerEvent::Controller));
            }
        }
        std::thread::sleep(if controllers.any_connected() {
            POLL
        } else {
            IDLE_POLL
        });
    }
    sinks.publish(PadInput::default());
}

/// Half the crosshair's arm length and the gap left at its centre, in pixels.
const CROSSHAIR_ARM: f32 = 7.0;
const CROSSHAIR_GAP: f32 = 3.0;

/// The crosshair in the middle of the viewport, where the controller's
/// buttons pick. White arms edged in black read over any scene.
pub(crate) fn crosshair() -> impl IntoElement {
    // An arm `offset` from the centre, `width` by `height`.
    let arm = |x: f32, y: f32, width: f32, height: f32| {
        div()
            .absolute()
            .left(px(CROSSHAIR_GAP + CROSSHAIR_ARM + x))
            .top(px(CROSSHAIR_GAP + CROSSHAIR_ARM + y))
            .w(px(width))
            .h(px(height))
            .bg(white())
            .border_1()
            .border_color(gpui::black().opacity(0.65))
    };
    let thickness = 4.0;
    let across = -thickness / 2.0;
    let out = CROSSHAIR_GAP;
    let back = -CROSSHAIR_GAP - CROSSHAIR_ARM;
    // No size of its own beyond the arms, and no listeners: the mouse goes
    // through to the viewport.
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .relative()
                .size(px(2.0 * (CROSSHAIR_GAP + CROSSHAIR_ARM)))
                .child(arm(out, across, CROSSHAIR_ARM, thickness))
                .child(arm(back, across, CROSSHAIR_ARM, thickness))
                .child(arm(across, out, thickness, CROSSHAIR_ARM))
                .child(arm(across, back, thickness, CROSSHAIR_ARM)),
        )
}
