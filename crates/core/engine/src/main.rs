//! Pulsar Engine binary: process setup, the startup task graph, and the GPUI
//! event loop.
//!
//! Startup runs as an `InitGraph` of tasks that declare their dependencies
//! (see `run_init_graph`). The graph is checked for cycles and missing
//! dependencies, then executed in topological order; each task is profiled as
//! `Engine::Init::{TaskName}`.
//!
//! Tasks and what each waits for:
//!
//! - Logging (nothing), then App Data, then Settings.
//! - Async Runtime (Logging), then Engine Backend.
//! - Engine Context (nothing), then Dev/Source Detection, Set Global Context
//!   and Discord Rich Presence, in that chain.
//! - URI Scheme Registration (Runtime).
//!
//! Windows are managed by GPUI. After the graph has run, `startup` builds the
//! GPUI application and opens the first window.

#![cfg_attr(test, expect(clippy::disallowed_methods))]
#![warn(clippy::undocumented_unsafe_blocks)]

// `#![windows_subsystem = "windows"]` is deliberately not set: the binary keeps
// the console subsystem, so the stdout log layer (`logging`) is visible when
// the editor is launched from a terminal.

// --- Global Allocator Setup ---
// Only one #[global_allocator] can be registered, so the dhat heap profiler
// (feature = "dhat-heap") and the normal in-editor tracking allocator are
// mutually exclusive.
#[cfg(feature = "dhat-heap")]
#[global_allocator]
static GLOBAL_ALLOCATOR: dhat::Alloc = dhat::Alloc;

#[cfg(not(feature = "dhat-heap"))]
use ui_log_viewer::TrackingAllocator;

// The plugins the editor links: render_bps only, or with `--features link-plugins` every
// installed plugin. Without the feature every other installed plugin is a library of its own
// (tools/plugin_builder) that the plugin loader loads from plugins/editor at startup; either
// way the project the editor opens enables some of them (`pulsar_plugins`).
use linked_plugins as _;
// The shared UI framework and renderer: this binary and every plugin library use these
// copies (see docs/public/docs/engine-dev/foundations/plugin-system.md, "Shared libraries").
#[cfg(feature = "shared-dylibs")]
use helio_dylib as _;
#[cfg(feature = "shared-dylibs")]
use reflection_dylib as _;
#[cfg(feature = "shared-dylibs")]
use scenedb_api as _;
#[cfg(feature = "shared-dylibs")]
use ui_dylib as _;
#[cfg(feature = "shared-dylibs")]
use wgpui_dylib as _;
// The content packer the build's pack step uses (`pulsar_content::ContentPacker`).
use pulsar_package as _;

// The optional editor tools this editor ships: linking one installs its
// registrations (`ui_common::editor_tools`). The chat's AI providers are the `pulsar.ai` plugin.
use ui_fab_search as _;
use ui_flamegraph as _;
use ui_git_manager as _;
use ui_live_edit as _;
use ui_nebula as _;
use ui_scene_inspector as _;
use ui_vram_map as _;

#[cfg(not(feature = "dhat-heap"))]
#[global_allocator]
static GLOBAL_ALLOCATOR: TrackingAllocator = TrackingAllocator::new();

// Re-export render from backend where it actually lives
pub use engine_backend::subsystems::render;
// Re-export graph from ui crate (canonical location)
// Re-export themes from ui crate (where it belongs)
pub use ui::themes;
// Re-export engine state
pub use engine_state;
// Re-export Combined Assets (includes icons from WGPUI-Component + engine assets)
pub use assets::Assets;
// Re-export OpenSettings from ui crate
pub use ui::OpenSettings;

// --- Internal modules ---

// Re-export core modules that UI needs
pub mod appdata; // App data and resource directory management
pub mod args; // Command-line argument parsing
pub mod assets; // Asset embedding and management
mod compositor;
pub mod consts; // Engine constants (name, version, authors, etc.)
mod crash_dump; // What a native crash leaves for its report
mod dev_bootstrap;
pub mod discord; // Discord Rich Presence integration
#[cfg(all(windows, target_arch = "aarch64"))]
mod dxc; // Install and select DXC: Windows on ARM has no static DXC and FXC rejects our shaders
pub mod gpu_policy; // GPU detection and policy enforcement
pub mod init; // Initialization dependency graph
pub mod logging; // Logging setup and configuration
pub mod macos_permissions;
mod movie; // The movie render process (--render-movie)
mod panic_log; // Panics, written to the log file
#[cfg(all(windows, target_arch = "aarch64"))]
mod prompts; // Startup prompts, shown by the pulsar-dialog helper (only DXC install prompts them)
pub mod runtime; // Async runtime setup and management
pub mod settings; // Engine settings loading and saving
mod startup;
mod steps;
pub mod uri; // URI scheme handling

// --- Engine context re-exports ---
pub use engine_state::{EngineContext, LaunchContext, WindowRequest};

use init::{init_task, task_ids::*, InitContext, InitGraph};

/// Give the engine's render graphs a stable cache path beside Cargo's build
/// artifacts. An explicit path is useful for hosts that coordinate several
/// processes (the play-mode runner does this) and always takes precedence.
///
/// The Helio graph builder (the `crates/renderer/helio` submodule, which cannot
/// depend on `engine_state`) reads this variable directly, as do child
/// processes such as the play-mode runner. That is why the hand-off is still an
/// environment variable: configure it before initialization can start any
/// renderer work. This is the only place the variable is read or written on the
/// engine side.
fn configure_pipeline_cache_path() {
    if std::env::var_os("PULSAR_PIPELINE_CACHE").is_some() {
        return;
    }

    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .map(std::path::PathBuf::from)
        .map(|path| {
            if path.is_absolute() {
                path
            } else {
                std::env::current_dir()
                    .map(|cwd| cwd.join(&path))
                    .unwrap_or(path)
            }
        })
        .or_else(|| {
            std::env::current_exe().ok().and_then(|executable| {
                executable
                    .ancestors()
                    .find(|ancestor| ancestor.file_name().is_some_and(|name| name == "target"))
                    .map(std::path::Path::to_path_buf)
            })
        });

    if let Some(target_dir) = target_dir {
        std::env::set_var(
            "PULSAR_PIPELINE_CACHE",
            target_dir.join("pulsar").join("pipeline_cache.bin"),
        );
    } else if let Some(dirs) = directories::ProjectDirs::from("com", "Pulsar", "Pulsar_Engine") {
        // An installed editor has no build directory: the driver's cache lives
        // with the engine's other per-user caches, where the next run of any
        // project finds it.
        std::env::set_var(
            "PULSAR_PIPELINE_CACHE",
            dirs.cache_dir().join("pipeline_cache.bin"),
        );
    }
}

#[cfg(target_os = "windows")]
#[unsafe(no_mangle)]
pub static NvOptimusEnablement: u32 = 0x0000_0001;

#[cfg(target_os = "windows")]
#[unsafe(no_mangle)]
pub static AmdPowerXpressRequestHighPerformance: u32 = 0x0000_0001;

/// Main entry point for the Pulsar Engine binary.
///
/// Uses dependency graph-based initialization for explicit ordering and validation.
fn main() {
    if dev_bootstrap::run_if_requested() {
        return;
    }

    // Held for the entire function body so it dumps `dhat-heap.json` (via
    // Drop) on clean process exit — e.g. quitting the editor normally after
    // reproducing a leak. Only active with `--features dhat-heap`.
    #[cfg(feature = "dhat-heap")]
    let _dhat_profiler = dhat::Profiler::new_heap();

    prepare_process();

    // `--render-movie`: this program, started again by the editor to render.
    if movie::requested() {
        std::process::exit(movie::run());
    }

    // A game played in the editor prints from the editor's threads.
    let _printing = pulsar_std::console::start();

    // Name the main thread FIRST
    profiling::set_thread_name("Main Thread");
    // The UI thread is listed in the Tasks window's Threads view, with the
    // task it is running (tab creation, renderer setup) when there is one.
    let _main_thread = editor_task_queue::register_current_thread(
        editor_task_queue::ThreadSpec::new("Main Thread", editor_task_queue::ThreadRole::Main)
            .owner("engine"),
    );

    install_flamegraph_scope_hook();

    // Profiling is intentionally NOT enabled here. Instrumentation
    // (profile_scope!) submits events into an unbounded channel the moment
    // profiling is enabled, and nothing drains that channel unless the
    // Flamegraph panel is actively recording — leaving it on for the whole
    // process lifetime leaks memory at a steady rate for as long as the
    // editor window is open. The Flamegraph panel's InstrumentationCollector
    // enables/disables profiling itself, scoped to its recording session.

    // Parse arguments first (needed for init context)
    pulsar_auth::load_dotenv();
    configure_pipeline_cache_path();
    let parsed = args::parse_args();
    let project_path = parsed.project_path.clone();
    let skip_notice = parsed.skip_compatibility_notice;
    if let Some(path) = project_path.as_ref().filter(|_| parsed.trust_project) {
        ui_loading_screen::trust_for_this_run(path.clone());
    }

    // Create initialization context
    let mut init_ctx = InitContext::new(parsed);
    run_init_graph(&mut init_ctx);
    // After the graph has started the log, which says where to allow it.
    macos_permissions::ask_for_accessibility();

    // GPU policy check — runs after logging is initialized so warnings/errors are visible.
    gpu_policy::enforce_discrete_gpu_policy_or_exit(skip_notice);

    // Extract initialized components
    let engine_context = init_ctx.engine_context.unwrap_or_else(|| {
        tracing::error!("Failed to initialize engine context");
        std::process::exit(1);
    });

    // Run the main event loop via GPUI's `App::run` API.
    profiling::profile_scope!("Engine::EventLoop");

    // create and run GPUI application
    compositor::configure();
    let (gpui_app, renderer_backends) =
        startup::build_gpui_application(&engine_context, skip_notice);
    let hardware_profile = startup::gather_hardware_profile(renderer_backends);

    gpui_app.run(move |cx: &mut gpui::App| {
        profiling_v1::scope!("pulsar: gpui app run");
        let t_gpui = std::time::Instant::now();
        tracing::info!("[GPUI startup] begin");

        cx.activate(true);

        // The UI thread only builds and updates views. The framework names
        // each piece of work it runs here (event, view render, listener,
        // foreground future); any that runs past the budget is recorded as a
        // failed "Slow UI work" task, and the responsiveness watcher names the
        // piece it caught when the UI stops (docs/public/docs/engine-dev/foundations/editor-tasks.md).
        gpui::ui_work::install(
            std::time::Duration::from_millis(50),
            editor_task_queue::record_slow_ui_work,
        );
        editor_task_queue::set_ui_activity_source(gpui::ui_work::current);

        startup::init_ui_stack(cx);
        // A save still being written when the editor quits is finished first.
        ui_common::close_hooks::wait_for_writes_on_quit(cx);
        // Quitting ends the process here without returning from `run`.
        #[cfg(target_os = "macos")]
        cx.on_app_quit(|_| {
            engine_fs::crash_reports::finish();
            async {}
        })
        .detach();

        let uri_path = engine_context
            .store
            .get_or_init::<engine_state::LaunchContext>()
            .update(|l| l.uri_project_path.take());

        tracing::info!(
            "[GPUI startup] pre-window total {}ms",
            t_gpui.elapsed().as_millis()
        );

        startup::open_startup_project(uri_path, project_path, &hardware_profile, skip_notice, cx);

        // The UI thread's beat: a timer on its own executor, so it only fires
        // when the thread is free. When it stops, the task queue records a
        // failed "UI thread unresponsive" task naming what held the thread.
        cx.spawn(async move |cx| loop {
            editor_task_queue::ui_beat();
            cx.background_executor()
                .timer(editor_task_queue::UI_BEAT_EVERY)
                .await;
        })
        .detach();
    });
    // For a platform that ends the loop without the quit callbacks.
    editor_task_queue::writes::wait();
    // Returning unloads the graphics driver: nothing may still be drawing.
    engine_backend::services::render_runtimes::global().shutdown();
    // Closed as it should: no crash report for this run.
    engine_fs::crash_reports::finish();
}

/// Process-wide setup that must happen before anything else in `main`: TLS
/// provider, the dialog helper, the DXC requirement and the startup hint.
#[expect(
    clippy::print_stdout,
    reason = "said to whoever started the editor from a terminal"
)]
fn prepare_process() {
    // First: nothing else runs yet.
    add_cargo_to_path();

    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    // The dialog helper rides inside this executable; put it beside us if it is
    // not there, before the first prompt that might need it. Failing is fine:
    // dialogs then fall back to the platform's own boxes.
    match pulsar_dialog_embed::ensure_helper() {
        Ok(placement) => tracing::debug!(?placement, "dialog helper"),
        Err(error) => tracing::warn!(%error, "could not place the dialog helper"),
    }

    // Before any wgpu instance: never run on FXC.
    #[cfg(all(windows, target_arch = "aarch64"))]
    dxc::require_or_exit();

    println!(
        "If Pulsar Engine exits immediately, launch it from Pulsar Hub (https://github.com/Far-Beyond-Pulsar/Pulsar-Hub) or pass a project path manually with `--project-path <PROJECT_PATH>`."
    );
}

/// The Rust installer puts Cargo in a folder of its own and adds it to `PATH`
/// only for programs started afterwards. The editor may have been started
/// before that, or may install it itself (Build and Play offer to), so the
/// folder is put on this process's `PATH`, last, whether or not it exists yet.
fn add_cargo_to_path() {
    let home = std::env::var_os("CARGO_HOME")
        .filter(|home| !home.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| directories::BaseDirs::new().map(|dirs| dirs.home_dir().join(".cargo")));
    let Some(bin) = home.map(|home| home.join("bin")) else {
        return;
    };
    let path = std::env::var_os("PATH").unwrap_or_default();
    if std::env::split_paths(&path).any(|folder| folder == bin) {
        return;
    }
    let folders = std::env::split_paths(&path).chain([bin]);
    if let Ok(path) = std::env::join_paths(folders) {
        std::env::set_var("PATH", path);
    }
}

/// Route wgpui's frame-stage scopes (draw/layout/prepaint/paint/present,
/// swapchain acquire, surface-registry and submit-lock waits, ...) into the
/// flamegraph's profiler. wgpui links the crates.io `profiling` crate, a
/// different instance with its own global state, so without this bridge the
/// entire UI thread is invisible to the flamegraph.
fn install_flamegraph_scope_hook() {
    /// A window draw, which also ends a frame of the "Editor UI" stream.
    struct UiFrame {
        started: std::time::Instant,
        _scope: profiling::ProfileScope,
    }
    impl Drop for UiFrame {
        fn drop(&mut self) {
            profiling::record_frame("Editor UI", self.started.elapsed().as_secs_f32() * 1000.0);
        }
    }
    gpui::render_stats::set_scope_hook(gpui::render_stats::ScopeHook {
        enabled: profiling::is_profiling_enabled,
        begin: |name| {
            let scope = profiling::ProfileScope::new_static(name);
            if name == "wgpui: draw" {
                Box::new(UiFrame {
                    started: std::time::Instant::now(),
                    _scope: scope,
                })
            } else {
                Box::new(scope)
            }
        },
        begin_owned: |name| Box::new(profiling::ProfileScope::new(name)),
        record_elapsed: |name, elapsed| profiling::record_elapsed(name, elapsed),
    });
    engine_backend::services::task_counters::record_queue_waits();
}

/// Declare the startup tasks and their dependencies, then run them in order.
/// A failed task ends the process.
fn run_init_graph(init_ctx: &mut InitContext) {
    let graph = engine_init_graph();

    // Execute the initialization graph
    {
        profiling_v1::scope!("pulsar: init graph execute");
        if let Err(e) = graph.execute(init_ctx) {
            tracing::error!("Engine initialization failed: {}", e);
            std::process::exit(1);
        }
    }
}

/// The startup steps and what each needs done first.
fn engine_init_graph() -> InitGraph {
    let mut graph = InitGraph::new();

    // Logging (no dependencies)
    init_task!(graph, LOGGING, "Logging", [], steps::logging::run);

    // App data (depends on logging)
    init_task!(graph, APPDATA, "App Data", [LOGGING], steps::appdata::run);

    // Settings (depends on app data)
    init_task!(graph, SETTINGS, "Settings", [APPDATA], steps::settings::run);

    // Runtime (depends on logging)
    init_task!(
        graph,
        RUNTIME,
        "Async Runtime",
        [LOGGING],
        steps::runtime::run
    );

    // Backend (depends on runtime)
    init_task!(
        graph,
        BACKEND,
        "Engine Backend",
        [RUNTIME],
        steps::backend::run
    );

    // Engine Context (depends on logging: it reports what it restores)
    init_task!(
        graph,
        ENGINE_CONTEXT,
        "Engine Context",
        [LOGGING],
        steps::engine_context::run
    );

    // Dev Detection (depends on engine context, before set_global)
    init_task!(
        graph,
        DEV_DETECT,
        "Dev/Source Detection",
        [ENGINE_CONTEXT],
        steps::dev_detect::run
    );

    // Set Global (depends on dev detection)
    init_task!(
        graph,
        SET_GLOBAL,
        "Set Global Context",
        [DEV_DETECT],
        steps::set_global::run
    );

    // Discord (depends on set_global, and on settings for the sharing choice)
    init_task!(
        graph,
        DISCORD,
        "Discord Rich Presence",
        [SET_GLOBAL, SETTINGS],
        steps::discord::run
    );

    // URI Registration (depends on runtime)
    init_task!(
        graph,
        URI_REGISTRATION,
        "URI Scheme Registration",
        [RUNTIME],
        steps::uri_registration::run
    );

    graph
}

#[cfg(test)]
mod startup_tests {
    use super::*;

    /// The services start in one order, each after what it reads.
    #[test]
    fn the_engine_starts_in_dependency_order() {
        let order: Vec<&str> = engine_init_graph()
            .build_order()
            .expect("no cycle and nothing missing")
            .iter()
            .map(|id| id.as_str())
            .collect();
        assert_eq!(
            order,
            [
                "logging",
                "appdata",
                "engine_context",
                "dev_detect",
                "runtime",
                "backend",
                "set_global",
                "settings",
                "discord",
                "uri_registration",
            ]
        );
    }
}
