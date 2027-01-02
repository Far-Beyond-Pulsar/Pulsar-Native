//! **Play In Editor** embedding — host-driven, no window of our own.
//!
//! When the user presses *Play* in the level editor, a game runs on the
//! editor's world and its `wgpu::Device` / `Queue`, driven one frame at a
//! time and drawn by an *offscreen* Helio renderer (`game_view`). It runs
//! one of two ways:
//!
//! - **In the editor's process** ([`InEditorGame`]), for a project whose
//!   gameplay is scripts only: no build of native code, and the engine the
//!   editor runs is the engine the game runs (one copy of its caches,
//!   registries and renderer code).
//! - **As a library** for a project with native gameplay code: the editor
//!   compiles the project as a `cdylib` and loads it. The generated `lib.rs`
//!   is only a thin `extern "C"` shim around the `pie_*` functions here.
//!
//! ## Who draws
//!
//! An in-editor game draws on the engine's render thread into the editor's
//! viewport surface. A game library draws inline, in its tick, into a texture
//! the editor copies. Either way the game ticks on a thread of its own, so
//! neither its simulation nor its drawing holds up the editor's UI.
//!
//! ## Threading contract
//!
//! Every `pie_*` entry point **must** be called from the *same* thread — the
//! thread the editor gives the game. The live game is stored in a `thread_local!`, so
//! calling from another thread simply finds no game. This mirrors how a winit
//! app owns all GPU state on the main thread and sidesteps `Send`/`Sync` bounds
//! on Helio's renderer.

use engine_backend::scene::lock::SceneLockExt as _;
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;

use engine_backend::services::render_runtimes::{FrameTarget, RuntimeState, UpdateMode};
use engine_backend::subsystems::render::{
    DeviceOwner, PipelineBuildMode, SceneRenderer, SceneRendererOptions,
};
use parking_lot::RwLock;
use pulsar_pie_abi::{
    EngineContext as PieContext, InputEvent, LogFn, INIT_ERR, INIT_OK, LOG_ERROR, LOG_INFO,
    PIE_ABI_VERSION,
};

use crate::camera_selection::{select_world_camera, view_target_drives_camera};
use crate::freecam::FreeCam;
use crate::game_view::{FlightOrder, FrameOrders, GameView};
use crate::tick::TickLoop;
use pulsar_core::TickMode;
use pulsar_world_registry::SessionKind;

/// Events the PIE session's debug tap keeps.
const PIE_EVENT_TAP_CAPACITY: usize = 256;

thread_local! {
    /// The single live embedded game for this thread. `None` before init /
    /// after shutdown.
    static GAME: RefCell<Option<EmbeddedGame>> = const { RefCell::new(None) };
}

/// The simulation half of a Play-in-Editor game: the tick loop on
/// the editor's shared world, its script driver (which follows the world's
/// `ClassInstance`s exactly like the standalone game: placed instances,
/// objects placed during Play and runtime spawns), class reloads from the
/// editor, pause / step, and the script problems reported back. It owns no
/// GPU state; [`EmbeddedGame`] adds the offscreen renderer. Tests drive it
/// directly.
pub struct PieSession {
    pub tick_loop: TickLoop,
    /// Queues edited classes for reload by the script driver.
    /// Events come from the host via [`pie_asset_updated`], published on
    /// this dylib's own asset bus.
    _class_reloads: Option<pulsar_events::AssetSubscription>,
    /// Problems not yet taken by the host.
    problems: Vec<pulsar_events::ScriptProblem>,
    /// When the fixed steps are due, however often the host calls.
    pacer: crate::host_pacing::StepPacer,
}

impl PieSession {
    /// A session over `tick_loop`, whose project `setup()` already ran, whose
    /// world holds the level the editor has open (`level` names it; its
    /// roles are set already). The project's game instance starts before
    /// anything of that level ticks; a level it asks for in `on_init`
    /// replaces the open one, as it would the startup level.
    ///
    /// The session plays the level that is in the world, unless it streams or
    /// has layers: then it leaves the world and is loaded as a packaged game loads it.
    pub fn new(mut tick_loop: TickLoop, level: Option<String>) -> Self {
        // Scripts follow the shared world: the driver `setup()`
        // enabled finds the level the host already hydrated at its first
        // reconcile, and objects placed during Play the same way. Class
        // edits reach it as reload requests applied at its next frame.
        let class_reloads = tick_loop.scripts.as_ref().map(|driver| {
            driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .subscribe_class_reloads()
        });
        // Play-in-Editor is a debugging session: record recently flushed
        // events for the editor's events panel (`pie_events_snapshot`) and
        // keep script problems for the problems panel.
        tick_loop.events.set_tap(true, PIE_EVENT_TAP_CAPACITY);
        tick_loop.collect_script_problems(true);
        let content = pulsar_content::current();
        if let Some(content) = &content {
            let shown = tick_loop.play_content.shows_loading_screen(content);
            tick_loop.set_loading_screen(shown);
        }
        let level = level.unwrap_or_default();
        let streams = !level.is_empty() && tick_loop.take_out_streaming_level();
        if !streams {
            tick_loop.adopt_open_level(&level);
        }
        if let Some(content) = content {
            // Read ahead by the host: this runs on the editor's UI thread.
            if let Some(class) = tick_loop.play_content.take_game_instance(&content) {
                tick_loop.start_game_instance(&class);
            }
        }
        if streams && !tick_loop.level_load_pending() {
            tick_loop.request_level(level);
        }
        Self {
            tick_loop,
            _class_reloads: class_reloads,
            problems: Vec::new(),
            pacer: Default::default(),
        }
    }

    /// Run the simulation frames due at `now`: none, one or several, so game
    /// time follows the wall clock at any call rate. While paused it is one
    /// [`tick`](Self::tick), which runs a pending step. Returns the game time
    /// that passed.
    pub fn tick_due(&mut self, now: crate::clock::Instant) -> std::time::Duration {
        let paused = self.tick_loop.is_paused();
        let Some(step) = self.tick_loop.fixed_step().filter(|_| !paused) else {
            self.pacer.restart();
            return self.tick().delta;
        };
        let started = crate::clock::Instant::now();
        // Game time, and the clock time it took: they differ while dilated.
        let mut passed = std::time::Duration::ZERO;
        let mut simulated = std::time::Duration::ZERO;
        while self.pacer.step_due(step, now) {
            passed += self.tick().delta;
            simulated += step;
            // The host pauses on a script error and stops on a quit before
            // the game's next frame.
            let host_acts = self.tick_loop.control().quit_requested()
                || self
                    .problems
                    .iter()
                    .any(|p| p.severity == pulsar_events::ProblemSeverity::Error);
            if host_acts {
                break;
            }
            // Steps slower than the time they simulate never catch up: run
            // what fits and let the game be slow, not the host.
            if started.elapsed() > simulated {
                self.pacer.restart();
                break;
            }
        }
        passed
    }

    /// Run one simulation frame (nothing while paused, unless a step is
    /// pending). Returns the game clock: a paused tick reports a zero delta.
    pub fn tick(&mut self) -> pulsar_core::GameTime {
        let time = self.tick_loop.tick_once();
        let problems = self.tick_loop.take_script_problems();
        if !problems.is_empty() {
            self.problems.extend(problems);
            let excess = self.problems.len().saturating_sub(MAX_PENDING_PROBLEMS);
            self.problems.drain(..excess);
        }
        time
    }

    /// An asset changed in the editor: publish it on this library's asset
    /// bus. A class update reloads the class's module at the next frame,
    /// without rebuilding anything (instances keep their variables; see
    /// `ScriptDriver::reload_class_for_asset`).
    pub fn asset_updated(&self, event: pulsar_events::AssetUpdated) {
        pulsar_events::publish_asset_updated(event);
    }

    /// A [`pulsar_pie_abi::control`] command.
    pub fn control(&mut self, command: u32, arg: u64) -> u64 {
        use pulsar_pie_abi::control;
        match command {
            control::PAUSE => {
                self.tick_loop.set_paused(true);
                1
            }
            control::RESUME => {
                self.tick_loop.set_paused(false);
                1
            }
            control::STEP => {
                if !self.tick_loop.is_paused() {
                    return 0;
                }
                self.tick_loop.step(u32::try_from(arg).unwrap_or(u32::MAX));
                1
            }
            control::IS_PAUSED => u64::from(self.tick_loop.is_paused()),
            control::FRAME => self.tick_loop.ticks(),
            control::QUIT_REQUESTED => u64::from(self.tick_loop.control().quit_requested()),
            _ => 0,
        }
    }

    /// Problems not yet taken.
    pub fn problems(&self) -> &[pulsar_events::ScriptProblem] {
        &self.problems
    }

    /// Take the problems raised since the last call.
    pub fn take_problems(&mut self) -> Vec<pulsar_events::ScriptProblem> {
        std::mem::take(&mut self.problems)
    }

    /// The session's event hub as a Gamma FFI table for editor plugins.
    /// The caller owns the reference it holds.
    pub fn export_event_bus(&self) -> pulsar_events::gamma::ffi::RawBus {
        self.tick_loop.events.export_raw()
    }

    /// End the session, explicitly and in order, while the world is still
    /// the game's: `end_play` for every live native component instance
    /// (with the world alive), then for every script; script subscriptions,
    /// queued handler calls, timers and queued events are dropped, and the
    /// session's resources with them (see `TickLoop::end_session`). Only
    /// after this returns may the host restore the editor's snapshot
    /// (`pie_shutdown` is what the host calls, then drops the game).
    pub fn shutdown(&mut self) {
        self.tick_loop.end_session();
        self._class_reloads = None;
    }
}

/// Problems a session keeps for the host at most.
const MAX_PENDING_PROBLEMS: usize = 256;

/// A game running embedded inside the editor: ECS tick loop + an offscreen Helio
/// renderer sharing the editor's GPU device.
pub struct EmbeddedGame {
    session: PieSession,
    /// The renderer and its picture.
    view: Arc<std::sync::Mutex<GameView>>,
    /// What the next frame is to show.
    orders: Arc<parking_lot::Mutex<FrameOrders>>,
    /// Who draws it.
    frames: Frames,
    width: u32,
    height: u32,
    /// The tick loop's shared world: the same store
    /// gameplay mutates, rendered through the per-frame rebuild bridge.
    /// ABI v2 requires the host's shared-world token; this store is adopted
    /// from the host and remains SceneDB-resident
    /// for gameplay and rendering.
    scene_store: engine_backend::scene::SharedScene,
    /// Fallback free-look camera (used until an ECS camera drives the view,
    /// and while the player is ejected from their character).
    freecam: Arc<parking_lot::Mutex<FreeCam>>,
    /// Mouse buttons held in the panel: a drag looks around.
    held_buttons: u32,
    /// Where the pointer last was (normalized), for motion deltas.
    last_pointer: Option<(f32, f32)>,
    /// Buttons whose press the screen claimed (an on-screen button's).
    claimed_buttons: engine_backend::scene::game_hooks::ClaimedButtons,

    // ── Host log callback ───────────────────────────────────────────────────
    userdata: *mut std::ffi::c_void,
    log: LogFn,
}

/// Who draws a game's frames. Either way it is an engine runtime, listed in
/// the editor's Renderers view, and a paused one draws nothing while the game
/// keeps simulating.
enum Frames {
    /// The game's own tick.
    Inline(engine_backend::services::render_runtimes::DrivenRuntime),
    /// The engine's render thread.
    Scheduled {
        runtime: engine_backend::services::render_runtimes::RuntimeHandle,
        drawing: bool,
    },
}

/// The view's lock. A panic while drawing is caught by whoever drew; the view
/// stays usable for the game's shutdown.
fn lock_view(view: &std::sync::Mutex<GameView>) -> std::sync::MutexGuard<'_, GameView> {
    view.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl EmbeddedGame {
    /// Route a log line back to the editor's log viewer.
    fn log(&self, level: u32, msg: &str) {
        (self.log)(self.userdata, level, msg.as_ptr(), msg.len());
    }
}

/// The component lifecycle's [`SessionKind`] for the PIE ABI's
/// [`pulsar_pie_abi::session_kind`] value. An embedded game is a play
/// session; the editor's own kind (and any value this guest does not know)
/// is refused.
pub(crate) fn session_kind_from_abi(value: u32) -> Option<SessionKind> {
    use pulsar_pie_abi::session_kind;
    match value {
        session_kind::PLAY_IN_EDITOR => Some(SessionKind::PlayInEditor),
        session_kind::STANDALONE => Some(SessionKind::Standalone),
        session_kind::HEADLESS => Some(SessionKind::Headless),
        _ => None,
    }
}

/// Keeps the host's shared-world transfer balanced when [`EmbeddedGame::new`]
/// fails after it adopted the count (ABI v2).
///
/// The host hands over one strong count and reclaims it itself when `init`
/// returns `INIT_ERR`. Once the guest has turned that count into an `Arc`
/// inside its `TickLoop`, any failure drops the `TickLoop` and releases the
/// count, so the host's reclaim would release it a second time: a double free
/// of the editor's `SceneDb` the moment the editor dropped a handle of its
/// own. While armed, the guard restores the count the dropped state released.
struct HostCountGuard {
    world: *const RwLock<pulsar_scenedb::SceneDb>,
    armed: bool,
}

impl Drop for HostCountGuard {
    fn drop(&mut self) {
        if self.armed {
            // SAFETY: `world` came from `Arc::into_raw` on the host's handle,
            // and the host keeps strong counts of its own (the world bridge
            // and the editor's handle) for the whole `init` call, so the
            // allocation is alive. This re-adds the one count the guest's
            // partially built state released, for the host to reclaim.
            unsafe { Arc::increment_strong_count(self.world) };
        }
    }
}

/// What an embedded game is built on, however the host runs it.
struct GameParts {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    color_format: wgpu::TextureFormat,
    width: u32,
    height: u32,
    project_root: PathBuf,
    /// The level the editor has open, as saved for this Play.
    scene_path: Option<PathBuf>,
    /// Its project-relative path; a never-saved level has none.
    level_name: Option<String>,
    /// The editor camera when Play was pressed.
    view: Option<([f64; 3], f32, f32)>,
    pipeline_build: PipelineBuildMode,
    userdata: *mut std::ffi::c_void,
    log: LogFn,
    /// The editor viewport's surface, for a game the render thread draws.
    output: Option<Arc<dyn FrameTarget>>,
}

impl EmbeddedGame {
    /// The game over `tick_loop`, whose project setup already ran: its
    /// level's roles and pipeline, its offscreen renderer on the host's
    /// device, and its session.
    fn assemble(mut tick_loop: TickLoop, parts: GameParts) -> Self {
        let GameParts {
            device,
            queue,
            color_format,
            width,
            height,
            project_root,
            scene_path,
            level_name,
            view,
            pipeline_build,
            userdata,
            log,
            output,
        } = parts;
        crate::capabilities::drawing_with(&device);
        // Resolve which Blueprints the level assigned to the engine roles
        // (game mode, controller, character, game state). Nothing is spawned
        // here: the script driver spawns them as session entities at its first
        // frame and despawns them at shutdown (`roles.rs`).
        let level_read = tick_loop.play_content.level.take();
        if let Some(scene) = &scene_path {
            match &level_read {
                Some(read) => tick_loop.apply_world_roles(read.roles.clone()),
                None => tick_loop.load_world_roles(scene, &project_root),
            }
            // Load Level of the open level plays what the editor has now (the
            // snapshot, unsaved edits included), not the saved file.
            if let Some(name) = &level_name {
                tick_loop.set_level_source(name.clone(), scene.clone());
            }
        }

        // ── Offscreen Helio renderer (external device) ───────────────────────

        // ── Renderer seam onto the shared world ──────────────────
        // The world already holds the level (the host hydrated it before
        // Play). The renderer is the editor viewport's construction on the
        // host's device; its GPU mirror is the viewport's when that already
        // attached one.
        let scene_store = Arc::clone(&tick_loop.scene_store);
        // The level's pipeline, as a game chooses it (only game renderers
        // read this slot; the editor viewport has the level's own setting).
        match level_read {
            Some(read) => crate::level_pipeline::set_level_pipeline(read.pipeline),
            None => {
                crate::level_pipeline::select_level_pipeline(&project_root, scene_path.as_deref())
            }
        }
        let mut options = SceneRendererOptions::game(DeviceOwner::Host, false);
        options.pipeline_build = pipeline_build;
        let renderer = SceneRenderer::new(
            device.clone(),
            queue.clone(),
            &scene_store,
            width,
            height,
            color_format,
            options,
        );

        // Camera selection prefers Camera-typed entities from the shared
        // world; the free camera starts where the editor view was (ABI v4).
        let freecam = match view {
            Some((position, yaw, pitch)) => {
                FreeCam::default().place(glam::DVec3::from_array(position), yaw, pitch)
            }
            None => FreeCam::default(),
        };
        let freecam = Arc::new(parking_lot::Mutex::new(freecam));
        // The world comes pre-hydrated; this names the level it holds
        // (`LevelLoaded`, `on_level_loaded`), and what to load if it streams.
        let level = level_name.or_else(|| scene_path.map(|p| p.display().to_string()));
        let session = PieSession::new(tick_loop, level);

        let orders = Arc::new(parking_lot::Mutex::new(FrameOrders::default()));
        let view = Arc::new(std::sync::Mutex::new(GameView::new(
            renderer,
            scene_store.clone(),
            Arc::clone(&orders),
            Arc::clone(&freecam),
            session.tick_loop.control(),
            (*device).clone(),
            (*queue).clone(),
            color_format,
            width,
            height,
        )));
        let scheduled = output.is_some();
        let description = engine_backend::services::render_runtimes::RuntimeDescription {
            label: "Play in Editor".into(),
            origin: pulsar_plugins::engine_origin!(),
            scene_label: "game".into(),
            priority: 20,
            mode: if scheduled {
                UpdateMode::OnDemand(0)
            } else {
                UpdateMode::Always
            },
        };
        let frames = match output {
            Some(output) => {
                let runtime = engine_backend::services::render_runtimes::global()
                    .create(description, view.clone());
                runtime.set_output(output);
                Frames::Scheduled {
                    runtime,
                    drawing: true,
                }
            }
            None => {
                let runtime =
                    engine_backend::services::render_runtimes::DrivenRuntime::register(description);
                runtime.set_size(width, height);
                Frames::Inline(runtime)
            }
        };

        Self {
            session,
            view,
            orders,
            frames,
            width,
            height,
            scene_store,
            freecam,
            held_buttons: 0,
            last_pointer: None,
            claimed_buttons: Default::default(),
            userdata,
            log,
        }
    }

    /// Build the embedded game from the host context and a project-supplied
    /// `setup` closure (the generated `setup`, which registers the
    /// project's actor classes / blueprint dispatcher on the tick loop).
    /// This is the library form: it also sets up this library's own copies of
    /// the engine's process globals.
    ///
    /// # Safety
    /// `ctx` must be a valid [`PieContext`] whose `device`/`queue` point at live
    /// `wgpu::Device`/`Queue` of the **same** wgpu version this crate compiled
    /// against (guaranteed by the host's ABI-version gate).
    unsafe fn new<F>(ctx: &PieContext, setup: F) -> Result<Self, String>
    where
        F: FnOnce(&mut TickLoop) -> Result<(), String>,
    {
        if ctx.abi_version != PIE_ABI_VERSION {
            return Err(format!(
                "PiE ABI mismatch: host={}, game={}",
                ctx.abi_version, PIE_ABI_VERSION
            ));
        }

        // Borrow the editor's device/queue and take our own reference-counted
        // handles. `wgpu::Device`/`Queue` are cheap Arc-backed handles, so
        // cloning yields another handle to the *same* GPU device — the same
        // trick the editor's `helio_renderer` uses on GPUI's device.
        // SAFETY: `new`'s contract: `device` points at a live `wgpu::Device` of this wgpu version.
        let device_ref = unsafe { &*(ctx.device as *const wgpu::Device) };
        // SAFETY: as for `device`.
        let queue_ref = unsafe { &*(ctx.queue as *const wgpu::Queue) };
        let device = Arc::new(device_ref.clone());
        let queue = Arc::new(queue_ref.clone());

        let color_format = wgpu_format_from_u32(ctx.color_format)
            .ok_or_else(|| format!("Unsupported color format id {}", ctx.color_format))?;
        let width = ctx.width.max(1);
        let height = ctx.height.max(1);

        // SAFETY: the host fills each pointer/length pair of the context from a string that lives
        // until `init` returns (`new`'s contract); the same for the two below.
        let project_root = unsafe { read_str(ctx.project_root_ptr, ctx.project_root_len) }
            .map(PathBuf::from)
            .ok_or_else(|| "PiE: invalid project_root".to_string())?;
        let scene_path =
            // SAFETY: as for `project_root`.
            unsafe { read_str(ctx.scene_path_ptr, ctx.scene_path_len) }.map(PathBuf::from);
        // The open level's own project-relative path (ABI v6); a never-saved
        // level has none.
        // SAFETY: as for `project_root`.
        let level_name = unsafe { read_str(ctx.level_name_ptr, ctx.level_name_len) }
            .map(|name| name.replace('\\', "/"));

        // ── Engine state / settings (mirror `TickLoop::run_with_windows`) ────
        // Must happen before scene loading: component sync reads the global
        // EngineContext. This is the dylib's *own* engine_state global, isolated
        // from the editor's copy.
        pulsar_settings::register_all_settings(engine_state::settings::global_config());
        // The dylib's settings are its own: without this a game played in the
        // editor runs on the defaults, not on what the project saved.
        crate::standalone::load_project_settings(&project_root);
        let engine_ctx = engine_state::EngineContext::new();
        engine_ctx.set_global();

        // ── ECS tick loop + project setup ────────────────────────────────────
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);

        // ABI v2: when the host hands us its shared-world token, we
        // ADOPT the host's authoritative world as our own via the documented
        // single-count Arc transfer (host did `Arc::into_raw` on a clone; our
        // `from_raw` here reclaims exactly that count, and it drops with the
        // embedded game at shutdown). Everything downstream -- setup()'s
        // actor registration, per-tick schedule/actor phases -- then
        // operates on the editor's live world, so editor edits are visible
        // to gameplay the same frame gameplay runs, and vice versa.
        if ctx.shared_world.is_null() {
            return Err(
                "PiE: v2 context carries no shared_world token (host too old?)".to_string(),
            );
        }
        let host_world = ctx.shared_world as *const RwLock<pulsar_scenedb::SceneDb>;
        // The transferred count becomes the game's only when `new` succeeds.
        // When `init` reports failure the host reclaims it with its own
        // `Arc::from_raw` (see `pie_host`), so every exit below -- an `Err`
        // from `setup`, a renderer panic caught by the shim -- must leave the
        // count in place even though the partially built `TickLoop` drops the
        // handle we adopted. The guard puts the count back on those paths and
        // is disarmed once the game owns the handle for good.
        let mut host_count = HostCountGuard {
            world: host_world,
            armed: true,
        };
        // SAFETY: `shared_world` is non-null (checked above) and, per the
        // ABI v2 contract, a token the host made with `Arc::into_raw` on a
        // clone of an `Arc<RwLock<SceneDb>>` of this same type, handing over
        // one strong count that this `from_raw` reclaims exactly once.
        let host_store = unsafe { Arc::from_raw(host_world) };
        let mut tick_loop = TickLoop::with_scene_store(host_store, TickMode::default(), threads);
        // The host says what kind of session this is (ABI v5); never guessed.
        match session_kind_from_abi(ctx.session_kind) {
            Some(kind) => tick_loop.set_session_kind(kind),
            None => {
                return Err(format!(
                    "PiE: the host passed session kind {}, which an embedded game cannot be",
                    ctx.session_kind
                ));
            }
        }
        // Native hot reload: when the host stopped a still-running
        // game to swap in this fresh build, the shared world carries the
        // previous session's entities. Arm rebinding BEFORE project setup so
        // `TickLoop::register_native_actor` re-binds script actors to their existing
        // entities instead of spawning duplicates — the native equivalent of
        // D3's `reload_blueprint` for VM instances.
        if ctx.session_flags & pulsar_pie_abi::session_flags::RELOAD != 0 {
            tick_loop.begin_script_reload();
            let msg = "PiE hot reload: actor registrations will re-bind to existing entities";
            (ctx.log)(ctx.userdata, LOG_INFO, msg.as_ptr(), msg.len());
        } else {
            tick_loop.begin_new_game();
        }
        // The project's content is the editor's project, as loose files:
        // `setup()`'s `enable_project_scripting` reads its classes and
        // settings from here (the dylib has its own copy of this global).
        pulsar_content::ContentRoot::project(project_root.clone()).install();
        // Plugins loaded as separate libraries have their own copy of that
        // global; the environment is the one place they can all read it
        // (the input runtime finds its mappings this way).
        std::env::set_var(pulsar_content::PROJECT_ROOT_ENV, &project_root);

        // NOTE: `setup()` deliberately runs AFTER adoption so project actors
        // register against the host's world. The scene file is NOT loaded
        // here: under v2 the shared world already holds the hydrated level
        // (`PieSession::new` loads it when the level streams).
        setup(&mut tick_loop).map_err(|e| format!("Project setup failed: {e}"))?;
        engine_state::set_project_path(project_root.display().to_string());

        let game = Self::assemble(
            tick_loop,
            GameParts {
                device,
                queue,
                color_format,
                width,
                height,
                project_root,
                scene_path,
                level_name,
                view: (ctx.view.present != 0).then_some((
                    ctx.view.position,
                    ctx.view.yaw,
                    ctx.view.pitch,
                )),
                pipeline_build: PipelineBuildMode::Blocking,
                userdata: ctx.userdata,
                log: ctx.log,
                output: None,
            },
        );
        // Nothing below can fail: the adopted count is the game's now and
        // drops with it at shutdown.
        host_count.armed = false;
        Ok(game)
    }

    /// The free camera stands down while a possessed pawn owns the player's
    /// input and its camera is the view (see `possession::PossessionGate`),
    /// and in a menu (`InputMode::Ui`); a pawn with no camera leaves the view
    /// to the free camera, and an ejected player flies it.
    fn sync_freecam(&mut self) {
        let control = self.session.tick_loop.control();
        if let Some(start) = control.take_spectator_start() {
            self.freecam.lock().start_spectating(start);
        }
        let suspended = control.input_mode() == crate::game_control::InputMode::Ui
            || (!control.is_ejected() && (control.input_locked() || self.pawn_shows_the_game()));
        self.freecam.lock().set_suspended(suspended);
    }

    /// Whether the player's character has a camera and that is the view.
    fn pawn_shows_the_game(&self) -> bool {
        let tick_loop = &self.session.tick_loop;
        tick_loop.possession_gate().is_possessed()
            && view_target_drives_camera(
                &self.scene_store.read_traced(),
                tick_loop.view_targets().local(),
            )
    }

    /// From the player's character to the free camera where its view is, or
    /// back, the character put down where the free camera is. `false` with no
    /// character to leave.
    fn toggle_eject(&mut self) -> bool {
        let control = self.session.tick_loop.control();
        // The game decides how long its spectator flies.
        if control.is_spectating() {
            return false;
        }
        // A camera flight has the free camera until it ends.
        if self.orders.lock().flying {
            return true;
        }
        if control.is_ejected() {
            control.land(self.freecam.lock().position());
            return true;
        }
        if !self.pawn_shows_the_game() {
            return false;
        }
        let seen = self.session.tick_loop.view_targets().local_view();
        let view = select_world_camera(&self.scene_store.read_traced(), seen);
        let Some(view) = view else {
            return false;
        };
        *self.freecam.lock() = FreeCam::from_view(&view);
        control.set_ejected(true);
        self.log(
            LOG_INFO,
            "Flying: WASD, Space and Shift move, a drag looks, F8 puts your character down here",
        );
        true
    }

    /// Follow the level the game switched to: its render pipeline, and where
    /// its free camera starts.
    fn follow_levels(&mut self) {
        use crate::game_control::LevelEvent;
        for event in self.session.tick_loop.control().take_level_events() {
            match event {
                LevelEvent::Begun { .. } | LevelEvent::Failed { .. } => {
                    self.orders.lock().follow_pipeline = true;
                }
                LevelEvent::Loaded {
                    level,
                    editor_camera,
                } => {
                    self.session.tick_loop.control().set_ejected(false);
                    if let Some(camera) = FreeCam::for_level(&level, editor_camera) {
                        *self.freecam.lock() = camera;
                    }
                }
            }
        }
    }

    /// A [`pulsar_pie_abi::control`] command.
    fn control(&mut self, command: u32, arg: u64) -> u64 {
        if command != pulsar_pie_abi::control::SET_DRAWING {
            return self.session.control(command, arg);
        }
        let draw = arg != 0;
        match &mut self.frames {
            Frames::Inline(runtime) => match (draw, runtime.is_paused()) {
                (true, true) => runtime.resume(),
                (false, false) => runtime.pause(),
                _ => {}
            },
            Frames::Scheduled { runtime, drawing } => {
                if draw != *drawing {
                    *drawing = draw;
                    if draw {
                        runtime.resume();
                    } else {
                        runtime.pause();
                    }
                }
            }
        }
        1
    }

    /// Advance simulation to now and have a frame drawn (none while the
    /// runtime is paused).
    fn tick(&mut self) {
        // 1. Game logic — the ECS/blueprint ticks that are due.
        //
        // Locking note (ABI v2): under PIE this whole call IS the
        // guest's tick slice -- it runs on the game's thread inside
        // SYM_TICK, and `TickLoop::tick_once` acquires the shared world's
        // write lock once per phase, dropping it between phases. The
        // reference guest locks through the same parking_lot instance via
        // the transferred Arc (identical by single-workspace builds); the
        // host's lock callbacks remain the policy/witness surface for
        // guests that don't share that universe.
        let seen = self.freecam.lock().to_render_camera().pose();
        self.session.tick_loop.free_view().set(seen);
        let passed = self.session.tick_due(crate::clock::Instant::now());
        self.follow_levels();
        // Meshes that finished loading are bound before the frame's flush, so
        // they upload with it (SceneDB#84).
        engine_backend::scene::pump_assets(&self.scene_store);
        // The scene's subsystems step with the game, not with the frames: a
        // frame may be late, skipped or paused. A runtime-spawned entity or a
        // moved object reaches the GPU in the next frame's upload.
        engine_backend::scene::step_subsystems(&mut self.scene_store.write_in_turn());

        // 2. What the frame is to show.
        self.sync_freecam();
        {
            let view = self.session.tick_loop.view_targets().local_view();
            let ejected = self.session.tick_loop.control().is_ejected();
            let drawing = match &self.frames {
                Frames::Inline(runtime) => !runtime.is_paused(),
                Frames::Scheduled { drawing, .. } => *drawing,
            };
            let mut orders = self.orders.lock();
            // Time nobody drew is not made up in one jump when drawing
            // resumes.
            if drawing {
                orders.passed += passed.as_secs_f32();
            } else {
                orders.passed = passed.as_secs_f32();
            }
            orders.view = view;
            orders.ejected = ejected;
        }

        // 3. Draw it, here or on the render thread.
        match &self.frames {
            Frames::Inline(runtime) => {
                // Nobody sees a paused runtime's frame: preparing one would
                // only queue uploads.
                let Some(_frame) = runtime.begin_frame() else {
                    return;
                };
                let _span = runtime.task().span().entered();
                lock_view(&self.view).draw();
            }
            Frames::Scheduled {
                runtime,
                drawing: true,
            } => {
                self.orders.lock().due = true;
                runtime.want_frame();
            }
            Frames::Scheduled { drawing: false, .. } => {}
        }
    }

    fn resize(&mut self, width: u32, height: u32) {
        let width = width.max(1);
        let height = height.max(1);
        if (width, height) == (self.width, self.height) {
            return;
        }
        self.width = width;
        self.height = height;
        // The render thread sizes its picture to the surface it draws on.
        if let Frames::Inline(runtime) = &self.frames {
            lock_view(&self.view).resize(width, height);
            runtime.set_size(width, height);
        }
    }

    fn input(&mut self, ev: &InputEvent) {
        use pulsar_pie_abi::input_kind;
        match ev.kind {
            input_kind::MOUSE_MOVE => {
                // The editor sends the pointer in normalized viewport
                // coordinates; the game sees pixels of its render size.
                let (w, h) = (f64::from(self.width), f64::from(self.height));
                let (x, y) = (f64::from(ev.x) * w, f64::from(ev.y) * h);
                let (dx, dy) = self.last_pointer.map_or((0.0, 0.0), |(lx, ly)| {
                    ((f64::from(ev.x - lx)) * w, f64::from(ev.y - ly) * h)
                });
                // The first report has no motion but says where the pointer
                // is.
                let first = self.last_pointer.is_none();
                self.last_pointer = Some((ev.x, ev.y));
                if self.held_buttons != 0 {
                    self.freecam.lock().on_mouse_delta(dx, dy);
                }
                if first || dx != 0.0 || dy != 0.0 {
                    self.session
                        .tick_loop
                        .publish_input(pulsar_events::builtin::MouseMoved { x, y, dx, dy });
                }
            }
            input_kind::MOUSE_WHEEL => {
                self.sync_freecam();
                self.freecam.lock().on_mouse_delta(0.0, ev.delta as f64);
                self.session
                    .tick_loop
                    .publish_input(pulsar_events::builtin::MouseWheel {
                        x: 0.0,
                        y: f64::from(ev.delta),
                    });
            }
            // Keys and buttons become input events on the session's hub,
            // delivered at the next tick's after-input flush.
            input_kind::KEY => {
                // A key the engine has no name for.
                if ev.button_or_key == u32::MAX {
                    return;
                }
                let key = i64::from(ev.button_or_key);
                if key == crate::freecam::EJECT_KEY as i64 && ev.pressed != 0 && self.toggle_eject()
                {
                    return;
                }
                self.freecam.lock().on_key(key, ev.pressed != 0);
                if ev.pressed != 0 {
                    self.session
                        .tick_loop
                        .publish_input(pulsar_events::builtin::KeyDown { key });
                } else {
                    self.session
                        .tick_loop
                        .publish_input(pulsar_events::builtin::KeyUp { key });
                }
            }
            input_kind::TEXT => {
                let typed = char::from_u32(ev.button_or_key).and_then(|c| {
                    pulsar_events::builtin::TextTyped::of(c.encode_utf8(&mut [0; 4]))
                });
                if let Some(typed) = typed {
                    self.session.tick_loop.publish_input(typed);
                }
            }
            input_kind::MOUSE_BUTTON => {
                let button = i64::from(ev.button_or_key);
                let bit = 1u32.checked_shl(ev.button_or_key).unwrap_or(0);
                if ev.pressed != 0 {
                    self.held_buttons |= bit;
                } else {
                    self.held_buttons &= !bit;
                }
                // Where the pointer last was, in pixels of the render size
                // (button reports carry no position of their own).
                let at = self.last_pointer.map(|(x, y)| {
                    (
                        f64::from(x) * f64::from(self.width),
                        f64::from(y) * f64::from(self.height),
                    )
                });
                if ev.pressed != 0 {
                    let claimed = at.is_some_and(|(x, y)| {
                        engine_backend::scene::game_hooks::pointer_claimed(
                            &self.scene_store.read_traced().world,
                            x,
                            y,
                        )
                    });
                    self.claimed_buttons.pressed(button, claimed);
                    match at.filter(|_| claimed) {
                        Some((x, y)) => self.session.tick_loop.publish_input(
                            pulsar_events::builtin::PointerClaimedDown { button, x, y },
                        ),
                        None => self
                            .session
                            .tick_loop
                            .publish_input(pulsar_events::builtin::MouseButtonDown { button }),
                    }
                } else if self.claimed_buttons.released(button) {
                    let (x, y) = at.unwrap_or_default();
                    self.session
                        .tick_loop
                        .publish_input(pulsar_events::builtin::PointerClaimedUp { button, x, y });
                } else {
                    self.session
                        .tick_loop
                        .publish_input(pulsar_events::builtin::MouseButtonUp { button });
                }
            }
            _ => {}
        }
    }

    fn out_texture_ptr(&self) -> *const std::ffi::c_void {
        // The view lives in its `Arc` as long as the game, and a resize
        // replaces the texture in place.
        lock_view(&self.view).out_texture() as *const wgpu::Texture as *const std::ffi::c_void
    }
}

// ── A game in the host's own process ────────────────────────────────────────

/// What [`InEditorGame::start`] runs.
pub struct InEditorStart {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// The format of the surface the host samples the game's texture into.
    pub color_format: wgpu::TextureFormat,
    pub width: u32,
    pub height: u32,
    /// The editor's world, holding the open level; the host snapshotted it
    /// and restores it after the game is dropped.
    pub world: engine_backend::scene::SharedScene,
    pub project_root: PathBuf,
    /// The open level as saved for this Play.
    pub scene_path: PathBuf,
    /// Its project-relative path; a never-saved level has none.
    pub level_name: Option<String>,
    /// The editor camera: position, yaw, pitch.
    pub view: Option<([f64; 3], f32, f32)>,
    /// What the host read ahead off the UI thread
    /// ([`PlayContent::read`](crate::play_content::PlayContent::read)); the
    /// default reads it here.
    pub content: crate::play_content::PlayContent,
    /// The viewport surface the engine's render thread draws the game into.
    pub output: Arc<dyn FrameTarget>,
}

/// Play-in-Editor in the editor's own process, for a project whose gameplay
/// is scripts (their modules already compiled into the project's module
/// store). The same game as the library form, on the engine the editor runs:
/// its process globals are the editor's, so nothing is set up again but the
/// content the game reads, which is the editor's project and is put back when
/// the game is dropped.
///
/// Drive it from one thread. Dropping it ends the session.
pub struct InEditorGame {
    game: Option<EmbeddedGame>,
    content_before: Option<pulsar_content::ContentRoot>,
    /// Open while the game runs, for its debugger connection.
    #[cfg(not(target_arch = "wasm32"))]
    debug_line: Option<engine_backend::services::game_line::OpenLine>,
}

/// The host log callback of an in-editor game, which has none: its lines go
/// to the editor's log through tracing, so nothing needs forwarding.
extern "C" fn no_host_log(
    _userdata: *mut std::ffi::c_void,
    _level: u32,
    _message: *const u8,
    _len: usize,
) {
}

impl InEditorGame {
    pub fn start(start: InEditorStart) -> Result<Self, String> {
        let content_before = pulsar_content::current();
        // Current only: the editor's virtual filesystem already serves the
        // project and must not be replaced.
        pulsar_content::set_current(Some(pulsar_content::ContentRoot::project(
            start.project_root.clone(),
        )));
        // Dropped on an error: the content is put back.
        let mut this = Self {
            game: None,
            content_before,
            #[cfg(not(target_arch = "wasm32"))]
            debug_line: None,
        };
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
        let mut tick_loop = TickLoop::for_new_game(start.world, TickMode::default(), threads);
        tick_loop.set_session_kind(SessionKind::PlayInEditor);
        tick_loop.play_content = start.content;
        tick_loop.enable_project_scripting()?;
        // The script debugger reaches this game as it reaches one in a
        // process of its own.
        #[cfg(not(target_arch = "wasm32"))]
        {
            use engine_backend::services::game_line;
            match game_line::open_in_editor("Play in Editor").and_then(|line| {
                let connected = game_line::EditorLine::connect_to(&line.variable().1)?;
                Ok((line, connected))
            }) {
                Ok((line, connected)) => {
                    tick_loop.attach_editor_line(connected);
                    this.debug_line = Some(line);
                }
                Err(error) => tracing::warn!("Scripts cannot be debugged: {error}"),
            }
        }
        this.game = Some(EmbeddedGame::assemble(
            tick_loop,
            GameParts {
                device: Arc::new(start.device),
                queue: Arc::new(start.queue),
                color_format: start.color_format,
                width: start.width.max(1),
                height: start.height.max(1),
                project_root: start.project_root,
                scene_path: Some(start.scene_path),
                level_name: start.level_name,
                view: start.view,
                // The editor keeps drawing while the game's pipeline builds.
                pipeline_build: PipelineBuildMode::Background,
                userdata: std::ptr::null_mut(),
                log: no_host_log,
                output: Some(start.output),
            },
        ));
        Ok(this)
    }

    fn game(&self) -> &EmbeddedGame {
        self.game.as_ref().expect("started")
    }

    fn game_mut(&mut self) -> &mut EmbeddedGame {
        self.game.as_mut().expect("started")
    }

    /// Advance the game to now and draw a frame.
    pub fn tick(&mut self) {
        profiling::profile_scope!("PIE::in_editor_tick");
        self.game_mut().tick();
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.game_mut().resize(width, height);
    }

    pub fn input(&mut self, event: &InputEvent) {
        self.game_mut().input(event);
    }

    /// Fly the game's free camera along `flight` from the next frame drawn,
    /// the player ejected meanwhile. `paced_hz` is the ticks a second the
    /// host runs the game at, each drawing a frame.
    pub fn fly(
        &mut self,
        flight: engine_backend::subsystems::render::camera_flight::CameraFlight,
        paced_hz: f32,
    ) {
        let mut orders = self.game().orders.lock();
        if orders.flight.is_some() {
            flight.refuse("this game is already making a camera flight".into());
            return;
        }
        orders.flight = Some(FlightOrder { flight, paced_hz });
    }

    /// Draw one frame into the game's own picture at this size, on the
    /// calling thread, for a viewport nobody composites. The caller has turned
    /// drawing off, so the render thread is not drawing the same view.
    pub fn draw_offscreen(&mut self, width: u32, height: u32) {
        let mut view = lock_view(&self.game().view);
        // No renderer of this scene draws on another thread meanwhile (the
        // view's lock first, as the render thread takes them).
        let _drawing = engine_backend::services::render_runtimes::global().drawing();
        view.resize(width, height);
        view.draw();
    }

    /// Whether [`Self::out_texture`] holds a frame yet: the render thread
    /// draws the first one some time after the first tick. Waits for a frame
    /// being drawn.
    pub fn has_picture(&self) -> bool {
        lock_view(&self.game().view).has_picture()
    }

    /// The texture the game draws into. Waits for a frame being drawn.
    pub fn out_texture(&self) -> wgpu::Texture {
        lock_view(&self.game().view).out_texture().clone()
    }

    /// A [`pulsar_pie_abi::control`] command.
    pub fn control(&mut self, command: u32, arg: u64) -> u64 {
        self.game_mut().control(command, arg)
    }

    pub fn is_paused(&self) -> bool {
        self.game().session.tick_loop.is_paused()
    }

    pub fn quit_requested(&self) -> bool {
        self.game().session.tick_loop.control().quit_requested()
    }

    /// Why the render thread gave up drawing this game, if it did (drawing
    /// panicked, or the renderer could not be built). The game still ticks,
    /// so its host has to end Play. A lost GPU device is not a failure.
    pub fn draw_failure(&self) -> Option<String> {
        match &self.game().frames {
            Frames::Scheduled { runtime, .. } => match runtime.state() {
                RuntimeState::Failed(reason) => Some(reason),
                _ => None,
            },
            Frames::Inline(_) => None,
        }
    }

    /// The script problems raised since the last call.
    pub fn take_problems(&mut self) -> Vec<pulsar_events::ScriptProblem> {
        self.game_mut().session.take_problems()
    }

    pub fn events_snapshot(&self) -> pulsar_events::EventsSnapshot {
        self.game().session.tick_loop.debug_snapshot()
    }

    /// Answer a [`crate::inspect::Request`] in JSON, between two frames.
    pub fn request(&self, request: &str) -> String {
        self.game().session.request(request)
    }

    /// The session's event hub, for editor plugins (the caller owns the
    /// reference it holds).
    pub fn export_event_bus(&self) -> pulsar_events::gamma::ffi::RawBus {
        self.game().session.export_event_bus()
    }
}

impl Drop for InEditorGame {
    fn drop(&mut self) {
        if let Some(mut game) = self.game.take() {
            // No frame reads the world once it is being put back: wait out one
            // in flight and draw no more.
            game.orders.lock().stopped = true;
            lock_view(&game.view).end_flight(Err("Play stopped before the flight ended".into()));
            // Scripts get end_play while the world still holds their objects.
            game.session.shutdown();
        }
        pulsar_content::set_current(self.content_before.take());
    }
}

// ── Public entry points (called by the generated `lib.rs` shim) ─────────────

/// Initialize the embedded game. Returns [`INIT_OK`]/[`INIT_ERR`]. On success,
/// writes the offscreen texture pointer back into `ctx.out_texture`.
///
/// # Safety
/// `ctx` must point at a valid, host-populated [`PieContext`]. See
/// [`EmbeddedGame::new`].
pub unsafe fn pie_init<F>(ctx: *mut PieContext, setup: F) -> u32
where
    F: FnOnce(&mut TickLoop) -> Result<(), String>,
{
    if ctx.is_null() {
        return INIT_ERR;
    }
    // The editor keeps this library loaded between sessions, and does not tell
    // it of classes compiled while no game ran.
    pulsar_class::modules::announce_module_changed(None);
    crate::standalone::own_compute_pool();
    // SAFETY: not null (checked above) and, by `pie_init`'s contract, a valid context that nothing
    // else touches during this call.
    let ctx_ref = unsafe { &mut *ctx };
    // SAFETY: `pie_init`'s contract is `new`'s.
    match unsafe { EmbeddedGame::new(ctx_ref, setup) } {
        Ok(game) => {
            game.log(LOG_INFO, "PiE game initialized");
            // Move the game into its final resting place *first*, then take the
            // offscreen-texture pointer from that stable location. Taking it from
            // the pre-move `game` would dangle once it is moved into the cell.
            GAME.with(|g| {
                let mut slot = g.borrow_mut();
                *slot = Some(game);
                ctx_ref.out_texture = slot.as_ref().expect("slot set above").out_texture_ptr();
            });
            INIT_OK
        }
        Err(e) => {
            // Report through both the host log callback and tracing.
            let msg = format!("PiE init failed: {e}");
            (ctx_ref.log)(ctx_ref.userdata, LOG_ERROR, msg.as_ptr(), msg.len());
            tracing::error!("{msg}");
            INIT_ERR
        }
    }
}

/// Advance to now and render one frame. No-op if not initialized on this
/// thread. `dt` is retained for ABI stability; the game keeps its own clock
/// and runs the steps due since the last call.
pub fn pie_tick(dt: f32) {
    profiling::profile_scope!("PIE::pie_tick");
    let _ = dt;
    GAME.with(|g| {
        if let Some(game) = g.borrow_mut().as_mut() {
            game.tick();
        }
    });
}

/// Resize the offscreen render target.
pub fn pie_resize(width: u32, height: u32) {
    GAME.with(|g| {
        if let Some(game) = g.borrow_mut().as_mut() {
            game.resize(width, height);
        }
    });
}

/// Forward one input event.
///
/// # Safety
/// `ev` must be a valid pointer to an [`InputEvent`] for the duration of the call.
pub unsafe fn pie_input(ev: *const InputEvent) {
    if ev.is_null() {
        return;
    }
    // SAFETY: not null (checked above); the caller keeps the event valid for this call.
    let ev = unsafe { &*ev };
    GAME.with(|g| {
        if let Some(game) = g.borrow_mut().as_mut() {
            game.input(ev);
        }
    });
}

/// Deliver an asset-update notification from the host: published on
/// this game's own asset bus, where the running game's subscribers (the
/// class reloader) pick it up. Strings are UTF-8 pointer/length pairs; an
/// empty or null id/path means "not given".
///
/// # Safety
/// Each pointer/length pair must describe a valid UTF-8 range or be null.
pub unsafe fn pie_asset_updated(
    kind_ptr: *const u8,
    kind_len: usize,
    id_ptr: *const u8,
    id_len: usize,
    path_ptr: *const u8,
    path_len: usize,
) {
    // SAFETY: the caller's contract for each pointer/length pair.
    let Some(kind) = unsafe { read_str(kind_ptr, kind_len) }
        .and_then(|k| serde_json::from_str::<pulsar_events::AssetKind>(&k).ok())
    else {
        tracing::warn!("PiE: asset update with an unreadable kind; ignored");
        return;
    };
    let mut event = pulsar_events::AssetUpdated::new(kind);
    // SAFETY: the caller's contract for each pointer/length pair.
    event.id = unsafe { read_str(id_ptr, id_len) };
    // SAFETY: the caller's contract for each pointer/length pair.
    event.path = unsafe { read_str(path_ptr, path_len) }.map(PathBuf::from);
    GAME.with(|g| match g.borrow().as_ref() {
        Some(game) => game.session.asset_updated(event),
        None => pulsar_events::publish_asset_updated(event),
    });
}

/// A simulation control command ([`pulsar_pie_abi::control`]); 0 when no
/// game runs.
pub fn pie_control(command: u32, arg: u64) -> u64 {
    GAME.with(|g| {
        g.borrow_mut()
            .as_mut()
            .map_or(0, |game| game.control(command, arg))
    })
}

/// Write the script problems raised since the last call (JSON array) into
/// `out` if they fit in `capacity` bytes, forgetting them; returns their
/// length (0 when there are none or no game runs).
///
/// # Safety
/// `out` must be valid for `capacity` bytes of writes, or `capacity` 0.
pub unsafe fn pie_take_problems(out: *mut u8, capacity: usize) -> usize {
    GAME.with(|g| {
        let mut game = g.borrow_mut();
        let Some(game) = game.as_mut() else { return 0 };
        if game.session.problems().is_empty() {
            return 0;
        }
        let Ok(json) = serde_json::to_vec(game.session.problems()) else {
            return 0;
        };
        if !out.is_null() && json.len() <= capacity {
            // SAFETY: `out` is valid for `capacity >= len` bytes (caller).
            unsafe { std::ptr::copy_nonoverlapping(json.as_ptr(), out, json.len()) };
            game.session.take_problems();
        }
        json.len()
    })
}

/// Write a `RawBus` exporting the session's event hub to `out`.
/// Returns 1 on success, 0 when no game runs or `out_size` is not the size
/// of a `RawBus`.
///
/// # Safety
/// `out` must be valid for `out_size` bytes of writes.
pub unsafe fn pie_event_bus(out: *mut std::ffi::c_void, out_size: usize) -> u32 {
    use pulsar_events::gamma::ffi::RawBus;
    if out.is_null() || out_size != std::mem::size_of::<RawBus>() {
        return 0;
    }
    GAME.with(|g| {
        let game = g.borrow();
        let Some(game) = game.as_ref() else { return 0 };
        let raw = game.session.export_event_bus();
        // SAFETY: `out` holds a `RawBus` (size checked; caller-aligned).
        unsafe { std::ptr::write_unaligned(out as *mut RawBus, raw) };
        1
    })
}

/// Write the session's event hub debug snapshot (JSON) into `out` if it
/// fits in `capacity` bytes; returns its length (0 when no game runs).
///
/// # Safety
/// `out` must be valid for `capacity` bytes of writes, or `capacity` 0.
pub unsafe fn pie_events_snapshot(out: *mut u8, capacity: usize) -> usize {
    let json = GAME.with(|g| {
        g.borrow()
            .as_ref()
            .and_then(|game| serde_json::to_vec(&game.session.tick_loop.debug_snapshot()).ok())
    });
    let Some(json) = json else { return 0 };
    if !out.is_null() && json.len() <= capacity {
        // SAFETY: `out` is not null and, by the caller's contract, writable for `capacity` bytes,
        // which the JSON fits in.
        unsafe { std::ptr::copy_nonoverlapping(json.as_ptr(), out, json.len()) };
    }
    json.len()
}

/// Answer a [`crate::inspect::Request`] (UTF-8 JSON), handing the answer to
/// `reply` once. Nothing is handed over when no game runs.
///
/// # Safety
/// `request`/`len` must describe a valid range or `request` be null, and
/// `reply` must be callable with `userdata`.
pub unsafe fn pie_request(
    request: *const u8,
    len: usize,
    userdata: *mut std::ffi::c_void,
    reply: pulsar_pie_abi::ReplyFn,
) {
    // SAFETY: the caller promises `request`/`len` describe a valid range or
    // `request` is null.
    let Some(request) = (unsafe { read_str(request, len) }) else {
        return;
    };
    let answer = GAME.with(|g| {
        g.borrow()
            .as_ref()
            .map(|game| game.session.request(&request))
    });
    if let Some(answer) = answer {
        // SAFETY: the caller promises `reply` can be called with `userdata`.
        unsafe { reply(userdata, answer.as_ptr(), answer.len()) };
    }
}

/// Tear down the embedded game, dropping its world + renderer. The library
/// stays loaded, and a later [`pie_init`] may run on this same copy.
pub fn pie_shutdown() {
    profiling::profile_scope!("PIE::pie_shutdown");
    GAME.with(|g| {
        if let Some(mut game) = g.borrow_mut().take() {
            game.log(LOG_INFO, "PiE game shutting down");
            // Scripts get end_play while the world still holds their
            // objects; subscriptions, queued events and timers go with them.
            game.session.shutdown();
            drop(game);
            // Nothing draws from this library again until the next Play, so
            // what its caches keep for a next renderer would stay on the card.
            engine_backend::services::vram::release_idle_gpu_caches();
        }
    });
}

// ── Helpers ─────────────────────────────────────────────────────────────────

/// Read a host-provided UTF-8 string from a pointer/len pair.
///
/// # Safety
/// `ptr`/`len` must describe a valid UTF-8 byte range or `ptr` be null.
unsafe fn read_str(ptr: *const u8, len: usize) -> Option<String> {
    if ptr.is_null() || len == 0 {
        return None;
    }
    // SAFETY: not null (checked above), and the caller says `len` bytes are readable at `ptr`.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(bytes).ok().map(|s| s.to_string())
}

/// Map the `u32` color-format id (a `wgpu::TextureFormat` reinterpreted by the
/// host) back to a `wgpu::TextureFormat`. Only the formats a GPUI/editor
/// viewport surface can present are handled; anything else is rejected so we
/// never build a renderer against a format the editor cannot sample.
fn wgpu_format_from_u32(id: u32) -> Option<wgpu::TextureFormat> {
    use wgpu::TextureFormat as F;
    // The host obtains this via `format_to_u32` (see engine_backend::services::
    // pie_host) which uses the same match, keeping both sides in lockstep.
    Some(match id {
        0 => F::Rgba8Unorm,
        1 => F::Rgba8UnormSrgb,
        2 => F::Bgra8Unorm,
        3 => F::Bgra8UnormSrgb,
        _ => return None,
    })
}

/// The inverse of [`wgpu_format_from_u32`], re-exported so the host encodes the
/// exact same ids. Kept here so the mapping lives in one place.
pub fn format_to_u32(format: wgpu::TextureFormat) -> Option<u32> {
    use wgpu::TextureFormat as F;
    Some(match format {
        F::Rgba8Unorm => 0,
        F::Rgba8UnormSrgb => 1,
        F::Bgra8Unorm => 2,
        F::Bgra8UnormSrgb => 3,
        _ => return None,
    })
}

#[cfg(test)]
mod session_kind_tests {
    use super::*;
    use pulsar_pie_abi::session_kind;

    /// The host's word maps to the lifecycle's kind; an embedded game is
    /// never the editor's own session and an unknown value is refused.
    #[test]
    fn the_abi_session_kind_maps_and_refuses_what_a_game_cannot_be() {
        assert_eq!(
            session_kind_from_abi(session_kind::PLAY_IN_EDITOR),
            Some(SessionKind::PlayInEditor)
        );
        assert_eq!(
            session_kind_from_abi(session_kind::STANDALONE),
            Some(SessionKind::Standalone)
        );
        assert_eq!(
            session_kind_from_abi(session_kind::HEADLESS),
            Some(SessionKind::Headless)
        );
        assert_eq!(session_kind_from_abi(session_kind::EDITOR), None);
        assert_eq!(session_kind_from_abi(99), None);
    }
}

#[cfg(test)]
mod free_view_tests {
    use engine_backend::services::render_runtimes::{global, OffscreenTarget};
    use pulsar_component_lifecycle::ViewPose;

    use super::*;

    fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        // Without ray queries: lavapipe loses the device with them.
        let features = adapter.features() - wgpu::Features::EXPERIMENTAL_RAY_QUERY;
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: helio::required_wgpu_features(features),
            required_limits: helio::required_wgpu_limits(adapter.limits()),
            experimental_features: helio::required_experimental_features(features),
            ..Default::default()
        }))
        .ok()
    }

    /// A level without a camera had storms without clouds, lightning or thunder in
    /// Play, because nothing said where it is seen from.
    #[test]
    fn a_played_level_without_a_camera_is_seen_from_where_the_editor_was() {
        let Some((device, queue)) = device() else {
            eprintln!("skipping: no GPU adapter available");
            return;
        };
        pulsar_settings::register_all_settings(engine_state::settings::global_config());
        engine_state::EngineContext::new().set_global();
        global().offer_device(device.clone(), queue.clone());
        // Playing sets the process's content.
        let _content = crate::CONTENT_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = tempfile::tempdir().expect("a folder");
        let position = [3.0e5, 6.0e6, 2.0e5];
        let mut game = InEditorGame::start(InEditorStart {
            device,
            queue,
            color_format: wgpu::TextureFormat::Rgba8UnormSrgb,
            width: 32,
            height: 32,
            world: Arc::new(parking_lot::RwLock::new(engine_backend::scene::new_scene())),
            project_root: project.path().to_path_buf(),
            scene_path: project.path().join("a.level"),
            level_name: None,
            view: Some((position, 0.0, 0.0)),
            content: Default::default(),
            output: Arc::new(OffscreenTarget::new(32, 32).expect("an output")),
        })
        .expect("it plays");
        // Nothing is due in the first moment.
        let started = std::time::Instant::now();
        let seen = loop {
            game.tick();
            let session = game.game().session.tick_loop.session();
            if let Some(seen) = session.scope().resource::<ViewPose>() {
                break *seen;
            }
            assert!(started.elapsed().as_secs() < 20, "nobody looks");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(seen.position, position);
        assert_eq!(seen.forward, [0.0, 0.0, -1.0]);
    }
}
