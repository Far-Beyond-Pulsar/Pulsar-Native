#[cfg(not(target_arch = "wasm32"))]
mod debugging;
pub mod levels;
mod phases;
mod saves;
#[cfg(feature = "client")]
mod windowed;
mod zones;

use crate::game_control::HostRequest;
use crate::tick_stats;
use crate::time::to_scenedb_time;
use engine_backend::scene::frames::{FrameTime, KeptFrames};
use engine_backend::scene::lock::SceneLockExt as _;

use parking_lot::RwLock;
use pulsar_core::{Clock, GameTime, TaskPool, TickMode};
use pulsar_scenedb::Schedule;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// The main game loop.
///
/// Drives:
/// 1. A `Schedule` — ordered set of ECS systems.
/// 2. The component lifecycle — native script actors and components
///    (`begin_play`, `tick`, `end_play`; see [`crate::lifecycle`]).
/// 3. A `TaskPool` — background async tasks.
///
/// All three run against ONE authoritative world state:
/// `scene_store`, an `engine_backend::scene::SharedScene` wrapping SceneDB --
/// the same store renderers read. A mutation made by a
/// system or actor is visible to the renderer's next frame rebuild, and a
/// level hydrated into the store after `setup()` is visible to gameplay on
/// its next tick; there is no second world copy anywhere.
///
/// ## Locking protocol
///
/// `tick_once` acquires the store's write lock ONCE PER PHASE (schedule →
/// actors → script events), dropping it between phases so render/editor
/// threads are never blocked for a whole tick. Phase code must never stash
/// the guard: borrow it, mutate, let it drop.
///
/// ## Headless (no window)
/// ```rust,ignore
/// game.run_blocking();
/// ```
///
/// ## Windowed (Helio renderer, multiple windows supported)
/// ```rust,ignore
/// let event_loop = winit::event_loop::EventLoop::with_user_event().build().unwrap();
/// game.run_with_windows(event_loop);   // blocks on main thread
/// ```
pub struct TickLoop {
    /// THE authoritative scene state: SceneDB-backed, shared with every
    /// renderer and editor surface that holds the same handle. Systems and
    /// actors receive `&mut World` borrows of `scene_store.write().world`
    /// per phase; anything they spawn/mutate is globally visible.
    pub scene_store: engine_backend::scene::SharedScene,
    pub schedule: Schedule,
    /// The native script actors this loop runs through the component
    /// lifecycle (`crate::lifecycle`); the session scope holds a handle.
    pub(crate) actor_bank: crate::lifecycle::ActorBank,
    /// The actor types a level's `NativeScriptComponent`s can name
    /// (`crate::placed_actors`); the session scope holds a handle.
    pub(crate) actor_types: crate::placed_actors::ActorTypes,
    pub tasks: Arc<TaskPool>,
    /// The script phase: the script runtime, following the world's class
    /// instances (see `crate::scripting::ScriptDriver`). `None` runs no
    /// scripts; [`enable_scripting`](Self::enable_scripting) creates it.
    pub scripts: Option<Arc<Mutex<crate::scripting::ScriptDriver>>>,
    /// The script driver's inbox, registered in the session's scope so the
    /// component lifecycle reaches it (`pulsar_class::lifecycle`); put back
    /// each tick, since a session end or a replaced world drops resources.
    class_inbox: Option<pulsar_class::ClassInbox>,
    /// The session's engine event hub (`pulsar_events::EventHub`): built-in
    /// events, script events and plugin events, flushed at four fixed
    /// points of every tick (see [`tick_once`](Self::tick_once)). The
    /// script driver is attached to it by
    /// [`enable_scripting`](Self::enable_scripting). Publish input with
    /// [`publish_input`](Self::publish_input).
    pub events: pulsar_events::EventHub,
    /// Component lifecycle state for macro-registered live SceneDB rows.
    /// Contains identities only; component data remains authoritative in
    /// `scene_store` and is borrowed in place for each callback.
    component_runtime: pulsar_world_registry::ComponentRuntimeState,
    /// Warns when a `Static`/`Stationary` object moves during play.
    /// Opened at the first tick, so level setup before it is not reported.
    static_moves: Option<helio_component::StaticMoveWatch>,
    /// The time of the next tick, from a host that knows it
    /// ([`set_frame_time`](Self::set_frame_time)).
    frame_time: Option<FrameTime>,
    /// How the next level's frames go on, while the last one is still played
    /// ([`start_frame_time`](Self::start_frame_time)).
    frames_to_come: Option<(FrameTime, Option<KeptFrames>)>,
    frames_started: Option<phases::FramesStarted>,
    /// The Blueprints the loaded level assigned to the engine roles (game
    /// mode, player controller, player character, game state), resolved
    /// and checked but not spawned. Empty until a level is loaded; see
    /// [`world_roles`](Self::world_roles).
    pub(crate) world_roles: pulsar_traits::WorldRoles,
    /// Whether a possessed pawn owns the local player's input; set by the
    /// script driver, read by the hosts' free cameras (see
    /// [`possession_gate`](Self::possession_gate)).
    possession: crate::possession::PossessionGate,
    /// The entity each local player's view follows; set by the script driver
    /// (possession), read by the hosts' camera selection (see
    /// [`view_targets`](Self::view_targets)).
    view_targets: crate::view_target::ViewTargets,
    /// Read ahead by the host of a Play session; see [`crate::play_content`].
    pub(crate) play_content: crate::play_content::PlayContent,
    /// The player's head while a headset shows the game; set by its host (see
    /// [`head_view`](Self::head_view)).
    head_view: crate::host_view::HostView,
    /// The free camera, or one pushed to the window; set by the host (see
    /// [`free_view`](Self::free_view)).
    free_view: crate::host_view::HostView,
    /// Set by [`run_with_windows`][Self::run_with_windows]; game code can
    /// clone this to open/close/configure windows from actors and systems.
    #[cfg(feature = "client")]
    pub window_manager: Option<Arc<crate::window::WindowManager>>,
    clock: Clock,
    mode: TickMode,
    running: Arc<AtomicBool>,
    /// Shared running flag — lets external code stop the loop.
    pub running_flag: Arc<AtomicBool>,
    // ── Native hot-reload bookkeeping (see scripts.rs) ────────────────
    /// Surviving [`ScriptTag`]s collected by `begin_script_reload`, consumed
    /// one-per-registration until empty.
    pub(crate) pending_rebinds: Vec<crate::scripts::RebindTarget>,
    /// Set once a reload has been armed, even after every tag is claimed.
    pub(crate) reload_armed: bool,
    // ── Pause / step (Play-in-Editor simulate controls) ───────────────
    paused: bool,
    pending_steps: u32,
    /// The last tick's time before dilation, which a paused tick reports again.
    last_time: GameTime,
    /// How far game time is behind the clock's after dilation, in seconds
    /// (negative when ahead).
    dilation_lag: f64,
    /// Problems scripts raised, kept for [`take_script_problems`](Self::take_script_problems)
    /// while [`collect_script_problems`](Self::collect_script_problems) is on.
    script_problems: Vec<pulsar_events::ScriptProblem>,
    collect_problems: bool,
    /// A render loop on another thread pumps the world's assets every frame
    /// (the windowed host): a tick then leaves it alone. Binding an asset
    /// takes the scene's write lock and, for textures and meshes, touches the
    /// GPU, so two threads doing it stall each other and the frame.
    render_loop_pumps_assets: bool,
    /// Mouse motion accumulated by the OS-side input thread, drained where the
    /// tick reads input ([`crate::pointer`]).
    pointer: Option<Arc<crate::pointer::PointerSampler>>,
    /// When frames start, so the tick can end just before one does
    /// ([`crate::frame_pacer`]).
    pacer: Option<Arc<crate::frame_pacer::FramePacer>>,
    stats: crate::tick_stats::TickStats,
    script_stats: ScriptStats,
    /// The level requests: prepare, end the old level, hydrate (`levels`).
    levels: levels::LevelFlow,
    /// Saved games: what changed in the level, and what is being written.
    saves: saves::SaveFlow,
    /// The language the game is shown in.
    pub(crate) language: crate::localization::tick::LanguageFlow,
    /// The part of the world this server has, when it is divided.
    zoned: Option<zones::Zoned>,
    /// The editor that sends this game its changed code.
    #[cfg(feature = "hot-reload")]
    pub(crate) hot_reload: Option<crate::hot_reload::HotReload>,
    /// The editor that asks this game about its world
    /// (`engine_backend::services::game_line`).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) editor_line: Option<engine_backend::services::game_line::EditorLine>,
    /// Paused by the script debugger, at a stop (`debugging`).
    #[cfg(not(target_arch = "wasm32"))]
    debug_paused: bool,
    /// A script call is stopped in the debugger, whoever paused the game.
    debug_stopped: bool,
    /// The network session, when this game hosts or has joined one
    /// (`crate::net`).
    pub(crate) net: Option<Box<crate::net::NetSession>>,
    pub(crate) net_launch: Option<crate::net::NetLaunch>,
    /// The session service to use instead of the project's
    /// (`TickLoop::set_session_service`).
    pub(crate) session_service: Option<String>,
    /// A search for games that was not answered yet.
    pub(crate) searching: Option<crate::net::Searching>,
    pub(crate) asking: Option<crate::net::Asking>,
    /// Who plays here, once a network asked.
    pub(crate) player: Option<crate::net::HeldKey>,
    /// Whom a server does not let in, if not in the file beside the saves.
    pub(crate) refused: Option<std::path::PathBuf>,
    /// What scripts ask of the host, and level events for it.
    control: crate::game_control::GameControl,
    /// Reloads updated assets in a world this loop built (SceneDB#84). A
    /// loop over a host's world leaves that to the host, which keeps its
    /// own world current.
    _asset_reloads: Option<pulsar_events::AssetSubscription>,
}

/// Totals of what the script phase did since the loop was created.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct ScriptStats {
    /// Script phases run.
    pub frames: u64,
    /// Instances started (`begin_play` queued).
    pub started: u64,
    /// Instances stopped.
    pub stopped: u64,
    /// Objects built by `world::spawn` / `world::spawn_child`.
    pub spawned: u64,
    /// Objects removed by `world::destroy`.
    pub destroyed: u64,
    /// Script runtime errors.
    pub script_errors: u64,
    /// Class modules that did not load or link.
    pub load_errors: u64,
    /// Scene-lock time of the script phase, in microseconds: the write
    /// lock (what blocks the renderer) and the shared read stage. `last_*`
    /// is the latest frame, `max_*` the worst since the loop was created.
    pub write_lock_hold_last_us: u64,
    pub write_lock_hold_max_us: u64,
    pub write_lock_wait_max_us: u64,
    pub read_stage_last_us: u64,
    pub read_stage_max_us: u64,
    /// Instances the latest frame ran under the shared lock / the write lock.
    pub read_instances_last: u64,
    pub write_instances_last: u64,
    /// Threads the latest read stage used.
    pub read_threads_last: u64,
}

impl ScriptStats {
    fn absorb(&mut self, report: &crate::scripting::DriverReport) {
        self.frames += 1;
        if let Some(locks) = &report.locks {
            let us = |d: std::time::Duration| d.as_micros().min(u128::from(u64::MAX)) as u64;
            self.write_lock_hold_last_us = us(locks.write_hold);
            self.write_lock_hold_max_us = self.write_lock_hold_max_us.max(us(locks.write_hold));
            self.write_lock_wait_max_us = self.write_lock_wait_max_us.max(us(locks.write_wait));
            self.read_stage_last_us = us(locks.read_hold);
            self.read_stage_max_us = self.read_stage_max_us.max(us(locks.read_hold));
            self.read_instances_last = locks.phase.read_instances as u64;
            self.write_instances_last = locks.phase.write_instances as u64;
            self.read_threads_last = locks.phase.read_threads as u64;
        }

        self.started += report.started.len() as u64;
        self.stopped += report.stopped.len() as u64;
        self.spawned += report.spawned.len() as u64;
        self.destroyed += report.destroyed.len() as u64;
        // Log the first errors; a handler failing every tick would flood.
        for error in &report.script_errors {
            if self.script_errors < LOGGED_SCRIPT_ERRORS {
                tracing::error!("script error: {error}");
            } else if self.script_errors == LOGGED_SCRIPT_ERRORS {
                tracing::error!("further script errors are counted but not logged");
            }
            self.script_errors += 1;
        }
        self.load_errors += report.load_errors.len() as u64;
    }
}

/// Script runtime errors logged before the rest are only counted.
const LOGGED_SCRIPT_ERRORS: u64 = 50;

/// Problems kept between two [`TickLoop::take_script_problems`] calls; the
/// oldest are dropped past this.
const MAX_KEPT_PROBLEMS: usize = 256;

/// The simulation step of one [`TickLoop::step`] in variable-timestep mode.
const STEP_DELTA: std::time::Duration = std::time::Duration::from_micros(16_667);
/// How often the loop looks whether the game is back from the background.
const BACKGROUND_POLL: std::time::Duration = std::time::Duration::from_millis(50);

fn new_component_event_hub() -> pulsar_events::EventHub {
    let hub = pulsar_events::EventHub::new();
    if let Err(error) = pulsar_world_registry::register_component_events(&hub) {
        tracing::error!(%error, "failed to register native component events");
    }
    hub
}

impl TickLoop {
    /// Build a new `TickLoop` with its own fresh scene store.
    ///
    /// - `mode` — tick timing strategy.
    /// - `task_threads` — number of background threads in the `TaskPool`.
    ///
    /// The store starts empty; levels hydrate into it later via
    /// `engine_backend::scene::RuntimeLevel::load_into` (play mode), or
    /// actors register into it during `setup()`. To share this exact store
    /// with a renderer, clone [`Self::scene_store`] before handing the loop
    /// to a runner.
    pub fn new(mode: TickMode, task_threads: usize) -> Self {
        let max_delta = match mode {
            TickMode::Fixed { dt } => dt * 5,
            TickMode::Variable { max_delta } => max_delta,
        };
        let running = Arc::new(AtomicBool::new(false));
        let scene_store: engine_backend::scene::SharedScene =
            Arc::new(RwLock::new(engine_backend::scene::new_scene()));
        let asset_reloads = engine_backend::scene::subscribe_asset_reloads(&scene_store);
        Self {
            scene_store,
            schedule: Schedule::new(),
            actor_bank: crate::lifecycle::ActorBank::default(),
            actor_types: crate::placed_actors::ActorTypes::default(),
            tasks: Arc::new(TaskPool::new(task_threads)),
            scripts: None,
            class_inbox: None,
            events: new_component_event_hub(),
            component_runtime: pulsar_world_registry::Session::new(
                pulsar_world_registry::SessionKind::Standalone,
            ),
            static_moves: None,
            frame_time: None,
            frames_to_come: None,
            frames_started: None,
            world_roles: pulsar_traits::WorldRoles::default(),
            possession: crate::possession::PossessionGate::new(),
            view_targets: crate::view_target::ViewTargets::new(),
            play_content: Default::default(),
            head_view: crate::host_view::HostView::new(),
            free_view: crate::host_view::HostView::new(),
            #[cfg(feature = "client")]
            window_manager: None,
            clock: Clock::new(max_delta),
            mode,
            running: running.clone(),
            running_flag: running,
            pending_rebinds: Vec::new(),
            reload_armed: false,
            paused: false,
            pending_steps: 0,
            dilation_lag: 0.0,
            last_time: GameTime {
                elapsed: std::time::Duration::ZERO,
                delta: std::time::Duration::ZERO,
                tick: 0,
            },
            script_problems: Vec::new(),
            collect_problems: false,
            render_loop_pumps_assets: false,
            pointer: None,
            pacer: None,
            stats: Default::default(),
            script_stats: ScriptStats::default(),
            levels: Default::default(),
            saves: Default::default(),
            language: Default::default(),
            zoned: None,
            #[cfg(feature = "hot-reload")]
            hot_reload: None,
            #[cfg(not(target_arch = "wasm32"))]
            editor_line: None,
            #[cfg(not(target_arch = "wasm32"))]
            debug_paused: false,
            debug_stopped: false,
            net: None,
            net_launch: None,
            session_service: None,
            searching: None,
            asking: None,
            player: None,
            refused: None,
            control: Default::default(),
            _asset_reloads: Some(asset_reloads),
        }
    }

    /// [`with_scene_store`](Self::with_scene_store) for a new game, which begins
    /// at time 0 whatever was played in the world before.
    pub fn for_new_game(
        scene_store: engine_backend::scene::SharedScene,
        mode: TickMode,
        task_threads: usize,
    ) -> Self {
        let mut game = Self::with_scene_store(scene_store, mode, task_threads);
        game.begin_new_game();
        game
    }

    /// Build a `TickLoop` over an EXISTING shared store -- the ABI v2 PIE
    /// path: the guest adopts the HOST's authoritative world instead
    /// of constructing its own, so editor edits and gameplay mutations hit
    /// one world. The handle must be the same `Arc` the host transferred;
    /// see `pulsar_pie_abi`'s module doc for the single-count transfer rule.
    ///
    /// The game that was played in it goes on. For another one,
    /// [`for_new_game`](Self::for_new_game).
    pub fn with_scene_store(
        scene_store: engine_backend::scene::SharedScene,
        mode: TickMode,
        task_threads: usize,
    ) -> Self {
        let max_delta = match mode {
            TickMode::Fixed { dt } => dt * 5,
            TickMode::Variable { max_delta } => max_delta,
        };

        let running = Arc::new(AtomicBool::new(false));
        Self {
            scene_store,
            schedule: Schedule::new(),
            actor_bank: crate::lifecycle::ActorBank::default(),
            actor_types: crate::placed_actors::ActorTypes::default(),
            tasks: Arc::new(TaskPool::new(task_threads)),
            scripts: None,
            class_inbox: None,
            events: new_component_event_hub(),
            component_runtime: pulsar_world_registry::Session::new(
                pulsar_world_registry::SessionKind::PlayInEditor,
            ),
            static_moves: None,
            frame_time: None,
            frames_to_come: None,
            frames_started: None,
            world_roles: pulsar_traits::WorldRoles::default(),
            possession: crate::possession::PossessionGate::new(),
            view_targets: crate::view_target::ViewTargets::new(),
            play_content: Default::default(),
            head_view: crate::host_view::HostView::new(),
            free_view: crate::host_view::HostView::new(),
            #[cfg(feature = "client")]
            window_manager: None,
            clock: Clock::new(max_delta),
            mode,
            running: running.clone(),
            running_flag: running,
            pending_rebinds: Vec::new(),
            reload_armed: false,
            paused: false,
            pending_steps: 0,
            dilation_lag: 0.0,
            last_time: GameTime {
                elapsed: std::time::Duration::ZERO,
                delta: std::time::Duration::ZERO,
                tick: 0,
            },
            script_problems: Vec::new(),
            collect_problems: false,
            render_loop_pumps_assets: false,
            pointer: None,
            pacer: None,
            stats: Default::default(),
            script_stats: ScriptStats::default(),
            levels: Default::default(),
            saves: Default::default(),
            language: Default::default(),
            zoned: None,
            #[cfg(feature = "hot-reload")]
            hot_reload: None,
            #[cfg(not(target_arch = "wasm32"))]
            editor_line: None,
            #[cfg(not(target_arch = "wasm32"))]
            debug_paused: false,
            debug_stopped: false,
            net: None,
            net_launch: None,
            session_service: None,
            searching: None,
            asking: None,
            player: None,
            refused: None,
            control: Default::default(),
            _asset_reloads: None,
        }
    }

    /// Execute one logical tick against the shared world.
    ///
    /// Returns the `GameTime` snapshot for this tick.
    ///
    /// While [paused](Self::set_paused) nothing runs (no systems, actors,
    /// scripts or event flushes) and the last tick's time comes back with a
    /// zero delta, unless a [`step`](Self::step) is pending: then one tick
    /// runs with a fixed delta (the fixed timestep, or 1/60 s).
    pub fn tick_once(&mut self) -> GameTime {
        #[cfg(feature = "hot-reload")]
        self.follow_editor();
        #[cfg(not(target_arch = "wasm32"))]
        self.answer_editor();
        if self.paused {
            if self.pending_steps == 0 {
                return GameTime {
                    delta: std::time::Duration::ZERO,
                    elapsed: self.dilated_elapsed(self.last_time.elapsed),
                    ..self.last_time
                };
            }
            self.pending_steps -= 1;
            let delta = match self.mode {
                TickMode::Fixed { dt } => dt,
                TickMode::Variable { .. } => STEP_DELTA,
            };
            self.clock.tick_counter += 1;
            let time = GameTime {
                elapsed: self.last_time.elapsed + delta,
                delta,
                tick: self.last_time.tick + 1,
            };
            return self.run_tick(time);
        }
        let time = match self.mode {
            TickMode::Fixed { dt } => {
                let t = self.clock.tick_counter;
                self.clock.tick_counter += 1;
                GameTime {
                    elapsed: dt * t as u32,
                    delta: dt,
                    tick: t,
                }
            }
            TickMode::Variable { .. } => self.clock.tick(),
        };
        self.run_tick(time)
    }

    /// One tick that advances game time by exactly `delta`, whatever the mode
    /// and whether or not the loop is paused: a host whose clock is not the
    /// wall's (a movie render steps by frames and parts of frames).
    pub fn tick_by(&mut self, delta: std::time::Duration) -> GameTime {
        self.clock.tick_counter += 1;
        let time = GameTime {
            elapsed: self.last_time.elapsed + delta,
            delta,
            tick: self.last_time.tick + 1,
        };
        self.run_tick(time)
    }

    /// Pause or resume the simulation (Play-in-Editor's pause button).
    /// Rendering is the host's business and goes on.
    pub fn set_paused(&mut self, paused: bool) {
        if self.paused == paused {
            return;
        }
        self.paused = paused;
        if self.levels.has_level() {
            // While nothing ticks, the renderer shows what the editor changes.
            self.pace_sublevels(!paused);
        }
        if paused {
            engine_backend::scene::game_hooks::pause(self.component_runtime.scope_mut());
        } else {
            self.pending_steps = 0;
            // The paused wall time is not game time.
            self.clock.skip_to_now();
        }
    }

    /// Whether the simulation is paused.
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Whether a script call is stopped in the debugger.
    #[cfg(feature = "client")]
    pub(crate) fn stopped_in_debugger(&self) -> bool {
        self.debug_stopped
    }

    /// While paused: run `frames` more ticks, one per [`tick_once`](Self::tick_once)
    /// call. Ignored while running.
    pub fn step(&mut self, frames: u32) {
        if self.paused {
            self.pending_steps = self.pending_steps.saturating_add(frames);
        }
    }

    /// The game time of one tick; `None` in variable-step mode, where a tick
    /// takes the wall time since the last one.
    #[cfg(feature = "client")]
    pub(crate) fn fixed_step(&self) -> Option<std::time::Duration> {
        match self.mode {
            TickMode::Fixed { dt } => Some(dt),
            TickMode::Variable { .. } => None,
        }
    }

    /// Ticks run so far (paused ticks do not count).
    pub fn ticks(&self) -> u64 {
        self.last_time.tick
    }

    /// Keep the problems scripts raise (errors, link errors, dropped
    /// waiting calls, as editor problems) for [`take_script_problems`](Self::take_script_problems).
    /// Play-in-Editor turns it on; without it they are only logged.
    pub fn collect_script_problems(&mut self, on: bool) {
        self.collect_problems = on;
        if !on {
            self.script_problems.clear();
        }
    }

    /// The problems collected since the last call.
    pub fn take_script_problems(&mut self) -> Vec<pulsar_events::ScriptProblem> {
        // A Rust class that panicked is told of whether or not scripts'
        // problems are collected.
        let session = self.component_runtime.scope_mut();
        if let Some(faults) = session.resource_mut::<crate::class::ClassFaults>() {
            self.script_problems.extend(faults.take_problems());
        }
        std::mem::take(&mut self.script_problems)
    }

    /// Whether a possessed pawn owns the local player's input. Clone it
    /// before the loop moves to its thread: the built-in free camera stands
    /// down while it is set.
    pub fn possession_gate(&self) -> crate::possession::PossessionGate {
        self.possession.clone()
    }

    /// The entity each local player's view follows (possession sets the
    /// local player's to the pawn). Clone it before the loop moves to its
    /// thread: the hosts' camera selection reads it each frame.
    pub fn view_targets(&self) -> crate::view_target::ViewTargets {
        self.view_targets.clone()
    }

    /// Where a player in a headset looks from. Clone it before the loop moves
    /// to its thread: the headset's host sets it each frame.
    pub fn head_view(&self) -> crate::host_view::HostView {
        self.head_view.clone()
    }

    /// Where the camera is that shows a world without one, and that a player
    /// flies. Clone it before the loop moves to its thread: every host that
    /// draws through a free camera sets it.
    pub fn free_view(&self) -> crate::host_view::HostView {
        self.free_view.clone()
    }

    /// What the script phase did so far (instances started, objects
    /// spawned, errors).
    pub fn script_stats(&self) -> &ScriptStats {
        &self.script_stats
    }

    /// Simulate `hz` ticks a second (a fixed step of `1 / hz`). A loop in
    /// variable-step mode is left as it is.
    pub fn set_tick_rate_hz(&mut self, hz: f64) {
        if let TickMode::Fixed { dt } = &mut self.mode {
            *dt = std::time::Duration::from_secs_f64(1.0 / hz.max(1.0));
        }
    }

    /// Let the tick read mouse motion that an OS-side thread accumulated
    /// ([`crate::pointer`]): it is drained, and published as one `MouseMoved`,
    /// where the tick reads input.
    pub fn set_pointer_sampler(&mut self, sampler: Arc<crate::pointer::PointerSampler>) {
        sampler.attach_tick_consumer();
        self.pointer = Some(sampler);
    }

    /// Phase-lock the tick to the display ([`crate::frame_pacer`]).
    pub fn set_frame_pacer(&mut self, pacer: Arc<crate::frame_pacer::FramePacer>) {
        self.pacer = Some(pacer);
    }

    fn dilated_elapsed(&self, elapsed: std::time::Duration) -> std::time::Duration {
        if self.dilation_lag == 0.0 {
            return elapsed;
        }
        let seconds = (elapsed.as_secs_f64() - self.dilation_lag).max(0.0);
        std::time::Duration::from_secs_f64(seconds)
    }

    /// The game time of a tick the clock says is `time`: dilated as the world's
    /// presentation asks. Made here so a director finds it before its first
    /// tick.
    fn dilate(&mut self, time: GameTime) -> GameTime {
        use pulsar_world_registry::pulsar_scene_model::presentation;
        let found = presentation::get(&self.scene_store.read_traced().world);
        let presentation =
            found.unwrap_or_else(|| presentation::of(&mut self.scene_store.write_traced().world));
        presentation.advance_unscaled(time.delta.as_secs_f32());
        // A paused game still ticks, so that its menus work, and no game time
        // passes.
        let scale = if presentation.game_paused() {
            0.0
        } else {
            presentation.time_scale()
        };
        self.control.set_time_scale(scale);
        let delta = if scale == 1.0 {
            time.delta
        } else {
            time.delta.mul_f64(f64::from(scale))
        };
        self.dilation_lag += time.delta.as_secs_f64() - delta.as_secs_f64();
        GameTime {
            delta,
            elapsed: self.dilated_elapsed(time.elapsed),
            tick: time.tick,
        }
    }

    /// The time of a tick on a server that keeps the time of others
    /// ([`Self::steered`]).
    fn steer(&mut self, time: GameTime) -> GameTime {
        let delta = self.steered(time.delta);
        if delta == time.delta {
            return time;
        }
        self.dilation_lag += time.delta.as_secs_f64() - delta.as_secs_f64();
        GameTime {
            delta,
            elapsed: self.dilated_elapsed(self.last_time.elapsed),
            tick: time.tick,
        }
    }

    fn run_tick(&mut self, time: GameTime) -> GameTime {
        self.last_time = time;
        // What plays (saves, streaming) goes by the clock; gameplay by the
        // dilated time.
        let clock_delta = time.delta;
        let time = self.dilate(time);
        let latency_stamp = crate::latency::tick_started();
        profiling::profile_scope!("TickLoop::tick");
        self.stats.begin();
        self.ensure_static_move_watch();

        if let Some(pointer) = &self.pointer {
            // Not while a frame has its turn: it draws the world as the tick
            // before left it (`crate::frame_turn`).
            let _between_frames = self.scene_store.turn();
            pointer.begin_tick();
        }
        self.sample_pointer();
        self.flush_after_input();
        self.stats.mark(tick_stats::INPUT);
        // A level switch happens at this boundary. While a level is partly in
        // the world, nothing of gameplay runs.
        if self.advance_level_flow() {
            self.pump_assets();
            self.run_net(true);
            self.check_static_moves();
            if let Some(pointer) = &self.pointer {
                pointer.end_tick();
            }
            crate::latency::tick_done(latency_stamp);
            self.stats.mark(tick_stats::LEVEL_FLOW);
            self.stats.end();
            return time;
        }
        self.stats.mark(tick_stats::LEVEL_FLOW);
        self.begin_frames();
        let time = self.steer(time);
        self.pass_frame_time(time.delta);
        self.mirrored_go_along();
        self.run_before_systems(time);
        self.run_schedule(to_scenedb_time(time));
        self.run_component_phase(time);
        self.take_loose_along();
        self.flush_component_events();
        crate::latency::tick_systems_done(latency_stamp);

        // Actors can remove/disable live components after their component
        // tick. End their owner-scoped lifecycle now, before a handler or a
        // script runs.
        {
            profiling::profile_scope!("TickLoop::removals_after_components");
            self.process_component_removals();
        }

        self.flush_after_systems();
        self.stats.mark(tick_stats::SYSTEMS);
        self.sync_save_session(clock_delta);
        self.install_languages();
        self.run_script_phase(time);
        self.follow_language();
        self.apply_host_requests();
        self.advance_saves();
        crate::latency::tick_scripts_done(latency_stamp);
        self.stats.mark(tick_stats::SCRIPTS);
        self.stream_level(clock_delta);
        self.sync_sublevels();
        self.stats.mark(tick_stats::STREAMING);

        // Script commands may remove or disable typed components after the
        // native component and actor phases. End those lifecycles this tick
        // as well.
        {
            profiling::profile_scope!("TickLoop::removals_after_scripts");
            self.process_component_removals();
        }

        self.publish_animation_notifies();
        self.flush_after_scripts();
        self.pump_assets();
        self.stats.mark(tick_stats::ASSETS);
        // Last, so the server sends this tick's result and a client's mirror
        // of it wins over what ran here.
        self.run_net(false);
        self.read_changes();
        self.check_static_moves();
        #[cfg(not(target_arch = "wasm32"))]
        self.pause_on_debug_stop();

        // What the sample took is in the world now: the frame's late look stops
        // counting it.
        if let Some(pointer) = &self.pointer {
            pointer.end_tick();
        }
        crate::latency::tick_done(latency_stamp);
        self.stats.mark(tick_stats::NET);
        self.stats.end();
        time
    }

    /// What scripts and Rust classes asked of the host: level loads go to the level flow, the
    /// input mode and quitting to the host's shared [`GameControl`].
    ///
    /// [`GameControl`]: crate::game_control::GameControl
    /// What the local player looks through now.
    fn spectator_start(&self) -> Option<crate::game_control::SpectatorStart> {
        let store = self.scene_store.read_traced();
        let seen = self.view_targets.local_view();
        let camera = crate::camera_selection::select_world_camera(&store, seen)?;
        Some(crate::game_control::SpectatorStart {
            position: camera.position,
            forward: camera.forward,
            coordinate_space: camera.coordinate_space,
        })
    }

    pub(super) fn apply_host_requests(&mut self) {
        let mut requests = self.control.take_asked();
        if let Some(driver) = &self.scripts {
            requests.extend(
                driver
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .take_host_requests(),
            );
        }
        for request in requests {
            match request {
                HostRequest::LoadLevel(level) => self.request_level(level),
                HostRequest::SetInputMode(mode) => {
                    tracing::info!(?mode, "Input mode set");
                    self.control.set_input_mode(mode);
                }
                HostRequest::SetSpectating(on) => {
                    tracing::info!(on, "Spectating set");
                    let start = on.then(|| self.spectator_start()).flatten();
                    self.control.set_spectating(on, start);
                }
                HostRequest::SetCursorFree(free) => self.control.set_cursor_free(free),
                HostRequest::SetCursorHeld(held) => self.control.set_cursor_held(held),
                HostRequest::SetFrameRateCap(fps) => {
                    tracing::info!(fps, "Frame rate cap set");
                    self.control.set_frame_rate_cap(fps);
                }
                HostRequest::SaveGraphicsOptions => {
                    if let Err(error) = self.control.save_graphics() {
                        tracing::warn!("graphics::save: {error}");
                    }
                }
                HostRequest::SaveGame(slot) => self.save_game(slot),
                HostRequest::Autosave { slot, seconds } => {
                    let every = std::time::Duration::from_secs(seconds.into());
                    self.autosave(slot, every);
                }
                HostRequest::LoadGame(slot) => self.load_game(slot),
                HostRequest::DeleteSave(slot) => self.delete_save(slot),
                HostRequest::ForgetLevel(level) => self.forget_level(&level),
                HostRequest::ForgetLevels => self.forget_levels(),
                HostRequest::EndMatch(won) => match &self.scripts {
                    Some(scripts) => scripts
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .end_match(&mut self.scene_store.write().world, won),
                    None => tracing::warn!("No game is running a match to end"),
                },
                HostRequest::RestartLevel => match self.levels.current_level().map(str::to_owned) {
                    Some(level) => self.request_level(level),
                    None => tracing::warn!("game::restart_level: no level is loaded"),
                },
                HostRequest::HostSession {
                    port,
                    password,
                    level,
                } => self.host_session(port, &password, &level),
                HostRequest::JoinSession { address, password } => {
                    self.join_session(&address, &password, None);
                }
                HostRequest::LeaveSession(level) => self.leave_session(&level),
                HostRequest::RemovePlayer {
                    player,
                    reason,
                    for_good,
                } => {
                    if let Err(error) = self.remove_player(player, &reason, for_good) {
                        tracing::warn!("The player stays: {error}");
                    }
                }
                HostRequest::AllowPlayer(identity) => {
                    let allow = crate::net::door::Command::Allow { identity };
                    match self.obey_host(allow) {
                        Ok(said) => tracing::info!("{said}"),
                        Err(error) => tracing::warn!("session::allow_player: {error}"),
                    }
                }
                HostRequest::FindSessions => self.find_sessions(),
                HostRequest::AskServer(address) => self.ask_server(&address),
                HostRequest::InviteFriends => self.invite_friends(),
                HostRequest::Quit => {
                    tracing::info!("The game asked to quit");
                    self.control.request_quit();
                }
            }
        }
    }

    /// What scripts ask of the host, and the level events: clone it before
    /// the loop moves to its thread.
    pub fn control(&self) -> crate::game_control::GameControl {
        self.control.clone()
    }

    /// Spawn the game instance of class `class` (a class folder, GUID or
    /// name): its script starts (`begin_play`, then `on_init`) now, before
    /// any level loads, and it lives until the session ends. Call it once,
    /// after scripting is enabled and before the first level; a level it asks
    /// for in `on_init` is requested when this returns. With no level in the
    /// world yet, the level roles wait for one.
    pub fn start_game_instance(&mut self, class: &str) {
        let Some(driver) = self.scripts.clone() else {
            tracing::error!(
                class,
                "The project has a game instance but scripting is not enabled"
            );
            return;
        };
        self.sync_save_session(std::time::Duration::ZERO);
        self.install_languages();
        {
            let mut driver = driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !self.levels.has_level() {
                driver.hold_level_roles();
            }
            let mut store = self.scene_store.write_traced();
            let report = driver.start_game_instance(&mut store.world, class);
            self.script_stats.absorb(&report);
            if self.collect_problems && report.has_problems() {
                self.script_problems.extend(driver.problems(&report));
            }
        }
        self.apply_host_requests();
    }

    /// Queue an input event (a `pulsar_events::builtin::KeyDown`, ...) on
    /// the global channel; delivered at the next tick's first flush.
    pub fn publish_input<T: pulsar_events::gamma::Event + Send>(&self, event: T) {
        self.events
            .publish(pulsar_events::gamma::Channel::Global, event);
    }

    /// Block the calling thread, running the tick loop at the target rate.
    ///
    /// Returns when `stop()` is called or the running flag is cleared externally.
    pub fn run_blocking(&mut self) {
        self.running.store(true, Ordering::SeqCst);
        self.clock.reset();
        let watch = watch_tick_loop();

        let target_dt = match self.mode {
            TickMode::Fixed { dt } => dt,
            TickMode::Variable { max_delta } => max_delta,
        };

        // Tick `k` is due at `first + k * target_dt` and runs within one step of
        // it. Due times never drift: a tick that ran late or long does not push
        // the ones after it (the simulation runs at its rate on average), and a
        // loop that fell far behind (a stall) starts over instead of racing to
        // catch up.
        let mut due = crate::clock::Instant::now();
        let mut away = false;
        while self.running.load(Ordering::Relaxed) {
            watch.context().heartbeat();
            // Nothing is simulated in the background, and the time away is not
            // game time.
            if self.control.in_background() {
                away = true;
                std::thread::sleep(BACKGROUND_POLL);
                continue;
            }
            if std::mem::take(&mut away) {
                self.clock.skip_to_now();
                due = crate::clock::Instant::now();
            }
            // Inside its window, the moment the tick ends just before the next
            // frame reads the world; when due without a prediction.
            let now = crate::clock::Instant::now();
            match self
                .pacer
                .as_ref()
                .map(|pacer| pacer.next_start(due, target_dt, now))
            {
                // A frame is coming: sleep to just before it and spin the last
                // stretch, since the point is the phase.
                Some(Some(at)) => crate::frame_pacer::sleep_until(at),
                _ => {
                    if let Some(wait) = due.checked_duration_since(now) {
                        std::thread::sleep(wait);
                    }
                }
            }
            // A tick starts between two frames' turns. What it waits for that is
            // not what it costs, which is what the pacer wants.
            drop(self.scene_store.turn());
            let start = crate::clock::Instant::now();
            self.tick_once();
            if let Some(pacer) = &self.pacer {
                pacer.tick_finished(start.elapsed());
            }
            due += target_dt;
            if due + target_dt * 4 < crate::clock::Instant::now() {
                due = crate::clock::Instant::now();
            }
        }

        // A long goodbye is not a stalled tick.
        drop(watch);
        // Loop is shutting down: end the session (components, then scripts;
        // see `end_session`).
        self.end_session();
    }

    /// Turn on the script phase for the project at `project_root`: a script
    /// driver on a fresh runtime (every engine native), following this
    /// loop's world. Idempotent; returns the driver. The generated
    /// `game::setup()` calls this.
    pub fn enable_scripting(
        &mut self,
        project_root: impl Into<std::path::PathBuf>,
    ) -> Arc<Mutex<crate::scripting::ScriptDriver>> {
        let project_root = project_root.into();
        let events = self.events.clone();
        let mut class_inbox = None;
        let driver = Arc::clone(self.scripts.get_or_insert_with(|| {
            tracing::info!(project = %project_root.display(), "Script driver enabled");
            let mut driver = crate::scripting::new_driver(project_root);
            driver.attach_events(events);
            driver.set_world_roles(self.world_roles.clone());
            driver.set_possession_gate(self.possession.clone());
            driver.set_view_targets(self.view_targets.clone());
            class_inbox = Some(driver.attach_session());
            Arc::new(Mutex::new(driver))
        }));
        if class_inbox.is_some() {
            self.class_inbox = class_inbox;
        }
        driver
    }

    /// Turn on the script phase for the game's content: the content root
    /// the process installed (`pulsar_content::current`, set by the
    /// standalone launcher and by Play-in-Editor), with the script limits
    /// and capability allowlist of its project settings. Idempotent. An error
    /// when two Rust classes would be one (`crate::class::check`). The
    /// generated `game::setup()` calls this; nothing about the
    /// project's location is compiled into the game.
    pub fn enable_project_scripting(
        &mut self,
    ) -> Result<Arc<Mutex<crate::scripting::ScriptDriver>>, String> {
        if let Some(driver) = &self.scripts {
            return Ok(Arc::clone(driver));
        }
        crate::class::check()?;
        let content = match pulsar_content::current() {
            Some(content) => content,
            None => {
                let content = pulsar_content::ContentRoot::discover().map_err(|e| e.to_string())?;
                content.install();
                content
            }
        };
        let prepared = self.play_content.scripts.take();
        if prepared.is_none() {
            export_code_classes(&content);
        }
        let events = self.events.clone();
        tracing::info!(content = %content.root().display(), "Script driver enabled");
        let mut driver = match prepared {
            Some(read) => crate::scripting::new_read_content_driver(&content, read),
            None => crate::scripting::new_content_driver(&content),
        };
        driver.attach_events(events);
        driver.set_world_roles(self.world_roles.clone());
        driver.set_possession_gate(self.possession.clone());
        driver.set_view_targets(self.view_targets.clone());
        self.class_inbox = Some(driver.attach_session());
        let driver = Arc::new(Mutex::new(driver));
        self.scripts = Some(Arc::clone(&driver));
        Ok(driver)
    }

    /// Run `end_play` on every running script instance (shutdown). Script
    /// subscriptions, queued handler calls and timers are dropped and the
    /// hub's queue is drained (see `EventHub::drain_queued`): a stopped
    /// session leaves nothing on its hub.
    pub fn end_scripts(&mut self) {
        profiling::profile_scope!("TickLoop::end_scripts");
        if let Some(driver) = &self.scripts {
            let mut driver = driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut store = self.scene_store.write_traced();
            driver.end_play_all(&mut store.world);
        }
        self.events.drain_queued();
    }

    /// End active native component lifecycles with the world alive: every
    /// live instance gets `end_play` (the world-form ones with `&mut World`,
    /// the component still in it), then the session's resources are dropped.
    /// Idempotent: a second call finds nothing live.
    ///
    /// Then the native script actors are dropped and their carrier entities
    /// despawned, while the code that made them is still loaded: a hot reload
    /// keeps the world and its [`ScriptTag`](crate::scripts::ScriptTag)ged
    /// owners, never a behavior from the old library.
    pub fn end_component_runtime(&mut self) {
        profiling::profile_scope!("TickLoop::end_component_runtime");
        let mut store = self.scene_store.write_traced();
        pulsar_world_registry::end_session(
            &mut store.world,
            &self.events,
            &mut self.component_runtime,
        );
        self.actor_bank.clear();
        let carriers: Vec<_> = store
            .world
            .query::<&crate::lifecycle::ActorCarrier>()
            .map(|(instance, _)| instance)
            .collect();
        for instance in carriers {
            store.world.despawn(instance);
        }
    }

    /// Give a registered native actor to the lifecycle: the bank owns it and
    /// the session scope holds a handle to it.
    pub(crate) fn bank_actor(
        &mut self,
        instance: pulsar_scenedb::Entity,
        actor: Box<dyn crate::lifecycle::NativeActor>,
    ) {
        self.actor_bank.insert(instance, actor);
        self.ensure_actor_bank();
    }

    /// Put the handles of the actor bank and of the actor types in the
    /// session scope when they are not there
    /// (a session end or a replaced world drops the scope's resources).
    fn ensure_actor_bank(&mut self) {
        if self.actor_bank.len() == 0 && self.actor_types.is_empty() {
            return;
        }
        if self
            .component_runtime
            .scope()
            .resource::<crate::lifecycle::ActorBank>()
            .is_none()
        {
            self.component_runtime
                .scope_mut()
                .insert_resource(self.actor_bank.clone());
        }
        if self
            .component_runtime
            .scope()
            .resource::<crate::placed_actors::ActorTypes>()
            .is_none()
        {
            self.component_runtime
                .scope_mut()
                .insert_resource(self.actor_types.clone());
        }
    }

    /// End the session, in the one order the guarantee needs: `end_play` for
    /// every live component instance **while the world is alive**
    /// ([`end_component_runtime`](Self::end_component_runtime)), then every
    /// script ([`end_scripts`](Self::end_scripts), which also runs the game
    /// session hooks and drains the hub), then the host gets control back.
    /// PIE's host restores the editor's snapshot only after this returned
    /// (`PieSession::shutdown`, then `pie_shutdown`). Idempotent.
    ///
    /// With a game instance, it ends last: the level ends first (as a level
    /// switch ends it), then the game instance hears `on_shutdown` and its
    /// scripts end while its components are still live; then the order above
    /// ends the rest.
    pub fn end_session(&mut self) {
        profiling::profile_scope!("TickLoop::end_session");
        self.close_kept_world();
        self.end_net();
        self.cancel_level_requests();
        self.levels.loading.end();
        self.control.set_load_progress(None);
        self.pace_sublevels(false);
        // What the player saved is on disk before the game is gone.
        self.finish_save_jobs(saves::SAVE_LIMIT);
        let game_instance = self.scripts.as_ref().and_then(|driver| {
            let running = driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .game_instance()
                .is_some();
            running.then(|| Arc::clone(driver))
        });
        if let Some(driver) = &game_instance {
            self.end_level();
            let mut driver = driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut store = self.scene_store.write_traced();
            let report = driver.shutdown_game_instance(&mut store.world);
            self.script_stats.absorb(&report);
            if self.collect_problems && report.has_problems() {
                self.script_problems.extend(driver.problems(&report));
            }
        }
        self.end_component_runtime();
        self.end_scripts();
        // Nothing a director held outlives the session.
        let presentation = pulsar_world_registry::pulsar_scene_model::presentation::get(
            &self.scene_store.read_traced().world,
        );
        if let Some(presentation) = presentation {
            presentation.reset();
        }
        self.control.set_input_locked(false);
        self.control.set_spectating(false, None);
        self.control.set_time_scale(1.0);
        if let Some(driver) = &game_instance {
            let mut store = self.scene_store.write_traced();
            driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .despawn_game_instance(&mut store.world);
        }
    }

    /// What kind of session this loop is: [`Standalone`](pulsar_world_registry::SessionKind::Standalone)
    /// from [`new`](Self::new), [`PlayInEditor`](pulsar_world_registry::SessionKind::PlayInEditor)
    /// from [`with_scene_store`](Self::with_scene_store).
    pub fn session_kind(&self) -> pulsar_world_registry::SessionKind {
        self.component_runtime.kind()
    }

    /// Set the kind the host says this session is (`embed.rs` passes the
    /// PIE ABI's; a headless run says `Headless`).
    pub fn set_session_kind(&mut self, kind: pulsar_world_registry::SessionKind) {
        self.component_runtime.set_kind(kind);
    }

    /// The session's own lifecycle state: resources, settings, construct
    /// statistics.
    pub fn session(&self) -> &pulsar_world_registry::Session {
        &self.component_runtime
    }

    pub fn session_mut(&mut self) -> &mut pulsar_world_registry::Session {
        &mut self.component_runtime
    }

    pub(crate) fn set_session_settings(&mut self, settings: serde_json::Value) {
        self.component_runtime.set_settings(settings);
    }

    /// Signal the loop to stop after the current tick.
    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    /// `true` while `run_blocking` is executing.
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }
}

impl Drop for TickLoop {
    fn drop(&mut self) {
        self.end_component_runtime();
    }
}

/// The longest a game's tick may take before the log says it stalled.
const TICK_STALL: std::time::Duration = std::time::Duration::from_secs(5);

/// The tick loop as a task that beats once a tick: the task queue's watchdog
/// writes to the game's log when a tick takes [`TICK_STALL`] or more, and again
/// when it moves on. The renderer's and the network's threads are watched the
/// same way.
pub(crate) fn watch_tick_loop() -> editor_task_queue::PersistentTask {
    editor_task_queue::global().persistent_task(
        editor_task_queue::TaskDescription::persistent("Game tick", "game"),
        Some(TICK_STALL),
    )
}

/// A `TickLoop` wrapped in `Arc<Mutex<…>>` for sharing between threads.
///
/// Use `spawn_thread` to run the loop on a dedicated OS thread.
///
/// The second field is the loop's [`TickLoop::running_flag`]: the tick
/// thread holds the mutex for the whole of `run_blocking`, so [`stop`](Self::stop)
/// must clear the flag without locking, or it would wait for the run it is
/// trying to end.
pub struct SharedTickLoop(pub Arc<Mutex<TickLoop>>, Arc<AtomicBool>);

impl SharedTickLoop {
    pub fn new(mode: TickMode, task_threads: usize) -> Self {
        let tick_loop = TickLoop::new(mode, task_threads);
        let running = Arc::clone(&tick_loop.running_flag);
        Self(Arc::new(Mutex::new(tick_loop)), running)
    }

    /// Spawn a dedicated OS thread that runs the tick loop until stopped.
    pub fn spawn_thread(&self, name: impl Into<String>) -> std::thread::JoinHandle<()> {
        let shared = self.0.clone();
        let name = name.into();
        editor_task_queue::spawn_thread(
            editor_task_queue::ThreadSpec::new(name, editor_task_queue::ThreadRole::Service)
                .owner("pulsar_game"),
            move || {
                let mut guard = shared.lock().expect("no panic while the tick lock is held");
                guard.run_blocking();
            },
        )
        .expect("failed to spawn tick thread")
    }

    /// Signal the loop to stop after the current tick. Never locks the
    /// loop: `spawn_thread`'s thread holds that lock until the loop ends.
    pub fn stop(&self) {
        self.1.store(false, Ordering::SeqCst);
    }
}

/// A project run from its sources writes its Rust classes' folders before the
/// driver scans for classes. Packaged content has them.
pub(crate) fn export_code_classes(content: &pulsar_content::ContentRoot) {
    if engine_fs::virtual_fs::is_file(&content.root().join(pulsar_plugins::PROJECT_FILE)) {
        if let Err(error) = crate::class::export(content.root()) {
            tracing::error!("could not write the Rust classes' folders: {error}");
        }
    }
}
