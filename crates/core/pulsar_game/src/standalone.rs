//! The standalone game entry point: what the `pmain.rs` a desktop platform
//! gives a game calls (`pulsar_platforms::entry`), for editor runs and for
//! packaged games alike.
//!
//! ```rust,ignore
//! fn main() {
//!     std::process::exit(pulsar_game::standalone::run(game::setup));
//! }
//! ```
//!
//! [`run`] reads the command line ([`LaunchOptions`]), finds the game's
//! content ([`pulsar_content::ContentRoot::discover`]: `<exe dir>/Content`
//! for a packaged game, the project around the executable for a dev
//! build), installs it (a pak is mounted into `engine_fs::virtual_fs`),
//! runs the project's `setup()` and then either opens the game window or,
//! with `--headless --frames N`, runs `N` fixed-step ticks of the same
//! [`TickLoop`] with no window or renderer and prints a
//! [`HeadlessReport`]. Nothing about the project's location is compiled
//! into the game.
//!
//! The project's game instance class (`game_instance` in
//! `Pulsar/project.json`) starts first, before any level
//! ([`start_game_instance`]). Then the startup level loads: `startup_level`
//! from `Pulsar/project.json`, or, when the key is absent, the editor's
//! `project.default_map` setting (dev builds) and the usual default level
//! files. An empty `startup_level` is no level: the game runs with none until
//! a script asks for one (`game::load_level`). A level the game instance asks
//! for in `on_init` replaces the startup level.

use engine_backend::scene::lock::SceneLockExt as _;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use pulsar_content::ContentRoot;
/// The generated `main` installs the project's content key, which opens its
/// packed content, before [`run`] finds it.
pub use pulsar_content::{install_content_key, ContentKey};
use pulsar_core::TickMode;
use serde::Serialize;

use crate::net::NetLaunch;
use crate::tick::{ScriptStats, TickLoop};

/// Command-line options of a standalone game.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchOptions {
    /// Run without a window or renderer.
    pub headless: bool,
    /// With `headless`: how many ticks to run (default 60).
    pub frames: Option<u64>,
    /// Use this directory as the content (cooked content or a project)
    /// instead of discovering it.
    pub content: Option<PathBuf>,
    /// Publish the process for the editor's profiler
    /// (`--pulsar-profile`, or the `PULSAR_PROFILE` environment variable).
    pub profile: bool,
    /// Host or join a multiplayer session (`--listen`, `--connect`).
    pub net: Option<crate::net::NetLaunch>,
    /// The session service that players find each other with, instead of the
    /// project's (`--session-service`).
    pub session_service: Option<String>,
    /// Write what the program offers to scripts to this file and exit
    /// (`--export-natives`), for the packager.
    pub export_natives: Option<PathBuf>,
    /// Print what this build can do on this computer
    /// ([`crate::capabilities`]) as JSON, and exit (`--capabilities`).
    pub capabilities: bool,
    /// Render the movie this job file describes, with a renderer and no
    /// window, and exit (`--render-movie`).
    pub render_movie: Option<PathBuf>,
    /// Start with the level in this file instead of the startup level
    /// (`--play-level`): the editor's Play, with the open level's unsaved
    /// edits.
    pub play_level: Option<PathBuf>,
    /// The name of the level [`play_level`](Self::play_level) holds, so that
    /// loading it again reads that file too (`--play-level-name`).
    pub play_level_name: Option<String>,
}

/// What [`LaunchOptions::play_level`] is called when it has no name of its own.
const UNNAMED_PLAY_LEVEL: &str = "play.level";

/// Events a game the editor started keeps for its events panel.
#[cfg(not(target_arch = "wasm32"))]
const EDITOR_EVENT_TAP_CAPACITY: usize = 256;

/// Headless frames when `--frames` is not given.
pub const DEFAULT_HEADLESS_FRAMES: u64 = 60;

/// Prefix of the line a headless run prints its report on (stdout), for
/// tools and CI to find.
pub const HEADLESS_REPORT_PREFIX: &str = "PULSAR_HEADLESS_REPORT ";

pub const USAGE: &str =
    "usage: <game> [--headless] [--frames N] [--content DIR] [--pulsar-profile] [--capabilities]\n\
    \n              [--listen [PORT] | --serve [PORT] | --connect HOST:PORT] [--password TEXT]\n\
    \n              [--session-service NAME] [--net-latency MS] [--net-loss PERCENT]\n\
    \n  --headless       run the game loop without a window or renderer\
    \n  --frames N       with --headless: run N ticks, then exit (default 60)\
    \n  --content DIR    read content from DIR instead of <exe dir>/Content or the project\
    \n  --pulsar-profile let the editor's profiler record this process\
    \n  --listen [PORT]  host a multiplayer session (the project's port without one)\
    \n  --serve [PORT]   host a session with no player here\
    \n  --connect HOST:PORT  join a multiplayer session; also --connect CODE\
    \n  --session-service NAME  what players find each other with, instead of the project's;\
    \n                       `none`: by address only\
    \n  --net-latency MS, --net-loss PERCENT  with --connect: play over a worse network\
    \n  --password TEXT  with either: who may join (also PULSAR_NET_PASSWORD)\
    \n  --export-natives FILE  list what scripts can call in this program, then exit\
    \n  --render-movie FILE    render the movie job in FILE without a window, then exit\
    \n  --play-level FILE      start with the level in FILE (the editor's Play)\
    \n  --play-level-name NAME with --play-level: the project's name for that level";

impl LaunchOptions {
    /// Parse arguments (without the program name).
    pub fn from_args<I, S>(args: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::from_args_with(args, std::env::var("PULSAR_NET_PASSWORD").ok())
    }

    /// [`from_args`](Self::from_args), with the password the environment names.
    fn from_args_with<I, S>(args: I, environment_password: Option<String>) -> Result<Self, String>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut options = Self::default();
        let mut args = args.into_iter().map(Into::into).peekable();
        let (mut latency_ms, mut loss_pct) = (0_u16, 0_u8);
        let mut password = environment_password.filter(|p| !p.is_empty());
        while let Some(arg) = args.next() {
            let (flag, inline) = match arg.split_once('=') {
                Some((flag, value)) if flag.starts_with("--") => {
                    (flag.to_owned(), Some(value.to_owned()))
                }
                _ => (arg.clone(), None),
            };
            let mut value = |name: &str| {
                inline
                    .clone()
                    .or_else(|| args.next())
                    .ok_or_else(|| format!("{name} needs a value\n{USAGE}"))
            };
            match flag.as_str() {
                "--headless" => options.headless = true,
                "--frames" => {
                    let raw = value("--frames")?;
                    options.frames = Some(
                        raw.parse()
                            .map_err(|_| format!("--frames: `{raw}` is not a number\n{USAGE}"))?,
                    );
                }
                "--content" => options.content = Some(PathBuf::from(value("--content")?)),
                "--export-natives" => {
                    options.export_natives = Some(PathBuf::from(value("--export-natives")?));
                }
                "--capabilities" => options.capabilities = true,
                "--render-movie" => {
                    options.render_movie = Some(PathBuf::from(value("--render-movie")?));
                }
                "--play-level" => {
                    options.play_level = Some(PathBuf::from(value("--play-level")?));
                }
                "--play-level-name" => {
                    options.play_level_name = Some(value("--play-level-name")?);
                }
                "--listen" | "--serve" => {
                    let raw = inline
                        .clone()
                        .or_else(|| args.next_if(|next| !next.starts_with("--")));
                    let port = raw
                        .map(|raw| {
                            raw.parse()
                                .map_err(|_| format!("{flag}: `{raw}` is not a port\n{USAGE}"))
                        })
                        .transpose()?;
                    options.net = Some(match flag.as_str() {
                        "--serve" => NetLaunch::Serve {
                            port,
                            password: None,
                        },
                        _ => NetLaunch::Listen {
                            port,
                            password: None,
                        },
                    });
                }
                "--net-latency" => {
                    let raw = value("--net-latency")?;
                    latency_ms = raw.parse().map_err(|_| {
                        format!("--net-latency: `{raw}` is not a number of milliseconds\n{USAGE}")
                    })?;
                }
                "--net-loss" => {
                    let raw = value("--net-loss")?;
                    loss_pct = raw
                        .parse()
                        .map_err(|_| format!("--net-loss: `{raw}` is not a percentage\n{USAGE}"))?;
                }
                "--connect" => {
                    let server = value("--connect")?;
                    options.net = Some(NetLaunch::Connect {
                        server,
                        password: None,
                        latency_ms: 0,
                        loss_pct: 0,
                    });
                }
                "--session-service" => {
                    options.session_service = Some(value("--session-service")?);
                }
                "--password" => password = Some(value("--password")?),
                profiling::remote::ARG_FLAG => options.profile = true,
                "--help" | "-h" => return Err(USAGE.to_owned()),
                // How a store starts a game for a player who accepted an
                // invitation. The store's plugin reads it.
                other if other.starts_with('+') => {
                    while args.next_if(|next| !next.starts_with(['+', '-'])).is_some() {}
                }
                other => return Err(format!("unknown argument `{other}`\n{USAGE}")),
            }
        }
        if let Some(NetLaunch::Connect {
            latency_ms: l,
            loss_pct: p,
            ..
        }) = &mut options.net
        {
            (*l, *p) = (latency_ms, loss_pct);
        }
        match &mut options.net {
            Some(
                NetLaunch::Listen { password: p, .. }
                | NetLaunch::Serve { password: p, .. }
                | NetLaunch::Connect { password: p, .. },
            ) => {
                *p = password;
            }
            None => {}
        }
        Ok(options)
    }

    /// Parse this process's arguments.
    pub fn from_env() -> Result<Self, String> {
        Self::from_args(std::env::args().skip(1))
    }
}

/// Make rayon's pool of this program the engine's, before anything uses it: a
/// job that panics is then given up and logged, where rayon's own pool ends
/// the program. A game library has a pool besides the editor's.
pub(crate) fn own_compute_pool() {
    // A browser has no threads to start.
    #[cfg(not(target_arch = "wasm32"))]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            if let Err(error) = editor_task_queue::pools::install_rayon_global(None) {
                // In the editor's own process, and in tests.
                tracing::debug!("{error}");
            }
            editor_task_queue::helio::install_for_game();
        });
    }
}

/// Find and install the game's content: `options.content` when given,
/// else [`ContentRoot::discover`].
pub fn install_content(options: &LaunchOptions) -> Result<ContentRoot, String> {
    own_compute_pool();
    let content = match &options.content {
        Some(dir) => {
            ContentRoot::open(dir).map_err(|e| format!("--content {}: {e}", dir.display()))?
        }
        None => ContentRoot::discover().map_err(|e| e.to_string())?,
    };
    content.install();
    Ok(content)
}

/// Engine globals a game session needs before any level loads: settings
/// schemas, the engine context, and the directory asset loaders resolve
/// `assets/...` paths against.
pub fn prepare_engine(content: &ContentRoot) -> Result<(), String> {
    engine_state::EngineContext::new().set_global();
    engine_backend::services::task_counters::record_queue_waits();
    crate::save::earlier::bring_over(content);
    let assets = load_settings(content)?;
    engine_state::set_project_path(assets.display().to_string());
    Ok(())
}

/// Load the settings the project was saved with, and give the directory its
/// assets are in.
pub(crate) fn load_settings(content: &ContentRoot) -> Result<PathBuf, String> {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let assets = content
        .asset_root()
        .map_err(|e| format!("cannot prepare assets of {}: {e}", content.root().display()))?;
    load_project_settings(&assets);
    Ok(assets)
}

/// The project's saved settings (the renderer's, its features'), as the
/// editor loads them when it opens the project: without them the game runs
/// on the schema defaults. `root` is the project, or a package's unpacked
/// assets.
pub(crate) fn load_project_settings(root: &Path) {
    // A project with none saved keeps the defaults, and gets no folder.
    if !engine_fs::virtual_fs::is_dir(&root.join(pulsar_content::ENGINE_SETTINGS_DIR)) {
        return;
    }
    if let Some(settings) = engine_state::settings::ProjectSettings::new(root) {
        settings.load_all();
    }
}

/// The level to load at startup, as a path under the content root (it may
/// live only in the pak; load it through `engine_fs::virtual_fs`). `None`
/// when the project says none (an empty `startup_level`) or has none.
pub fn startup_level(content: &ContentRoot) -> Option<PathBuf> {
    let settings = content.settings();
    match settings.startup_choice() {
        pulsar_content::StartupChoice::None => return None,
        pulsar_content::StartupChoice::Level(rel) => {
            if content.exists(rel) {
                return Some(content.path(rel));
            }
            tracing::warn!(
                level = rel,
                "Startup level from Pulsar/project.json not found; trying the default level"
            );
        }
        pulsar_content::StartupChoice::Default => {}
    }
    // Dev builds: the editor's own setting (`.pulsar/project/*.toml`).
    let configured = (!content.is_packaged())
        .then(|| engine_state::settings::ProjectSettings::new(content.root()))
        .flatten()
        .and_then(|ps| {
            ps.load_all();
            ps.get("project", "default_map")?
                .as_str()
                .ok()
                .map(str::to_owned)
        });
    pulsar_content::default_level(configured.as_deref(), |rel| content.exists(rel))
        .map(|rel| content.path(&rel))
}

/// Apply the player's saved graphics options and keep later ones: a
/// standalone game calls it after [`prepare_engine`] and before the game
/// starts ([`crate::player_graphics`]).
pub fn load_player_graphics(game: &mut TickLoop, content: &ContentRoot) {
    // The platform's preset first: the player's choices go on top of it.
    pulsar_settings::project::platform_quality::apply(
        engine_state::settings::global_config(),
        running_platform(),
    );
    let saves = crate::save::SaveStore::of_content(content);
    // Beside the folder of the saves.
    if let Some(folder) = saves.dir().parent() {
        game.control()
            .load_graphics(folder.join(crate::player_graphics::FILE));
    }
}

/// Set by a host that draws into a standalone headset.
static STANDALONE_HEADSET: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Say that the game runs in a standalone headset, before it starts.
#[cfg(target_os = "android")]
pub(crate) fn set_standalone_headset() {
    STANDALONE_HEADSET.store(true, std::sync::atomic::Ordering::Release);
}

/// This platform's key in [`pulsar_settings::project::platform_quality`].
fn running_platform() -> &'static str {
    if STANDALONE_HEADSET.load(std::sync::atomic::Ordering::Acquire) {
        "quest"
    } else if cfg!(target_arch = "wasm32") {
        "web"
    } else if cfg!(target_os = "android") {
        "android"
    } else if cfg!(target_os = "ios") {
        "ios"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    }
}

/// Start the game instance `content`'s settings name, if any: before any
/// level (`TickLoop::start_game_instance`). Every host calls it after the
/// project's setup enabled scripting.
pub fn start_game_instance(game: &mut TickLoop, content: &ContentRoot) {
    if let Some(class) = content.settings().game_instance_class() {
        game.start_game_instance(class);
    }
}

/// [`start_game_instance`], then ask for the startup level unless the game
/// instance already asked for one: how a standalone game starts. Returns the
/// level that will load first, content-relative.
pub fn start_game(game: &mut TickLoop, content: &ContentRoot) -> Option<String> {
    game.start_net();
    // Before the game instance runs, so breakpoints in it stop it too.
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(line) = engine_backend::services::game_line::EditorLine::connect() {
            game.attach_editor_line(line);
            // For the editor's events panel.
            game.events.set_tap(true, EDITOR_EVENT_TAP_CAPACITY);
        }
    }
    start_game_instance(game, content);
    #[cfg(feature = "hot-reload")]
    crate::hot_reload::go_on(game);
    if let Some(requested) = game.requested_level() {
        return Some(requested);
    }
    let level = game
        .take_start_level()
        .or_else(|| startup_level(content).and_then(|path| content.relative(&path)));
    match &level {
        Some(level) => {
            tracing::info!(level = %level, "Startup level");
            game.request_level(level.clone());
        }
        None => tracing::info!("No startup level: the game starts with no level"),
    }
    level
}

/// Say which version of the game this is, for its log, its crash reports and
/// players who ask a server. The
/// generated `main` calls it before [`run`].
pub fn set_game_version(version: &'static str) {
    let _ = GAME_VERSION.set(version);
    crate::crash_report::set_version(version);
}

static GAME_VERSION: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// What [`set_game_version`] was given; empty when it was not.
pub(crate) fn game_version() -> &'static str {
    GAME_VERSION.get().copied().unwrap_or_default()
}

/// Say which engine the game was built with, for the same. The generated
/// `main` calls it before [`run`].
pub fn set_engine_version(engine: &'static str) {
    crate::crash_report::set_engine(engine);
}

/// The game's `setup()`: registers actors and turns on scripting (the
/// generated `game::setup`).
pub type Setup = fn(&mut TickLoop) -> Result<(), String>;

/// Run the game with this process's command line. Returns the exit code:
/// 0 on success, 1 when setup, content or (headless) scripts failed, 2 for
/// bad arguments.
pub fn run(setup: impl FnOnce(&mut TickLoop) -> Result<(), String>) -> i32 {
    if crate::crash_report::told_player() {
        return 0;
    }
    let options = match LaunchOptions::from_env() {
        Ok(options) => options,
        Err(message) => {
            // CLI output: bad arguments are reported to the person at the terminal.
            // style: allow println - standalone runner output is its interface
            eprintln!("{message}");
            return 2;
        }
    };
    let printing = crate::crash_report::start_printing();
    let ran = crate::crash_report::run(&options.clone(), || run_with(options, setup));
    // What the game printed comes before what is said about its run.
    drop(printing);
    match ran {
        Ok(Some(report)) => {
            // The headless report on stdout is the process interface (a parent parses it).
            // style: allow println - standalone runner output is its interface
            println!("{HEADLESS_REPORT_PREFIX}{}", report.to_json());
            i32::from(!report.ok())
        }
        Ok(None) => 0,
        Err(message) => {
            tracing::error!("{message}");
            // CLI output: the person at the terminal reads this; the print is the feature.
            // style: allow println - standalone runner output is its interface
            eprintln!("{message}");
            1
        }
    }
}

/// [`run`] with explicit options. Headless runs return their report;
/// windowed runs return `None` once the window closes.
pub fn run_with(
    options: LaunchOptions,
    setup: impl FnOnce(&mut TickLoop) -> Result<(), String>,
) -> Result<Option<HeadlessReport>, String> {
    // Needs no content: it says what the program links, then exits.
    if let Some(path) = &options.export_natives {
        crate::scripting::write_native_manifest(path)?;
        return Ok(None);
    }
    if options.capabilities {
        let report = crate::capabilities::probe();
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
        return Ok(None);
    }
    #[cfg(feature = "alloc-profile")]
    crate::alloc_profile::start_reporter();
    // A shipped game doesn't edit shaders: keep Helio's file watcher (a
    // thread polling 20x a second, plus every shader's source held for
    // rebuilds) out of it unless the developer asked for it. Set before any
    // other thread exists, as the variable is read once.
    if std::env::var_os("HELIO_SHADER_HOT_RELOAD").is_none() {
        std::env::set_var("HELIO_SHADER_HOT_RELOAD", "0");
    }
    let content = install_content(&options)?;
    crate::crash_report::begin(&content);
    #[cfg(all(feature = "client", not(target_arch = "wasm32")))]
    keep_pipeline_cache(&content);
    if options.profile || profiling::remote::requested() {
        let published = profiling::remote::publish_process(
            profiling::remote::TargetDescription {
                kind: "game".into(),
                name: game_name(),
                project: content.root().display().to_string(),
            },
            editor_task_queue::service_spawner("profiling"),
        );
        if published {
            tracing::info!("Profiling enabled: the editor's profiler can record this process");
        }
    }
    // Several copies launched together (multiplayer testing) split the cores
    // between them instead of each sizing its pool to the whole machine.
    let copies = std::env::var("PULSAR_INSTANCE_COUNT")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(1);
    let threads = (std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        / copies)
        .max(1);
    if let Some(job) = &options.render_movie {
        return render_movie(setup, &content, threads, job).map(|()| None);
    }
    let play_level = options.play_level.map(|file| {
        let name = options
            .play_level_name
            .unwrap_or_else(|| UNNAMED_PLAY_LEVEL.to_owned());
        (name, file)
    });
    if options.headless {
        let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, threads);
        #[cfg(not(target_arch = "wasm32"))]
        game.control().quit_on_stop_signals();
        setup(&mut game).map_err(|e| format!("Level setup failed: {e}"))?;
        if let Some(net) = options.net.clone() {
            game.set_net_launch(net);
        }
        if let Some(service) = options.session_service.clone() {
            game.set_session_service(service);
        }
        if let Some((name, file)) = play_level {
            game.start_from_level(name, file);
        }
        let frames = options.frames.unwrap_or(DEFAULT_HEADLESS_FRAMES);
        return run_headless(&mut game, &content, frames).map(Some);
    }
    run_windowed(
        setup,
        content,
        threads,
        (options.net, options.session_service),
        play_level,
    )
}

#[cfg(feature = "client")]
fn render_movie(
    setup: impl FnOnce(&mut TickLoop) -> Result<(), String>,
    content: &ContentRoot,
    threads: usize,
    job: &Path,
) -> Result<(), String> {
    crate::movie::render(setup, content, threads, job)
}

/// This build has no renderer.
#[cfg(not(feature = "client"))]
fn render_movie(
    _setup: impl FnOnce(&mut TickLoop) -> Result<(), String>,
    _content: &ContentRoot,
    _threads: usize,
    _job: &Path,
) -> Result<(), String> {
    Err("this program is a server build: it has no renderer".to_owned())
}

/// Names the file Helio keeps what the driver compiled in, so the next start
/// does not compile it again: the player's cache folder for a packaged game,
/// the project's `.pulsar/cache` when run from the project. A launcher that
/// named one (`PULSAR_PIPELINE_CACHE`) keeps it.
#[cfg(all(feature = "client", not(target_arch = "wasm32")))]
fn keep_pipeline_cache(content: &ContentRoot) {
    if std::env::var_os("PULSAR_PIPELINE_CACHE").is_some() {
        return;
    }
    // No home folder: the driver's cache is not kept.
    let Some(folder) = crate::save::store::cache_folder(content) else {
        return;
    };
    std::env::set_var("PULSAR_PIPELINE_CACHE", folder.join("pipeline_cache.bin"));
}

/// This build has no window to open.
#[cfg(not(feature = "client"))]
fn run_windowed(
    _setup: impl FnOnce(&mut TickLoop) -> Result<(), String>,
    _content: ContentRoot,
    _threads: usize,
    _net: (Option<NetLaunch>, Option<String>),
    _play_level: Option<(String, PathBuf)>,
) -> Result<Option<HeadlessReport>, String> {
    Err("this program is a server build: it has no window or renderer".to_owned())
}

/// Start what the plugins do around the whole game, which reads the project's
/// settings. `None`: the game is started elsewhere.
#[cfg(feature = "client")]
fn start_process_hooks(
    content: &ContentRoot,
) -> Option<engine_backend::scene::game_process::GameProcessHooks> {
    if let Err(error) = load_settings(content) {
        tracing::error!("{error}");
    }
    // A plugin may write the saves folder, after which none would be brought over.
    crate::save::earlier::bring_over(content);
    let saves = crate::save::SaveStore::of_content(content);
    let game = engine_backend::scene::game_process::GameProcess {
        saves: saves.dir(),
        packaged: content.is_packaged(),
    };
    engine_backend::scene::game_process::GameProcessHooks::start(&game)
}

/// Open the game's window and run it until the window closes.
#[cfg(feature = "client")]
fn run_windowed(
    setup: impl FnOnce(&mut TickLoop) -> Result<(), String>,
    content: ContentRoot,
    threads: usize,
    (net, service): (Option<NetLaunch>, Option<String>),
    play_level: Option<(String, PathBuf)>,
) -> Result<Option<HeadlessReport>, String> {
    // Dropped last: what the plugins started for the whole game outlives it.
    let Some(_hooks) = start_process_hooks(&content) else {
        return Ok(None);
    };
    let mut game = TickLoop::new(TickMode::default(), threads);
    #[cfg(not(target_arch = "wasm32"))]
    game.control().quit_on_stop_signals();
    setup(&mut game).map_err(|e| format!("Level setup failed: {e}"))?;
    if let Some(net) = net {
        game.set_net_launch(net);
    }
    if let Some(service) = service {
        game.set_session_service(service);
    }
    if let Some((name, file)) = play_level {
        game.start_from_level(name, file);
    }
    let settings = content.settings();
    let window = crate::window::WindowDescriptor {
        title: settings.window_title(&game_name()),
        width: settings.window.width,
        height: settings.window.height,
        fullscreen: settings.window.fullscreen,
        editor_mode: false,
    };
    let event_loop = winit::event_loop::EventLoop::with_user_event()
        .build()
        .map_err(|e| format!("Failed to create the event loop: {e}"))?;
    game.run_with_content(event_loop, window, content);
    Ok(None)
}

/// The simulation step of a headless run.
pub const HEADLESS_STEP: Duration = Duration::from_micros(16_667);

pub(crate) fn game_name() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "Pulsar Game".into())
}

/// One script instance at the end of a headless run.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct InstanceReport {
    pub id: String,
    pub class: String,
    /// Its scalar variables (bool, int, float, string), by name.
    pub variables: BTreeMap<String, serde_json::Value>,
}

/// What a headless run did.
#[derive(Clone, Debug, Default, Serialize)]
pub struct HeadlessReport {
    /// The content root, and whether it is packaged / from a pak.
    pub content: String,
    pub packaged: bool,
    pub pak: bool,
    pub profile: String,
    /// The first level loaded, content-relative (`None`: no level).
    pub level: Option<String>,
    /// The level in the world at the end, content-relative.
    pub final_level: Option<String>,
    /// Every level that finished loading, in order.
    pub levels_loaded: Vec<String>,
    /// The game asked to quit (the run ends there).
    pub quit: bool,
    pub frames: u64,
    pub scripts: ScriptStats,
    /// Every script instance alive after the last frame.
    pub instances: Vec<InstanceReport>,
    /// Script errors, link errors and dropped calls.
    pub problems: Vec<pulsar_events::ScriptProblem>,
    /// What the plugins report about the world after the last frame, by
    /// key (`ContentReportRegistration`: the meshes' `meshes`, how many
    /// mesh components and how many bound).
    pub world: BTreeMap<String, serde_json::Value>,
}

impl HeadlessReport {
    /// No script or load errors.
    pub fn ok(&self) -> bool {
        self.problems.is_empty() && self.scripts.script_errors == 0 && self.scripts.load_errors == 0
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"))
    }

    /// The instance of class `class`, if exactly one exists.
    pub fn instance_of(&self, class: &str) -> Option<&InstanceReport> {
        let mut found = self.instances.iter().filter(|i| i.class == class);
        let first = found.next()?;
        found.next().is_none().then_some(first)
    }
}

/// Load the startup level into `game`'s world and run `frames` ticks with
/// no window or renderer, then end every script (`end_play`). The same
/// [`TickLoop::tick_once`] the windowed game's tick thread runs.
pub fn run_headless(
    game: &mut TickLoop,
    content: &ContentRoot,
    frames: u64,
) -> Result<HeadlessReport, String> {
    run_headless_with(game, content, frames, HeadlessHooks::default())
}

/// Hooks of a headless run, for tests and tools that watch it: the same run,
/// observed.
#[derive(Default)]
pub struct HeadlessHooks<'a> {
    /// Once the level is loaded and no tick has run yet (subscribe to the
    /// level's entities here).
    pub after_load: Option<Box<dyn FnOnce(&mut TickLoop) + 'a>>,
    /// After every tick, with its index.
    pub after_tick: Option<Box<dyn FnMut(&mut TickLoop, u64) + 'a>>,
}

/// [`run_headless`] with [`HeadlessHooks`].
pub fn run_headless_with(
    game: &mut TickLoop,
    content: &ContentRoot,
    frames: u64,
    mut hooks: HeadlessHooks<'_>,
) -> Result<HeadlessReport, String> {
    prepare_engine(content)?;
    // No window, no renderer: a headless session, whatever built the loop.
    game.set_session_kind(pulsar_world_registry::SessionKind::Headless);
    // Levels load whole inside the tick that asks for them, so a run does the
    // same whatever the machine.
    game.set_blocking_level_loads(true);
    let control = game.control();
    let mut levels_loaded = Vec::new();
    let mut take_loaded = |control: &crate::game_control::GameControl| {
        for event in control.take_level_events() {
            if let crate::game_control::LevelEvent::Loaded { level, .. } = event {
                levels_loaded.push(level);
            }
        }
    };
    game.collect_script_problems(true);
    load_player_graphics(game, content);
    let level = start_game(game, content);
    // The first level is in the world before the first tick.
    game.process_level_requests()?;
    take_loaded(&control);
    if let Some(after_load) = hooks.after_load.take() {
        after_load(game);
    }
    let mut ran = 0;
    for index in 0..frames {
        if control.quit_requested() {
            tracing::info!(frame = index, "The game quit");
            break;
        }
        game.tick_once();
        step_scene(game);
        ran += 1;
        // A networked run is paced: the other side lives in real time.
        if game.net_role() != crate::net::NetRole::Standalone {
            std::thread::sleep(HEADLESS_STEP);
        }
        take_loaded(&control);
        if let Some(after_tick) = hooks.after_tick.as_mut() {
            after_tick(game, index);
        }
    }
    Ok(finish_run(game, content, level, levels_loaded, ran))
}

/// Advance what plugins added to the scene (a voxel terrain's solids), which a
/// game's renderer does before it draws.
pub(crate) fn step_scene(game: &TickLoop) {
    profiling::profile_scope!("Game::step_scene");
    engine_backend::scene::step_subsystems(&mut game.scene_store.write_traced());
}

/// End the session and say what it did: `frames` ticks from `level` on, with
/// `levels_loaded` in order.
pub(crate) fn finish_run(
    game: &mut TickLoop,
    content: &ContentRoot,
    level: Option<String>,
    levels_loaded: Vec<String>,
    frames: u64,
) -> HeadlessReport {
    let settings = content.settings();
    let mut report = HeadlessReport {
        content: content.root().display().to_string(),
        packaged: content.is_packaged(),
        pak: content.pak().is_some(),
        profile: settings.profile.as_str().to_owned(),
        level,
        final_level: game.current_level().map(str::to_owned),
        levels_loaded,
        quit: game.control().quit_requested(),
        frames,
        scripts: game.script_stats().clone(),
        instances: Vec::new(),
        problems: game.take_script_problems(),
        world: engine_backend::scene::game_hooks::content_reports(
            &game.scene_store.read_traced().world,
        ),
    };
    if let Some(driver) = &game.scripts {
        let driver = driver
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let runtime = driver.runtime();
        for id in runtime.instance_ids() {
            let class = runtime.class_of(id).unwrap_or_default().to_owned();
            let variables = runtime
                .class_variables(&class)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(name, _)| {
                    let value = match runtime.variable(id, &name)? {
                        pulsar_script_vm::Value::Bool(b) => serde_json::json!(b),
                        pulsar_script_vm::Value::Int(i) => serde_json::json!(i),
                        pulsar_script_vm::Value::Float(f) => serde_json::json!(f),
                        pulsar_script_vm::Value::Str(s) => serde_json::json!(s.to_string()),
                        _ => return None,
                    };
                    Some((name, value))
                })
                .collect();
            report.instances.push(InstanceReport {
                id: id.clone(),
                class,
                variables,
            });
        }
    }
    // Components end first, while the world is alive, then scripts.
    game.end_session();
    report.problems.extend(game.take_script_problems());
    tracing::info!(
        frames,
        started = report.scripts.started,
        spawned = report.scripts.spawned,
        problems = report.problems.len(),
        "Headless run finished"
    );
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_of_a_play_is_named_on_the_command_line() {
        let options = LaunchOptions::from_args([
            "--play-level",
            "/p/target/pie/play.level",
            "--play-level-name=scenes/a.level",
        ])
        .unwrap();
        assert_eq!(
            options.play_level.as_deref(),
            Some(std::path::Path::new("/p/target/pie/play.level"))
        );
        assert_eq!(options.play_level_name.as_deref(), Some("scenes/a.level"));
    }

    #[test]
    fn a_password_on_the_command_line_wins_over_the_environment() {
        let password = |args: &[&str], environment: Option<&str>| {
            let args = args.iter().copied().chain(["--listen"]);
            let options = LaunchOptions::from_args_with(args, environment.map(str::to_owned));
            match options.unwrap().net {
                Some(NetLaunch::Listen { password, .. }) => password,
                other => panic!("not a listen server: {other:?}"),
            }
        };
        assert_eq!(password(&[], Some("env")).as_deref(), Some("env"));
        assert_eq!(
            password(&["--password=arg"], Some("env")).as_deref(),
            Some("arg")
        );
        assert_eq!(password(&[], Some("")), None);
    }

    #[test]
    fn content_named_on_the_command_line_is_the_content_used() {
        let _content = crate::CONTENT_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = pulsar_content::current();
        let dir = tempfile::tempdir().unwrap();
        let options = LaunchOptions {
            content: Some(dir.path().to_path_buf()),
            ..Default::default()
        };
        assert_eq!(install_content(&options).unwrap().root(), dir.path());
        let options = LaunchOptions {
            content: Some(dir.path().join("gone")),
            ..Default::default()
        };
        assert!(install_content(&options)
            .unwrap_err()
            .starts_with("--content"));
        pulsar_content::set_current(before);
    }

    #[test]
    fn a_projects_saved_settings_are_loaded() {
        use engine_state::settings::{NamespaceSchema, SchemaEntry};

        let config = engine_state::settings::global_config();
        let schema = NamespaceSchema::new("Test", "A setting of this test")
            .setting("greeting", SchemaEntry::new("Text", "default"));
        let _ = config.register("project", "test_saved_load", schema);
        let project = tempfile::tempdir().unwrap();
        let folder = project.path().join(".pulsar").join("project");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("test_saved_load.toml"),
            "greeting = \"saved\"\n",
        )
        .unwrap();

        load_project_settings(project.path());

        assert_eq!(
            config
                .get("project", "test_saved_load", "greeting")
                .unwrap(),
            "saved".into()
        );
    }

    /// The engine's default level, then what the project chose, then what
    /// the launch names (`--play-level`): each wins over the ones before it.
    #[test]
    fn the_launch_wins_over_the_project_and_the_project_over_the_engine() {
        pulsar_settings::register_all_settings(engine_state::settings::global_config());
        let project = tempfile::tempdir().unwrap();
        let write = |file: &str, text: &str| {
            let path = project.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        for level in ["default", "chosen", "launched"] {
            write(&format!("scenes/{level}.level"), "{}");
        }
        let starts = |launched: Option<&str>| {
            let content = ContentRoot::project(project.path());
            let mut game = TickLoop::new(TickMode::default(), 1);
            if let Some(level) = launched {
                game.start_from_level(level, project.path().join(level));
            }
            start_game(&mut game, &content)
        };

        assert_eq!(starts(None).as_deref(), Some("scenes/default.level"));
        write(
            "Pulsar/project.json",
            r#"{ "startup_level": "scenes/chosen.level" }"#,
        );
        assert_eq!(starts(None).as_deref(), Some("scenes/chosen.level"));
        assert_eq!(
            starts(Some("scenes/launched.level")).as_deref(),
            Some("scenes/launched.level")
        );
    }

    #[test]
    fn launch_options_parse() {
        assert_eq!(
            LaunchOptions::from_args(Vec::<String>::new()).unwrap(),
            LaunchOptions::default()
        );
        let options =
            LaunchOptions::from_args(["--headless", "--frames", "5", "--content=/x"]).unwrap();
        assert!(options.headless);
        assert_eq!(options.frames, Some(5));
        assert_eq!(options.content.as_deref(), Some(std::path::Path::new("/x")));
        assert!(
            LaunchOptions::from_args(["--pulsar-profile"])
                .unwrap()
                .profile
        );
        assert!(!LaunchOptions::from_args(["--headless"]).unwrap().profile);
        assert_eq!(
            LaunchOptions::from_args(["--render-movie", "job.json"])
                .unwrap()
                .render_movie,
            Some(PathBuf::from("job.json"))
        );
        let options = ["--connect=7KQ2-M9XD", "--session-service", "relay"];
        let options = LaunchOptions::from_args(options).unwrap();
        assert_eq!(options.session_service.as_deref(), Some("relay"));
        assert!(LaunchOptions::from_args(["--frames"]).is_err());
        assert!(LaunchOptions::from_args(["--frames", "many"]).is_err());
        assert!(LaunchOptions::from_args(["--bogus"]).is_err());
        assert_eq!(
            LaunchOptions::from_args(["--export-natives", "/n.json"])
                .unwrap()
                .export_natives,
            Some(PathBuf::from("/n.json"))
        );
    }
}
