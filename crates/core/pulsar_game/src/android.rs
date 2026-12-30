//! A generated game on Android: what its `android_main` calls.
//!
//! The game is a library the system's `NativeActivity` loads. Its content is
//! either inside the app's package, as a bundle it unpacks into its own
//! storage on first start ([`pulsar_content::bundle`]), or a `Content/` folder
//! put in the app's external files folder before it is started.
//!
//! Unpacking can take minutes, and Android's interface thread waits for the
//! game to take its events: it runs on a thread of its own while the event
//! loop already runs. The game is set up and its windows open once it is done,
//! since its setup reads the content.
//!
//! A headset build ([`run_headset`]) opens no window: the same loop pumps the
//! activity's events and draws the game into the headset
//! ([`crate::headset`]).
//!
//! The game ends by returning from `android_main`, which finishes the
//! activity. Ending the process instead would have the system start the
//! activity again, over and over for a game that fails to start.

use std::ffi::{c_char, c_int, CString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use engine_fs::virtual_fs;
use pulsar_content::bundle::{BundleIndex, BUNDLE_INDEX_FILE};
use pulsar_content::{device_log, ContentRoot, CONTENT_DIR_NAME};
use pulsar_core::TickMode;
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::platform::android::activity::ndk::asset::Asset;
use winit::platform::android::EventLoopBuilderExtAndroid as _;
use winit::window::WindowId;

pub use winit::platform::android::activity::AndroidApp;

use crate::headset::{HeadsetGame, Turn};
use crate::standalone::ContentKey;
use crate::tick::TickLoop;
use crate::window::{WindowCommand, WindowDescriptor};
use crate::windowed_app::PulsarApp;

/// How often the event loop looks whether the content is ready.
const LOADING_POLL: Duration = Duration::from_millis(100);
/// How often a headset game looks for its session while it has none.
const HEADSET_POLL: Duration = Duration::from_millis(20);
/// Where the packaged assets are unpacked, in the app's storage.
const ASSET_CACHE_DIR: &str = "asset-cache";

type Setup = Box<dyn FnOnce(&mut TickLoop) -> Result<(), String>>;

/// Run the game in `app`'s activity, in a window, until it ends or fails.
pub fn run(
    app: AndroidApp,
    key: ContentKey,
    setup: impl FnOnce(&mut TickLoop) -> Result<(), String> + 'static,
) {
    run_in(Host::Window, app, key, Box::new(setup));
}

/// Run the game in the headset of a standalone headset, until it ends or
/// fails. The app's package needs the headset's OpenXR loader
/// (`libopenxr_loader.so`) and the manifest of an immersive app.
pub fn run_headset(
    app: AndroidApp,
    key: ContentKey,
    setup: impl FnOnce(&mut TickLoop) -> Result<(), String> + 'static,
) {
    run_in(Host::Headset, app, key, Box::new(setup));
}

/// What the game is drawn into.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Host {
    Window,
    Headset,
}

fn run_in(host: Host, app: AndroidApp, key: ContentKey, setup: Setup) {
    // A process runs one game once: an activity opened again in a process that
    // already ran it needs a new process, which the system makes for it.
    static RAN: AtomicBool = AtomicBool::new(false);
    if RAN.swap(true, Ordering::SeqCst) {
        std::process::exit(0);
    }
    start_logging();
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_game(host, app, key, setup)
    }));
    match ran {
        Ok(Ok(())) => tracing::info!("{}", device_log::ENDED),
        Ok(Err(error)) => tracing::error!("{} {error}", device_log::FAILED),
        Err(_) => tracing::error!("{} it panicked", device_log::FAILED),
    }
}

/// Point `ndk_context` at the activity: the activity glue fills it in with the
/// application object. OpenXR creates no instance for that, and it cannot ask
/// the player for anything, such as their microphone. Called before any thread
/// of the game exists.
fn use_activity_context(app: &AndroidApp) {
    // SAFETY: both pointers are the running activity's own, alive as long as
    // `android_main` runs, and the context the glue set is released first, as
    // `ndk_context` requires. Nothing reads it meanwhile.
    unsafe {
        ndk_context::release_android_context();
        ndk_context::initialize_android_context(app.vm_as_ptr(), app.activity_as_ptr());
    }
}

fn run_game(host: Host, app: AndroidApp, key: ContentKey, setup: Setup) -> Result<(), String> {
    let data = app
        .internal_data_path()
        .ok_or("the app has no storage of its own")?;
    set_environment(&data)?;
    crate::standalone::install_content_key(key);
    if host == Host::Headset {
        crate::standalone::set_standalone_headset();
    }
    crate::standalone::own_compute_pool();
    use_activity_context(&app);

    let event_loop: EventLoop<WindowCommand> = EventLoop::with_user_event()
        .with_android_app(app.clone())
        .build()
        .map_err(|error| format!("Failed to create the event loop: {error}"))?;
    let (loaded_tx, loaded) = mpsc::channel();
    editor_task_queue::spawn_thread(
        editor_task_queue::ThreadSpec::new("game-content", editor_task_queue::ThreadRole::Service)
            .owner("pulsar_game"),
        move || {
            // Say what stopped the loading: a receiver only learns that the
            // thread is gone.
            tracing::info!("Looking for the game content");
            let loaded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                load_content(&app, &data)
            }))
            .unwrap_or_else(|panic| {
                Err(format!("loading the content panicked: {}", reason(&*panic)))
            });
            let _ = loaded_tx.send(loaded);
        },
    )
    .map_err(|error| format!("Failed to start the content thread: {error}"))?;

    let mut startup = Startup {
        host,
        proxy: event_loop.create_proxy(),
        display: Some(event_loop.owned_display_handle()),
        setup: Some(setup),
        loaded,
        resumed: false,
        app: None,
        headset: None,
        failure: None,
    };
    event_loop
        .run_app(&mut startup)
        .map_err(|error| format!("Event loop: {error}"))?;
    if let Some((mut app, running)) = startup.app.take() {
        running.store(false, std::sync::atomic::Ordering::SeqCst);
        app.join_ecs_thread(&running);
    }
    if let Some(headset) = startup.headset.take() {
        headset.finish();
    }
    startup.failure.map_or(Ok(()), Err)
}

/// What a panic said.
fn reason(panic: &(dyn std::any::Any + Send)) -> &str {
    panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("it did not say why")
}

/// Point what looks for a home, a temporary folder or an unpacking cache at
/// the app's storage: Android gives a process none of them.
fn set_environment(data: &Path) -> Result<(), String> {
    let temporary = data.join("tmp");
    virtual_fs::create_dir_all(&temporary)
        .map_err(|error| format!("{}: {error}", temporary.display()))?;
    // Set before the game starts any thread of its own.
    std::env::set_var("HOME", data);
    std::env::set_var("TMPDIR", &temporary);
    std::env::set_var(
        pulsar_content::root::ASSET_CACHE_ENV,
        data.join(ASSET_CACHE_DIR),
    );
    std::env::set_var("HELIO_SHADER_HOT_RELOAD", "0");
    Ok(())
}

/// Find the game's content, unpacking the package's bundle and the assets the
/// file-based loaders need.
fn load_content(app: &AndroidApp, data: &Path) -> Result<ContentRoot, String> {
    let folder = match bundle(app)? {
        Some(index) => unpack(app, data, &index)?,
        None => app
            .external_data_path()
            .ok_or("the app has no external files folder")?
            .join(CONTENT_DIR_NAME),
    };
    tracing::info!(folder = %folder.display(), "Opening the game content");
    let content = ContentRoot::packaged(&folder)
        .map_err(|error| format!("No game content in {}: {error}", folder.display()))?;
    content.install();
    // The cache is the app's own: what earlier builds unpacked is dead weight.
    content
        .remove_other_assets(&data.join(ASSET_CACHE_DIR))
        .map_err(|error| format!("Cannot remove earlier assets: {error}"))?;
    content
        .asset_root()
        .map_err(|error| format!("Cannot prepare the assets: {error}"))?;
    Ok(content)
}

fn open_asset(app: &AndroidApp, name: &str) -> io::Result<Asset> {
    let c_name = CString::new(name).map_err(io::Error::other)?;
    app.asset_manager()
        .open(&c_name)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, name.to_owned()))
}

/// The index of the content inside the package, when it carries content.
fn bundle(app: &AndroidApp) -> Result<Option<BundleIndex>, String> {
    let Ok(mut asset) = open_asset(app, BUNDLE_INDEX_FILE) else {
        return Ok(None);
    };
    serde_json::from_reader(&mut asset)
        .map(Some)
        .map_err(|error| format!("{BUNDLE_INDEX_FILE}: {error}"))
}

fn unpack(app: &AndroidApp, data: &Path, index: &BundleIndex) -> Result<PathBuf, String> {
    let storage = data.join("content");
    let total = index.total_size().max(1);
    let started = Instant::now();
    let mut reported = 0;
    let content = index
        .unpack(
            &storage,
            |path| {
                let asset = open_asset(app, &format!("{CONTENT_DIR_NAME}/{path}"))?;
                Ok(Box::new(asset))
            },
            |written| {
                let tenth = written * 10 / total;
                if tenth > reported {
                    reported = tenth;
                    tracing::info!("Unpacking content: {}0%", tenth);
                }
            },
        )
        .map_err(|error| format!("Cannot unpack the content: {error}"))?;
    tracing::info!(
        bytes = total,
        seconds = started.elapsed().as_secs(),
        "Content is ready"
    );
    Ok(content)
}

/// The event loop's handler: waits for the content, then is the game's.
struct Startup {
    host: Host,
    proxy: EventLoopProxy<WindowCommand>,
    display: Option<winit::event_loop::OwnedDisplayHandle>,
    /// The game's setup, until the game is started.
    setup: Option<Setup>,
    loaded: mpsc::Receiver<Result<ContentRoot, String>>,
    /// The activity has a window to draw in.
    resumed: bool,
    app: Option<(PulsarApp, std::sync::Arc<std::sync::atomic::AtomicBool>)>,
    /// The game in a headset build.
    headset: Option<HeadsetGame>,
    failure: Option<String>,
}

impl Startup {
    /// Start the game when the content is ready and there is a window.
    fn start_when_ready(&mut self, event_loop: &ActiveEventLoop) {
        // The loop calls on after being told to exit.
        if !self.resumed || self.setup.is_none() || self.failure.is_some() {
            return;
        }
        let content = match self.loaded.try_recv() {
            Ok(Ok(content)) => content,
            Err(mpsc::TryRecvError::Empty) => {
                event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + LOADING_POLL));
                return;
            }
            Ok(Err(error)) => return self.fail(event_loop, error),
            Err(mpsc::TryRecvError::Disconnected) => {
                return self.fail(event_loop, "loading the content stopped".to_owned())
            }
        };
        let (Some(setup), Some(display)) = (self.setup.take(), self.display.take()) else {
            return;
        };
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
        let mut game = TickLoop::new(TickMode::default(), threads);
        if let Err(error) = setup(&mut game) {
            return self.fail(event_loop, format!("Level setup failed: {error}"));
        }
        let settings = content.settings();
        let title = settings.window_title(env!("CARGO_PKG_NAME"));
        if self.host == Host::Headset {
            match HeadsetGame::start(game, self.proxy.clone(), content, &title) {
                Ok(headset) => self.headset = Some(headset),
                Err(error) => self.fail(event_loop, format!("The headset: {error:#}")),
            }
            return;
        }
        let window = WindowDescriptor {
            title,
            width: settings.window.width,
            height: settings.window.height,
            fullscreen: true,
            editor_mode: false,
        };
        let (mut app, running) = game.into_app(self.proxy.clone(), display, window, content);
        app.resumed(event_loop);
        self.app = Some((app, running));
    }

    /// Draw the next headset frame, or wait for the session.
    fn headset_turn(&mut self, event_loop: &ActiveEventLoop) {
        let Some(headset) = &mut self.headset else {
            return;
        };
        if self.failure.is_some() {
            return;
        }
        match headset.turn() {
            Ok(Turn::Frame) => event_loop.set_control_flow(ControlFlow::Poll),
            Ok(Turn::Wait) => {
                event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + HEADSET_POLL))
            }
            Ok(Turn::Over) => event_loop.exit(),
            Err(error) => self.fail(event_loop, format!("The headset: {error:#}")),
        }
    }

    fn fail(&mut self, event_loop: &ActiveEventLoop, error: String) {
        // The first failure is the cause; what follows from it is not.
        self.failure.get_or_insert(error);
        event_loop.exit();
    }
}

impl ApplicationHandler<WindowCommand> for Startup {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.resumed = true;
        if let Some(headset) = &mut self.headset {
            headset.set_paused(false);
            return;
        }
        match &mut self.app {
            Some((app, _)) => app.resumed(event_loop),
            None => self.start_when_ready(event_loop),
        }
    }

    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.resumed = false;
        if let Some((app, _)) = &mut self.app {
            app.suspended(event_loop);
        }
        if let Some(headset) = &mut self.headset {
            headset.set_paused(true);
        }
    }

    fn memory_warning(&mut self, event_loop: &ActiveEventLoop) {
        if let Some((app, _)) = &mut self.app {
            app.memory_warning(event_loop);
        }
        if let Some(headset) = &mut self.headset {
            headset.memory_warning();
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: WindowCommand) {
        if let Some((app, _)) = &mut self.app {
            app.user_event(event_loop, event);
        }
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        if let Some((app, _)) = &mut self.app {
            app.device_event(event_loop, id, event);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if let Some((app, _)) = &mut self.app {
            app.window_event(event_loop, id, event);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.headset.is_some() {
            return self.headset_turn(event_loop);
        }
        match &mut self.app {
            Some((app, _)) => app.about_to_wait(event_loop),
            None => self.start_when_ready(event_loop),
        }
    }
}

#[link(name = "log")]
extern "C" {
    fn __android_log_write(priority: c_int, tag: *const c_char, text: *const c_char) -> c_int;
}

/// A line of the engine's log, written to Android's.
#[derive(Default)]
struct Logcat(Vec<u8>);

impl io::Write for Logcat {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Logcat {
    fn drop(&mut self) {
        const INFO: c_int = 4;
        const ERROR: c_int = 6;
        let priority = if self.0.windows(5).any(|word| word == b"ERROR") {
            ERROR
        } else {
            INFO
        };
        self.0.retain(|&byte| byte != 0);
        let (Ok(tag), Ok(text)) = (
            CString::new(device_log::TAG),
            CString::new(std::mem::take(&mut self.0)),
        ) else {
            return;
        };
        // SAFETY: both are NUL-terminated strings that outlive the call.
        unsafe { __android_log_write(priority, tag.as_ptr(), text.as_ptr()) };
    }
}

/// Send the engine's log and panics to `adb logcat`; a process's output goes
/// nowhere on Android.
fn start_logging() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("info,psgc=warn")
        .with_ansi(false)
        .without_time()
        .with_writer(Logcat::default)
        .try_init();
    std::panic::set_hook(Box::new(|panic| tracing::error!("{panic}")));
}
