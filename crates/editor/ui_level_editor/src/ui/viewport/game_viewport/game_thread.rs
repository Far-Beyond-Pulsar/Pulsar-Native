//! The thread a running game lives on.
//!
//! The game is started, ticked, sent input and shut down here, so a slow tick
//! never holds up the editor's UI and a busy UI never holds up the game. Both
//! hostings use it: a game library keeps its state in a thread-local, so every
//! call to it must come from one thread, and an in-editor game is not `Send`.
//!
//! The Game tab sends [`Command`]s and reads [`Status`] back each frame. It
//! never waits for the thread, except in [`GameThread::stop`], after which the
//! editor's world is the editor's again. The thread for its part only ever
//! *tries* the shared play state's lock, so that wait cannot deadlock.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use editor_task_queue::{ServiceDescription, ServiceHandle, TaskContext, ThreadRole};
use engine_backend::services::render_runtimes::FrameTarget as _;
use engine_backend::services::PieBlit;
use gpui::WgpuSurfaceHandle;
use parking_lot::{Mutex, RwLock};
use pulsar_pie_abi::InputEvent;
use ui_helio_viewport::SurfaceTarget;

use super::frame_times::FrameTimes;
use super::inspecting::Inspections;
use super::running::RunningGame;
use super::screenshot::{self, UnseenFrames};
use super::EVENTS_POLL;
use crate::state::{LevelEditorState, PlayCall, PlayInspect};

/// A game's tick and its renderer's construction recurse deeper than a
/// thread's default stack allows for.
const STACK_BYTES: usize = 16 * 1024 * 1024;
/// The tick rate where the window names no display refresh.
const FALLBACK_HZ: f64 = 60.0;

/// What the Game tab asks of the running game. Applied in order, between ticks.
enum Command {
    Input(InputEvent),
    /// Whether the tab is on screen, and the surface's size.
    View {
        painted: bool,
        width: u32,
        height: u32,
    },
    Asset(Box<plugin_editor_api::AssetUpdated>),
    Pause(bool),
    Step(u32),
    /// Whether the events overlay is open.
    WatchEvents(bool),
    Inspect(Box<PlayInspect>),
    Call(Box<PlayCall>),
    Stop,
}

/// Where the game is in its life.
#[derive(Debug, Default, Clone)]
pub(super) enum Stage {
    #[default]
    Starting,
    Running {
        supports_control: bool,
    },
    Failed(String),
}

/// What the game reports back.
#[derive(Default)]
pub(super) struct Status {
    pub stage: Stage,
    pub paused: bool,
    /// The frames the game has been through since it started.
    pub frames: u64,
    /// Pause and resume commands not yet applied: until then `paused` is what
    /// the tab last asked for.
    pending_pauses: u32,
    /// The game asked to quit, or can no longer run. It is not ticked again.
    pub quit_requested: bool,
    /// Why it can no longer be drawn. It is not ticked again.
    pub draw_failure: Option<String>,
    /// Script problems not yet taken by the tab.
    pub problems: Vec<pulsar_events::ScriptProblem>,
    /// A new event hub snapshot, while the overlay is open.
    pub events: Option<pulsar_events::EventsSnapshot>,
}

/// What the thread needs besides the game.
pub(super) struct GameHost {
    pub shared_state: Arc<RwLock<LevelEditorState>>,
    pub surface: WgpuSurfaceHandle,
    pub frames_published: Arc<std::sync::atomic::AtomicU64>,
    pub display_refresh_millihertz: Arc<AtomicU32>,
    pub frame_times: FrameTimes,
}

/// The Game tab's handle on its game.
pub(super) struct GameThread {
    commands: Sender<Command>,
    status: Arc<Mutex<Status>>,
    service: Option<ServiceHandle<()>>,
    /// Hosted in the editor's process, not loaded from a library.
    in_editor: bool,
    /// The last [`Command::View`] sent.
    view: Option<(bool, u32, u32)>,
    watching_events: bool,
}

impl GameThread {
    /// Start a thread that runs `start` and then drives the game it made.
    /// `in_editor` says which kind of game that is.
    pub(super) fn spawn(
        host: GameHost,
        in_editor: bool,
        start: impl FnOnce() -> Result<RunningGame, String> + Send + 'static,
    ) -> Result<Self, String> {
        let (commands, received) = channel();
        let status = Arc::new(Mutex::new(Status::default()));
        let shared = status.clone();
        let service = editor_task_queue::spawn_service(
            ServiceDescription::new(
                "Play in Editor game",
                "Play",
                "pie-game",
                ThreadRole::Service,
            )
            // Loading a game library builds its pipelines.
            .heartbeat(Duration::from_secs(60))
            .stack_size(STACK_BYTES),
            move |task| run(task, host, shared, received, start),
        )
        .map_err(|error| format!("Could not start the game's thread: {error}"))?;
        Ok(Self {
            commands,
            status,
            service: Some(service),
            in_editor,
            view: None,
            watching_events: false,
        })
    }

    pub(super) fn is_in_editor(&self) -> bool {
        self.in_editor
    }

    /// What the game last reported. Keep the guard briefly.
    pub(super) fn status(&self) -> parking_lot::MutexGuard<'_, Status> {
        self.status.lock()
    }

    /// Whether the thread ended without being asked to.
    pub(super) fn has_died(&self) -> bool {
        self.service
            .as_ref()
            .is_some_and(ServiceHandle::is_finished)
    }

    /// A send to a thread that ended is dropped; [`Self::has_died`] says so.
    fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub(super) fn input(&self, event: InputEvent) {
        self.send(Command::Input(event));
    }

    pub(super) fn set_view(&mut self, painted: bool, width: u32, height: u32) {
        let view = (painted, width, height);
        if self.view != Some(view) {
            self.view = Some(view);
            self.send(Command::View {
                painted,
                width,
                height,
            });
        }
    }

    pub(super) fn asset_updated(&self, event: plugin_editor_api::AssetUpdated) {
        self.send(Command::Asset(Box::new(event)));
    }

    pub(super) fn set_paused(&self, paused: bool) {
        // Said at once, so that nothing reads the old value meanwhile.
        {
            let mut status = self.status.lock();
            status.paused = paused;
            status.pending_pauses += 1;
        }
        self.send(Command::Pause(paused));
    }

    pub(super) fn step(&self, frames: u32) {
        self.send(Command::Step(frames));
    }

    /// Read the game between two of its frames. A game that ended drops the
    /// call, which its caller hears.
    pub(super) fn inspect(&self, call: PlayInspect) {
        self.send(Command::Inspect(Box::new(call)));
    }

    /// Call a method of the game between two of its frames. A game that ended
    /// drops the call unrun, which its caller hears.
    pub(super) fn call(&self, call: PlayCall) {
        self.send(Command::Call(Box::new(call)));
    }

    pub(super) fn watch_events(&mut self, watching: bool) {
        if self.watching_events != watching {
            self.watching_events = watching;
            self.send(Command::WatchEvents(watching));
        }
    }

    /// Shut the game down and wait until it is gone.
    pub(super) fn stop(&mut self) {
        let Some(service) = self.service.take() else {
            return;
        };
        self.send(Command::Stop);
        if service.join().is_err() {
            tracing::error!("PiE: the game's thread panicked");
        }
    }
}

impl Drop for GameThread {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The thread's side of a running game.
struct Running {
    game: RunningGame,
    host: GameHost,
    status: Arc<Mutex<Status>>,
    /// Where a game library's picture is copied to (an in-editor game's is
    /// drawn by the engine's render thread).
    target: Option<SurfaceTarget>,
    blit: Option<PieBlit>,
    painted: bool,
    size: (u32, u32),
    drawing: bool,
    unseen: UnseenFrames,
    last_tick: Instant,
    watching_events: bool,
    events_polled: Instant,
    /// Reads waiting for their condition.
    inspections: Inspections,
}

fn run(
    task: &TaskContext,
    host: GameHost,
    status: Arc<Mutex<Status>>,
    commands: Receiver<Command>,
    start: impl FnOnce() -> Result<RunningGame, String>,
) {
    task.set_phase("Starting the game");
    let started = catch_unwind(AssertUnwindSafe(start))
        .unwrap_or_else(|_| Err("The game panicked while starting".to_string()));
    let game = match started {
        Ok(game) => game,
        Err(error) => {
            status.lock().stage = Stage::Failed(error);
            return;
        }
    };
    status.lock().stage = Stage::Running {
        supports_control: game.has_simulation_control(),
    };
    task.set_phase("Running");

    let target = (!game.is_in_editor()).then(|| {
        let frame_times = host.frame_times.clone();
        SurfaceTarget::new(
            host.surface.clone(),
            host.frames_published.clone(),
            host.display_refresh_millihertz.clone(),
        )
        .on_publish(move || frame_times.game_frame())
    });
    let size = host.surface.size();
    let mut running = Running {
        game,
        host,
        status,
        target,
        blit: None,
        painted: true,
        size,
        drawing: true,
        unseen: Default::default(),
        last_tick: Instant::now(),
        watching_events: false,
        events_polled: Instant::now(),
        inspections: Default::default(),
    };

    // One tick for each frame the display can show. The game runs the
    // simulation steps that are due, however often it is called.
    let mut due = Instant::now();
    loop {
        match commands.recv_timeout(due.saturating_duration_since(Instant::now())) {
            Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(command) => {
                running.apply(command);
                continue;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        let started = Instant::now();
        running.frame();
        task.tick(started.elapsed());
        due += running.interval();
        // A tick longer than the interval is not made up for.
        due = due.max(Instant::now());
    }
    running.inspections.end("Play was stopped or started again");
    running.game.stop();
}

impl Running {
    fn interval(&self) -> Duration {
        let millihertz = self.host.display_refresh_millihertz.load(Ordering::Relaxed);
        let hz = if millihertz > 0 {
            f64::from(millihertz) / 1000.0
        } else {
            FALLBACK_HZ
        };
        Duration::from_secs_f64(1.0 / hz.max(1.0))
    }

    fn apply(&mut self, command: Command) {
        match command {
            Command::Input(event) => self.game.input(&event),
            Command::View {
                painted,
                width,
                height,
            } => {
                self.painted = painted;
                self.size = (width, height);
            }
            Command::Asset(event) => self.game.asset_updated(&event),
            Command::Pause(pause) => {
                if pause {
                    self.game.pause();
                } else {
                    self.game.resume();
                }
                let mut status = self.status.lock();
                status.pending_pauses = status.pending_pauses.saturating_sub(1);
            }
            Command::Step(frames) => {
                self.game.step(frames);
            }
            Command::WatchEvents(watching) => {
                self.watching_events = watching;
                // Poll right away when opened.
                self.events_polled = Instant::now() - EVENTS_POLL;
            }
            // Ends the loop before it gets here.
            Command::Stop => {}
            Command::Inspect(call) => {
                let game = &self.game;
                self.inspections
                    .begin(*call, Instant::now(), &mut |request| game.request(request));
                self.end_inspections_of_an_ended_game();
            }
            Command::Call(call) => {
                let ended = self.why_ended();
                let game = &self.game;
                super::inspecting::run_call(*call, ended, &mut |request| game.request(request));
                self.end_inspections_of_an_ended_game();
            }
        }
    }

    /// A game that quit or cannot be drawn is not ticked again: nothing it is
    /// waited for will come.
    fn end_inspections_of_an_ended_game(&mut self) {
        if let Some(why) = self.why_ended() {
            self.inspections.end(why);
        }
    }

    /// Why the game is no longer ticked, if it is not.
    fn why_ended(&self) -> Option<&'static str> {
        let status = self.status.lock();
        if self.game.has_crashed() {
            Some("the game crashed (see logs_query)")
        } else if status.quit_requested {
            Some("the game quit")
        } else if status.draw_failure.is_some() {
            Some("the game cannot be drawn and Play is ending")
        } else {
            None
        }
    }

    /// Advance the game to now, and see to what it shows and reports.
    fn frame(&mut self) {
        // Whether Stop was asked for, and a screenshot or a flight is waited
        // for. A lock that is taken answers next time.
        let Some((stopping, screenshot, flight)) = self.host.shared_state.try_read().map(|state| {
            let pie = &state.play.pie;
            (
                pie.stop_requested || pie.restore_after_stop,
                pie.pending_screenshot.is_some(),
                pie.pending_flight.is_some(),
            )
        }) else {
            return;
        };
        // After a Stop the editor takes the world back, whether or not the
        // tab gets to stop the game first. An ended game is not ticked either.
        let ended = {
            let status = self.status.lock();
            status.quit_requested || status.draw_failure.is_some()
        };
        if stopping || ended {
            return;
        }

        let (size, settled) = self.unseen.plan(self.painted, self.size, screenshot);
        // An in-editor game draws on the render thread into the surface, which
        // nobody composites while unseen (and is a pixel when minimized): draw
        // a screenshot's frames here instead.
        let offscreen = screenshot && !self.painted && self.game.is_in_editor();
        let draw = self.painted || (screenshot && !offscreen);
        if draw {
            self.game.resize(size.0, size.1);
        }
        self.game.set_drawing(draw);
        // Only a game on screen is measured: an unseen one draws no frames.
        if flight && self.painted {
            let flight = self
                .host
                .shared_state
                .try_write()
                .and_then(|mut state| state.play.pie.pending_flight.take());
            if let Some(flight) = flight {
                let paced_hz = self.interval().as_secs_f32().recip();
                self.game.fly(flight, paced_hz);
            }
        }
        if draw != self.drawing {
            self.drawing = draw;
            self.host.frame_times.gap();
        }
        self.tick();
        if offscreen {
            self.game.draw_offscreen(size.0, size.1);
        }
        if screenshot && settled {
            screenshot::serve(&self.host.surface, &self.game, &self.host.shared_state);
        }
        if draw {
            self.present();
        }
        self.report();
        // Between this frame and the next one. A crashed game is not read.
        if self.game.has_crashed() {
            self.end_inspections_of_an_ended_game();
        }
        let game = &self.game;
        self.inspections
            .look(Instant::now(), &mut |request| game.request(request));
        self.end_inspections_of_an_ended_game();
    }

    fn tick(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32().min(0.1);
        self.last_tick = now;
        // A game library submits its frame from its tick: hold the submit
        // permission, so that a window resize cannot race it. An in-editor
        // game's frames take it where they are drawn.
        let _permission = (!self.game.is_in_editor()).then(|| self.host.surface.submit_guard());
        self.game.tick(dt);
        self.host.frame_times.tick(now.elapsed());
    }

    /// Copy a game library's picture into the surface and publish it.
    fn present(&mut self) {
        let Some(target) = &self.target else {
            return;
        };
        let Some(texture) = self.game.out_texture() else {
            return;
        };
        let (device, queue, format) = (target.device(), target.queue(), target.format());
        if self.blit.as_ref().map(|blit| blit.format) != Some(format) {
            self.blit = Some(PieBlit::new(&device, format));
        }
        let Some(blit) = &mut self.blit else {
            return;
        };
        target.draw(&mut |view, _, _| blit.blit(&device, &queue, &texture, view));
    }

    /// Tell the tab how the game is doing.
    fn report(&mut self) {
        let problems = self.game.take_problems();
        // Paused before the next frame, when the setting says so.
        if super::pause_on_script_error()
            && problems
                .iter()
                .any(|p| p.severity == pulsar_events::ProblemSeverity::Error)
        {
            self.game.pause();
        }
        let events = (self.watching_events && self.events_polled.elapsed() >= EVENTS_POLL)
            .then(|| {
                self.events_polled = Instant::now();
                self.game.events_snapshot()
            })
            .flatten();
        let paused = self.game.is_paused().unwrap_or(false);
        let quit_requested = self.game.quit_requested();
        let draw_failure = self.game.draw_failure();
        let mut status = self.status.lock();
        status.frames += 1;
        // A command sent since `paused` was read has the say.
        if status.pending_pauses == 0 {
            status.paused = paused;
        }
        status.quit_requested = quit_requested;
        status.draw_failure = draw_failure;
        status.problems.extend(problems);
        if events.is_some() {
            status.events = events;
        }
    }
}
