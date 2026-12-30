//! A game session in a window: the tick loop handed to the winit event loop.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::TickLoop;
use crate::window::{WindowBridge, WindowCommand, WindowDescriptor, WindowHandle, WindowManager};

impl TickLoop {
    /// Start a windowed game session with Helio rendering.
    ///
    /// Opens `primary_window` **before** the ECS tick thread starts, so
    /// `begin_play` is guaranteed to fire after the window's GPU context
    /// exists.  Additional windows can be opened at any time via
    /// [`WindowManager::open`][crate::window::WindowManager::open].
    ///
    /// **Must be called from `main()`** — winit requires the event loop on the
    /// main thread on macOS (and most other platforms).
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// fn main() {
    ///     let event_loop = winit::event_loop::EventLoop::with_user_event()
    ///         .build()
    ///         .unwrap();
    ///
    ///     let mut game = TickLoop::new(TickMode::default(), threads);
    ///     game::setup(&mut game).unwrap();
    ///
    ///     game.run_with_windows(event_loop, WindowDescriptor {
    ///         title: "My Game".into(),
    ///         width: 1280,
    ///         height: 720,
    ///         editor_mode: false,
    ///     });
    /// }
    /// ```
    /// `project_root` is the project directory (loose dev files). Prefer
    /// [`run_with_content`](Self::run_with_content), which also serves
    /// packaged content; [`crate::standalone::run`] picks the content for
    /// you.
    pub fn run_with_windows(
        self,
        event_loop: winit::event_loop::EventLoop<WindowCommand>,
        primary_window: WindowDescriptor,
        project_root: std::path::PathBuf,
    ) {
        let content = match pulsar_content::current() {
            Some(content) if content.root() == project_root => content,
            _ => {
                let content = pulsar_content::ContentRoot::project(project_root);
                content.install();
                content
            }
        };
        self.run_with_content(event_loop, primary_window, content);
    }

    /// Start a windowed game session on `content` (a project, or a
    /// packaged game's `Content/`): starts the game instance and asks for the
    /// startup level ([`crate::standalone::start_game`]), opens
    /// `primary_window` and starts the tick thread, which loads the level.
    /// See [`run_with_windows`](Self::run_with_windows).
    pub fn run_with_content(
        self,
        event_loop: winit::event_loop::EventLoop<WindowCommand>,
        primary_window: WindowDescriptor,
        content: pulsar_content::ContentRoot,
    ) {
        let (mut app, running_flag) = self.into_app(
            event_loop.create_proxy(),
            event_loop.owned_display_handle(),
            primary_window,
            content,
        );

        // Main thread: drive the winit event loop (required on macOS).
        event_loop
            .run_app(&mut app)
            .expect("Winit event loop error");

        // The event loop has exited (all windows closed) — stop the ECS thread.
        running_flag.store(false, Ordering::SeqCst);
        // The tick thread ends the session (components, scripts, the physics
        // thread) on its way out: wait for it before the process may exit.
        app.join_ecs_thread(&running_flag);
    }

    /// The windowed session of [`run_with_content`](Self::run_with_content),
    /// ready for an event loop whose proxy and display these are, and the flag
    /// that stops its tick thread.
    pub(crate) fn into_app(
        mut self,
        proxy: winit::event_loop::EventLoopProxy<WindowCommand>,
        display: winit::event_loop::OwnedDisplayHandle,
        primary_window: WindowDescriptor,
        content: pulsar_content::ContentRoot,
    ) -> (crate::windowed_app::PulsarApp, Arc<AtomicBool>) {
        use crate::windowed_app::PulsarApp;

        let (bridge, primary_handle) = self.prepare_session(proxy, &content);
        // The startup level waits for the window's render pipeline.
        self.control.will_tell_picture();
        let initial_windows = vec![(primary_handle, primary_window)];

        // Capture running_flag so the app can stop the ECS after exit.
        let running_flag = Arc::clone(&self.running_flag);

        // PulsarApp owns the TickLoop; it spawns the ECS thread in `resumed()`
        // *after* all initial windows are open. The renderer shares THIS
        // loop's scene store (cloned handle) -- one world for gameplay and
        // rendering.
        let app = PulsarApp::new(bridge, self, initial_windows, content, display);
        (app, running_flag)
    }

    /// What every host that draws the game does before its tick thread starts:
    /// gives game code a window manager, prepares the engine on `content`,
    /// starts the game instance and asks for the startup level. Returns the
    /// bridge gameplay pushes cameras to, and the handle of the host's primary
    /// view.
    pub(crate) fn prepare_session(
        &mut self,
        proxy: winit::event_loop::EventLoopProxy<WindowCommand>,
        content: &pulsar_content::ContentRoot,
    ) -> (Arc<WindowBridge>, WindowHandle) {
        self.render_loop_pumps_assets = true;
        self.set_loading_screen(content.settings().shows_loading_screen());

        // Build the bridge using the event loop proxy so the ECS thread can
        // send window commands without polling.
        let bridge = Arc::new(WindowBridge::new(proxy));

        // Inject the WindowManager so game code can reach it.
        let wm = Arc::new(WindowManager::new(Arc::clone(&bridge)));
        self.window_manager = Some(Arc::clone(&wm));

        // Pre-allocate a handle for the primary window so the game's setup can
        // record it before the level starts (e.g. store it in an actor).
        let primary_handle = WindowHandle::next();

        // Settings schemas, the global EngineContext (component hydration
        // and runtime behaviours may read it) and the asset root, all
        // before any scene loading.
        tracing::info!(root = %content.root().display(), packaged = content.is_packaged(), "Loading game content");
        if let Err(error) = crate::standalone::prepare_engine(content) {
            tracing::error!("{error}");
        }
        // What the player chose last time, over the project's settings.
        crate::standalone::load_player_graphics(self, content);
        // The game instance first, then the startup level is asked for; the
        // tick thread loads it. The windows' renderers take its pipeline (or,
        // with no level, the fallback) when they are made.
        crate::standalone::start_game(self, content);
        crate::level_pipeline::select_requested_level_pipeline(self, content);
        (bridge, primary_handle)
    }
}
