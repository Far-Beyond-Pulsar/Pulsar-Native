//! Main-thread winit `ApplicationHandler` that owns all game windows and their
//! GPU + Helio render state.
//!
//! You never construct this directly.  Call
//! [`TickLoop::run_with_windows`][crate::TickLoop::run_with_windows] — it
//! creates the `PulsarApp`, spawns the ECS tick thread, and hands the main
//! thread to the winit event loop.

use crate::clock::Instant;
use engine_backend::scene::lock::SceneLockExt as _;
use std::collections::HashMap;
use std::sync::Arc;

use winit::{
    application::ApplicationHandler,
    event::{DeviceEvent, DeviceId, ElementState, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow},
    window::{CursorGrabMode, Window, WindowId},
};

use engine_backend::subsystems::render::{
    DeviceOwner, PipelineBuildMode, SceneRenderer, SceneRendererOptions,
};

use crate::camera_selection::{camera_for_frame_turned, view_target_drives_camera};
use crate::frame_turn::FrameTurn;
use crate::freecam::FreeCam;
use crate::game_control::{GameControl, InputMode, LevelEvent};
use crate::touch::{TouchInput, Touches};
use crate::window::{RenderCamera, WindowBridge, WindowCommand, WindowDescriptor, WindowHandle};

mod display_output;
mod gpu;
mod gpu_work;
mod held_input;
mod recovery;
mod window_options;

use display_output::{SurfaceMode, WindowOutput};
use gpu::GpuContext;
use gpu_work::GpuWork;
use held_input::HeldInput;

// ── Per-window GPU state ──────────────────────────────────────────────────────

struct GameWindow {
    handle: WindowHandle,
    window: Arc<Window>,
    /// `None` while the app is in the background and the system has taken the
    /// window's native surface away (Android, iOS).
    surface: Option<wgpu::Surface<'static>>,
    /// The last try to make the surface again failed (logged once).
    surface_failed: bool,
    surface_config: wgpu::SurfaceConfiguration,
    device: Arc<wgpu::Device>,
    /// wgpu 30 moved `SurfaceTexture::present()` to `Queue::present()`.
    queue: Arc<wgpu::Queue>,
    /// The scene's renderer, as the editor viewport builds it.
    renderer: SceneRenderer,
    /// When the last frame was drawn, for a dilated animation clock.
    drawn_at: Option<Instant>,
    /// Where the scene is drawn: the swapchain image is acquired only after the
    /// frame is recorded and submitted (see [`GameWindow::render`]), so the
    /// scene goes to a texture of its own and is copied to the image, or on an
    /// HDR display encoded into it.
    scene_target: SceneTarget,
    /// What the display is sent: SDR or HDR.
    output: WindowOutput,
    /// The renderer as an engine runtime the window's event loop drives: listed
    /// with its frame time, and a paused one draws nothing.
    runtime: Arc<engine_backend::services::render_runtimes::DrivenRuntime>,
    /// Built-in free-look camera — active when no ECS camera has been set.
    freecam: FreeCam,
    /// Whether the OS says this window has input focus.
    focused: bool,
    /// The deadlines of a capped frame rate (`PulsarApp::frame_interval`).
    cap: crate::host_pacing::StepPacer,
    /// The refresh interval of the display the window is on.
    refresh: crate::host_pacing::DisplayRefresh,
    /// Earliest time the next frame may be requested. Holds back windows that
    /// cannot present (occluded, minimised) and, with several game copies
    /// running, the ones nobody is looking at.
    next_redraw: Instant,
    /// The game's vsync choice its surface is configured for; `None` while that
    /// is the project's present mode.
    vsync: Option<bool>,
    /// Built with the editor's overlays (kept to rebuild it on a new device).
    editor_mode: bool,
    /// The frame-time breakdown `PULSAR_FRAME_STATS` logs (`crate::frame_stats`).
    stats: crate::frame_stats::FrameStats,
}

/// The texture a frame is drawn into before the swapchain image is acquired:
/// the size of the surface, and the format the renderer draws in.
struct SceneTarget {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

impl SceneTarget {
    fn new(
        device: &wgpu::Device,
        config: &wgpu::SurfaceConfiguration,
        format: wgpu::TextureFormat,
    ) -> Self {
        // The window's own video memory (`engine_backend::services::vram`).
        let _vram_owner = helio_core::vram::root_scope("Game window");
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Game scene target"),
            size: wgpu::Extent3d {
                width: config.width,
                height: config.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Self { texture, view }
    }
}

/// Frame interval of an unfocused window when several game copies are running.
const BACKGROUND_FRAME: std::time::Duration = std::time::Duration::from_millis(66);
/// Retry interval of a window that could not present a frame.
const BLOCKED_FRAME: std::time::Duration = std::time::Duration::from_millis(100);

/// Whether this process is one of several game copies launched together.
fn running_beside_copies() -> bool {
    std::env::var("PULSAR_INSTANCE_COUNT")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .is_some_and(|n| n > 1)
}

/// The profiler scope a window event of this kind runs under (the hot ones, cursor
/// motion and redraws, have none).
fn window_event_kind(event: &WindowEvent) -> Option<&'static str> {
    Some(match event {
        WindowEvent::Resized(_) => "Game::event::Resized",
        WindowEvent::ScaleFactorChanged { .. } => "Game::event::ScaleFactorChanged",
        WindowEvent::Moved(_) => "Game::event::Moved",
        WindowEvent::Focused(_) => "Game::event::Focused",
        WindowEvent::Occluded(_) => "Game::event::Occluded",
        WindowEvent::MouseInput { .. } => "Game::event::MouseInput",
        WindowEvent::KeyboardInput { .. } => "Game::event::KeyboardInput",
        WindowEvent::CloseRequested => "Game::event::CloseRequested",
        _ => return None,
    })
}

/// The present mode the editor setting `renderer.present_mode` names, when the
/// surface offers it; Fifo otherwise (every surface has it).
fn present_mode(offered: &[wgpu::PresentMode]) -> wgpu::PresentMode {
    use pulsar_content::PresentModeSetting as Setting;
    let setting = pulsar_content::current()
        .map(|content| content.settings().window.present_mode)
        .unwrap_or_default();
    let wanted = match setting {
        Setting::Fifo => wgpu::PresentMode::Fifo,
        Setting::FifoRelaxed => wgpu::PresentMode::FifoRelaxed,
        Setting::Mailbox => wgpu::PresentMode::Mailbox,
        Setting::Immediate => wgpu::PresentMode::Immediate,
        Setting::AutoVsync => wgpu::PresentMode::AutoVsync,
        Setting::AutoNoVsync => wgpu::PresentMode::AutoNoVsync,
    };
    let auto = matches!(
        wanted,
        wgpu::PresentMode::AutoVsync | wgpu::PresentMode::AutoNoVsync | wgpu::PresentMode::Fifo
    );
    if auto || offered.contains(&wanted) {
        wanted
    } else {
        tracing::warn!(
            ?wanted,
            ?offered,
            "present mode not offered by the display: using Fifo"
        );
        wgpu::PresentMode::Fifo
    }
}

impl GameWindow {
    /// Initialise a new window's GPU surface and Helio renderer.
    fn new(
        handle: WindowHandle,
        window: Arc<Window>,
        gpu: &GpuContext,
        editor_mode: bool,
        scene_store: &engine_backend::scene::SharedScene,
    ) -> Self {
        let instance = &gpu.instance;
        let adapter = gpu.adapter();
        let device = gpu.device();
        let queue = gpu.queue();
        let surface = instance
            .create_surface(window.clone())
            .expect("Failed to create wgpu surface");

        let caps = surface.get_capabilities(adapter);
        // SDR first. The window's first turn sees whether HDR is wanted and
        // the display has it (`GameWindow::follow_display`).
        let mode = SurfaceMode::sdr(&caps);
        let surface_format = mode.format;

        let size = window.inner_size();
        let surface_config = wgpu::SurfaceConfiguration {
            // The scene is copied into the image once the frame is recorded.
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST,
            format: surface_format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: present_mode(&caps.present_modes),
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: gpu.policy.max_frame_latency,
            color_space: mode.color_space,
        };
        surface.configure(&device, &surface_config);
        let scene_target = SceneTarget::new(&device, &surface_config, surface_format);
        tracing::info!(
            present_mode = ?surface_config.present_mode,
            offered = ?caps.present_modes,
            frame_latency = surface_config.desired_maximum_frame_latency,
            "Surface presentation"
        );

        // The scene's renderer, built as the editor viewport's with the
        // project's settings. `pulsar_game` owns its device (unlike the
        // editor's wgpui-hosted viewport, which shares GPUI's device).
        let is_packaged = pulsar_content::current().is_some_and(|content| content.is_packaged());
        let mut renderer = SceneRenderer::new(
            device.clone(),
            queue.clone(),
            scene_store,
            surface_config.width,
            surface_config.height,
            surface_format,
            SceneRendererOptions {
                // The loading phase draws frames while the pipeline builds: it
                // must not present one frame of hundreds of milliseconds.
                pipeline_build: PipelineBuildMode::Background,
                ..SceneRendererOptions::game(DeviceOwner::Renderer, editor_mode)
                    .for_players(is_packaged)
            },
        );
        // Its GPU work belongs to the "Game" frames marked below.
        renderer.set_profiler_stream("Game");
        // The game's device is the engine's: GPU work with no window of its own
        // (a tool's thumbnails) uses it, not a second one.
        engine_backend::services::render_runtimes::global()
            .offer_device((*device).clone(), (*queue).clone());
        let runtime = engine_backend::services::render_runtimes::DrivenRuntime::register(
            engine_backend::services::render_runtimes::RuntimeDescription {
                label: format!("Game window {}", handle.id()),
                origin: pulsar_plugins::engine_origin!(),
                scene_label: "game".into(),
                priority: 10,
                mode: engine_backend::services::render_runtimes::UpdateMode::Always,
            },
        );
        runtime.set_size(surface_config.width, surface_config.height);

        Self {
            handle,
            window,
            surface: Some(surface),
            surface_failed: false,
            surface_config,
            device,
            queue,
            renderer,
            drawn_at: None,
            scene_target,
            output: WindowOutput::new(Instant::now()),
            runtime: Arc::new(runtime),
            freecam: FreeCam::default(),
            focused: true,
            cap: Default::default(),
            refresh: Default::default(),
            next_redraw: Instant::now(),
            vsync: None,
            editor_mode,
            stats: crate::frame_stats::FrameStats::new(),
        }
    }

    fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        // A window reports its size again as it is shown and moved between
        // displays; reconfiguring the surface and rebuilding the render targets
        // costs about ten milliseconds, so only a size that differs is applied.
        if (self.surface_config.width, self.surface_config.height) == (width, height) {
            return;
        }
        self.surface_config.width = width;
        self.surface_config.height = height;
        if let Some(surface) = &self.surface {
            surface.configure(device, &self.surface_config);
        }
        self.fit_targets(device);
    }

    /// Size what the scene is drawn into to the surface's configuration.
    fn fit_targets(&mut self, device: &wgpu::Device) {
        let (width, height) = (self.surface_config.width, self.surface_config.height);
        let format = self.scene_target.texture.format();
        self.scene_target = SceneTarget::new(device, &self.surface_config, format);
        self.renderer.renderer.set_render_size(width, height);
        self.runtime.set_size(width, height);
    }

    /// Let the surface go: the app is going to the background.
    fn release_surface(&mut self) {
        self.surface = None;
    }

    /// Make a surface again after [`release_surface`](Self::release_surface), on
    /// the window's new native one. The renderer and its device stay. A failure
    /// is tried again after [`BLOCKED_FRAME`].
    fn restore_surface(&mut self, instance: &wgpu::Instance) {
        if self.surface.is_some() {
            return;
        }
        let surface = match instance.create_surface(self.window.clone()) {
            Ok(surface) => surface,
            Err(error) => {
                if !std::mem::replace(&mut self.surface_failed, true) {
                    tracing::error!(
                        window = self.handle.id(),
                        "Could not make the window's surface again, retrying: {error}"
                    );
                }
                self.next_redraw = Instant::now() + BLOCKED_FRAME;
                return;
            }
        };
        self.surface_failed = false;
        // The window may come back another size (the device was turned).
        let size = self.window.inner_size();
        let (width, height) = (size.width.max(1), size.height.max(1));
        let resized = (self.surface_config.width, self.surface_config.height) != (width, height);
        self.surface_config.width = width;
        self.surface_config.height = height;
        surface.configure(&self.device, &self.surface_config);
        self.surface = Some(surface);
        if resized {
            self.fit_targets(&self.device.clone());
        }
        self.next_redraw = Instant::now();
    }

    fn acquire_after_surface_recovery(
        &self,
        surface: &wgpu::Surface<'_>,
    ) -> Option<wgpu::SurfaceTexture> {
        match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => Some(t),
            other => {
                tracing::warn!(
                    window = self.handle.id(),
                    ?other,
                    "Skipping frame after surface recovery"
                );
                None
            }
        }
    }

    /// The next swapchain image, or when this frame cannot be shown (the reason
    /// is logged) how long to hold the window back before trying again.
    fn acquire_frame(&mut self) -> Result<wgpu::SurfaceTexture, Option<std::time::Duration>> {
        // wgpu 30 replaced `Result<SurfaceTexture, SurfaceError>` with the
        // `CurrentSurfaceTexture` enum (see wgpui's
        // `platform/cross/renderer.rs` for the template this mirrors).
        // `Suboptimal` is treated the same as `Success` — matching wgpui's
        // choice — rather than forcing a reconfigure after every present;
        // an actually-outdated surface will surface as `Outdated` on the
        // next frame's acquire and get reconfigured then.
        let Some(surface) = &self.surface else {
            return Err(None);
        };
        match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => Ok(t),
            wgpu::CurrentSurfaceTexture::Lost => {
                // Reconfiguring does not bring a lost surface back. It is
                // dropped, and `restore_surface` makes a new one.
                tracing::warn!(window = self.handle.id(), "Surface lost, making another");
                self.surface = None;
                Err(Some(BLOCKED_FRAME))
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                // The surface no longer matches its last known configuration.
                // Reconfigure once and retry rather than dropping every later
                // frame after a resize or compositor transition.
                surface.configure(&self.device, &self.surface_config);
                self.acquire_after_surface_recovery(surface).ok_or(None)
            }
            wgpu::CurrentSurfaceTexture::Timeout => {
                tracing::debug!(
                    window = self.handle.id(),
                    "Skipping frame after surface acquisition timeout"
                );
                Err(Some(BLOCKED_FRAME))
            }
            wgpu::CurrentSurfaceTexture::Occluded => {
                // Nothing can be shown: don't spin re-requesting frames (or
                // log every one) until the window is visible again.
                tracing::debug!(window = self.handle.id(), "Skipping frame: window occluded");
                Err(Some(BLOCKED_FRAME))
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                tracing::warn!(
                    window = self.handle.id(),
                    "Skipping frame after surface validation error"
                );
                Err(None)
            }
        }
    }

    /// How long the frame drawn at `now` should take, with the frame cap's
    /// interval `cap`. None while a profiler recording lifts the cap: it
    /// measures what the work costs.
    fn frame_budget(
        &mut self,
        cap: Option<std::time::Duration>,
        now: Instant,
    ) -> Option<std::time::Duration> {
        if profiling::uncap_frame_rate() {
            return None;
        }
        let window = &self.window;
        let refresh = self
            .refresh
            .interval(now, || window.current_monitor()?.refresh_rate_millihertz());
        let vsync = matches!(
            self.surface_config.present_mode,
            wgpu::PresentMode::Fifo | wgpu::PresentMode::FifoRelaxed | wgpu::PresentMode::AutoVsync
        );
        crate::host_pacing::frame_budget(cap, refresh, vsync)
    }

    /// Render one frame.
    ///
    /// The frame is recorded and submitted before the swapchain image is
    /// acquired. With a present queue of one the acquire is where a frame waits
    /// for the display (and for the GPU to finish the one before), so a frame
    /// that acquired first recorded nothing while that wait ran and the period
    /// was the CPU's time plus the GPU's; the scene goes to a texture of its
    /// own, the GPU starts on it at once, and only the copy into the image
    /// waits for the acquire. `sample` steps the scene and answers the camera
    /// as late as the frame allows (right before the uniform upload); `None`
    /// means the built-in freecam is used. No tick starts from there to the end
    /// of the upload ([`FrameTurn`], with the ticks that drain `ticks`).
    ///
    /// `None` when the device was lost: no picture, and `work` has let go of the
    /// scene's GPU copy before the next tick writes the scene.
    fn render(
        &mut self,
        work: &GpuWork<'_>,
        pacer: &crate::frame_pacer::FramePacer,
        ticks: &crate::pointer::PointerSampler,
        time_scale: f32,
        sample: impl FnOnce(&mut SceneRenderer, &FrameTurn) -> Option<RenderCamera>,
    ) -> Option<()> {
        // Nothing to show on while the app is in the background.
        if self.surface.is_none() {
            return Some(());
        }
        if work.is_lost() {
            return None;
        }
        // A paused runtime draws nothing; the frame's logs are its task's.
        let runtime = Arc::clone(&self.runtime);
        let Some(_frame) = runtime.begin_frame() else {
            return Some(());
        };
        let _span = runtime.task().span().entered();
        self.stats.begin();
        // The renderer's animation clock (wind, particles, shader `time`) goes
        // by wall time; while game time is dilated it is told the dilated time.
        let now = Instant::now();
        let since = self.drawn_at.replace(now).map(|at| now.duration_since(at));
        self.renderer.renderer.set_frame_clock_delta(
            (time_scale != 1.0)
                .then(|| since.map_or(0.0, |since| since.as_secs_f32().min(0.1) * time_scale)),
        );

        self.follow_target_format();

        // The world as late as possible: right before the camera goes into the
        // frame's uniforms. The input chain's frame starts here: this is the
        // moment it reads what the tick wrote.
        let latency_frame = crate::latency::frame_started();
        pacer.sampling();
        let turn = {
            profiling::profile_scope!("Game::frame_turn");
            FrameTurn::take(ticks, || self.renderer.begin_frame())
        };
        self.stats.mark(crate::frame_stats::SCENE_LOCK);
        let camera = work.run(|| self.read_world(&turn, latency_frame, sample))?;
        drop(turn);
        work.run(|| self.draw_and_present(work, &camera, latency_frame))
    }

    /// The part of the frame that reads the world, in its turn: place the camera
    /// and bring the GPU up to date with the scene.
    fn read_world(
        &mut self,
        turn: &FrameTurn,
        latency_frame: u64,
        sample: impl FnOnce(&mut SceneRenderer, &FrameTurn) -> Option<RenderCamera>,
    ) -> helio::Camera {
        let cam = {
            let ecs_camera = sample(&mut self.renderer, turn);
            ecs_camera.unwrap_or_else(|| self.freecam.view(&mut self.renderer))
        };
        // `Renderer::render` tracks its own frame delta internally (wind/TAA/
        // foliage clocks all advance from that), so there is nothing to push
        // in from here.
        crate::latency::frame_stage(latency_frame, crate::latency::FrameStage::Sampled);
        // The sample's stages (lock, step, camera) are recorded by the caller.
        self.stats.restart();
        // The swapchain's size, not the window's: a minimised window has
        // none, and a camera of no width has no projection.
        let config = &self.surface_config;
        let aspect = config.width as f32 / config.height.max(1) as f32;

        let frame = {
            profiling::profile_scope!("Game::prepare_frame");
            self.renderer.prepare_frame(
                &cam.frame_view(aspect),
                [self.surface_config.width, self.surface_config.height],
            )
        };
        crate::latency::frame_stage(latency_frame, crate::latency::FrameStage::Prepared);
        self.stats.mark(crate::frame_stats::PREPARE);
        {
            profiling::profile_scope!("Game::upload");
            self.renderer.upload_scene();
        }
        frame.camera
    }

    /// The rest of the frame, beside the next tick.
    fn draw_and_present(&mut self, work: &GpuWork<'_>, camera: &helio::Camera, latency_frame: u64) {
        {
            profiling::profile_scope!("Game::render");
            let drawn = self.renderer.draw_uploaded(camera, &self.scene_target.view);
            if let Err(e) = drawn {
                tracing::error!(window = self.handle.id(), "Render error: {:?}", e);
            }
        }
        crate::latency::frame_stage(latency_frame, crate::latency::FrameStage::Rendered);
        self.stats.mark(crate::frame_stats::RECORD_SUBMIT);

        // The display wait: the GPU is already working on the frame.
        let output = {
            let _acquire = profiling::ProfileScope::new_static("Game::acquire_surface");
            match self.acquire_frame() {
                Ok(output) => output,
                Err(hold) => {
                    if let Some(hold) = hold {
                        self.next_redraw = Instant::now() + hold;
                    }
                    return;
                }
            }
        };
        self.stats.mark(crate::frame_stats::ACQUIRE);
        {
            profiling::profile_scope!("Game::copy_to_surface");
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Game present copy"),
                });
            self.output.present(
                &self.device,
                &self.queue,
                &mut encoder,
                &self.scene_target,
                &output.texture,
            );
            self.queue.submit([encoder.finish()]);
        }
        // On a lost device neither `present` nor the image's drop gives it back
        // to the swapchain, whose own drop then panics. wgpu lets the image go
        // while it unwinds, so the frame ends that way (`GpuWork::run`).
        if work.is_lost() {
            std::panic::resume_unwind(Box::new("the GPU device was lost"));
        }

        {
            profiling::profile_scope!("Game::present");
            self.queue.present(output);
        }
        {
            profiling::profile_scope!("Game::latency_publish");
            crate::latency::frame_presented(latency_frame);
        }
        self.stats.mark(crate::frame_stats::COPY_PRESENT);
    }

    /// Close the frame's stats with the sample stages the caller timed.
    fn finish_stats(&mut self, sampled: [std::time::Duration; 3]) {
        if !self.stats.enabled() {
            return;
        }
        self.stats
            .record(crate::frame_stats::SCENE_LOCK, sampled[0]);
        self.stats
            .record(crate::frame_stats::STEP_SCENE, sampled[1]);
        self.stats.record(crate::frame_stats::CAMERA, sampled[2]);
        if self.stats.end(
            [self.surface_config.width, self.surface_config.height],
            self.renderer.renderer.timing_snapshot(),
            || self.renderer.renderer.diagnostics(),
        ) {
            crate::frame_stats::log_gpu_memory();
        }
    }
}

// ── PulsarApp ─────────────────────────────────────────────────────────────────

pub struct PulsarApp {
    bridge: Arc<WindowBridge>,
    gpu: GpuContext,
    tick_loop: Option<crate::tick::TickLoop>,
    /// The tick thread once started; joined at shutdown (`join_ecs_thread`).
    ecs_thread: Option<std::thread::JoinHandle<()>>,
    initial_windows: Vec<(WindowHandle, WindowDescriptor)>,
    winit_to_handle: HashMap<WindowId, WindowHandle>,
    windows: HashMap<WindowHandle, GameWindow>,
    /// The windows whose device was lost, until they are built on another.
    waiting: Vec<recovery::WaitingWindow>,
    recovery: recovery::Recovery,
    /// The game's content (project or packaged); levels and classes load
    /// from it.
    content: pulsar_content::ContentRoot,
    /// What scripts ask of this host (input mode, quit) and the level events.
    control: GameControl,
    /// The input mode the cursor was last set up for.
    input_mode: InputMode,
    /// The first window: its free camera takes each level's editor camera.
    primary_window: Option<WindowHandle>,
    /// The ONE shared, SceneDB-owned world: cloned out
    /// of the TickLoop, hydrated with each level, and read by every
    /// window's per-frame rebuild. Gameplay mutations land here too, so an
    /// actor-spawned entity renders on the next frame.
    scene_store: engine_backend::scene::SharedScene,
    /// The tick loop's event hub (shared): key and mouse input is published
    /// here and delivered at the next tick's after-input flush.
    events: pulsar_events::EventHub,
    /// Set while a possessed pawn owns the player's input: every window's
    /// free camera stands down (see `possession::PossessionGate`).
    possession: crate::possession::PossessionGate,
    /// The entity the local player's view follows (possession sets it to the
    /// pawn); read by the camera selection.
    view_targets: crate::view_target::ViewTargets,
    /// Told where the first window's free camera is, for the ticks.
    free_view: crate::host_view::HostView,
    /// Mouse motion and key arrivals taken on the OS-side input thread; the
    /// tick drains the motion where it reads input ([`crate::pointer`]).
    pointer: Arc<crate::pointer::PointerSampler>,
    /// The frame turns the view by the mouse motion no tick has applied yet
    /// (project setting `simulation.late_look`, [`crate::late_look`]).
    late_look: bool,
    /// The project's `window.hdr_output`, unless the game chooses.
    project_hdr: bool,
    /// Told when each frame reads the world, so the tick can end just
    /// before the next one ([`crate::frame_pacer`]).
    pacer: Arc<crate::frame_pacer::FramePacer>,

    /// Which window currently owns the cursor (receives mouse-look).
    focused_window: Option<WindowHandle>,
    /// Whether the cursor is currently captured for mouse-look, or held for a
    /// drag: raw motion counts.
    cursor_captured: bool,
    /// The window whose mouse-look the loss of focus ended: it starts again
    /// when the focus comes back.
    recapture: Option<WindowHandle>,
    /// [`GameControl::cursor_free`] as the cursor was last set up for.
    cursor_free: bool,
    /// Set while the cursor is held for the game ([`GameControl::cursor_held`]).
    held: Option<HeldCursor>,
    /// Where the cursor last was, in window pixels, for motion deltas.
    last_cursor: Option<(f64, f64)>,
    /// The finger that is the pointer on a touch screen.
    touch: Touches,
    /// The keys and mouse buttons that are down.
    held_input: HeldInput,
    /// Time of last `about_to_wait` — used to compute per-frame dt for freecam.
    last_frame: Instant,
    /// When the last frame was drawn, for the profiler's frame markers.
    last_redraw: Option<Instant>,
    /// Several copies of the game are running; unfocused windows draw slowly.
    throttle_background: bool,
    /// The project's `graphics.frame_rate_cap`, 0 for none; the game may set
    /// another ([`GameControl::frame_rate_cap`]).
    project_frame_rate_cap: u32,
    /// The game has been started (the first `resumed`).
    started: bool,
    /// The system put the app in the background: no surfaces, no simulation.
    in_background: bool,
}

impl PulsarApp {
    pub fn new(
        bridge: Arc<WindowBridge>,
        mut tick_loop: crate::tick::TickLoop,
        initial_windows: Vec<(WindowHandle, WindowDescriptor)>,
        content: pulsar_content::ContentRoot,
        display: winit::event_loop::OwnedDisplayHandle,
    ) -> Self {
        // The tick loop's store handle is cloned BEFORE the loop moves into
        // `self.tick_loop` -- renderer and gameplay then share one world.
        let scene_store = tick_loop.scene_store.clone();
        let events = tick_loop.events.clone();
        let possession = tick_loop.possession_gate();
        let view_targets = tick_loop.view_targets();
        let free_view = tick_loop.free_view();
        let control = tick_loop.control();
        let primary_window = initial_windows.first().map(|(handle, _)| *handle);
        let pacer = crate::frame_pacer::FramePacer::new();
        tick_loop.set_frame_pacer(pacer.clone());
        let pointer = crate::pointer::PointerSampler::new();
        Self {
            bridge,
            gpu: GpuContext::new(display),
            tick_loop: Some(tick_loop),
            ecs_thread: None,
            initial_windows,
            winit_to_handle: HashMap::new(),
            windows: HashMap::new(),
            waiting: Vec::new(),
            recovery: Default::default(),
            content,
            control,
            input_mode: InputMode::Game,
            primary_window,
            scene_store,
            events,
            possession,
            view_targets,
            free_view,
            pointer,
            late_look: pulsar_content::SimulationSettings::default().late_look,
            project_hdr: false,
            pacer,
            focused_window: None,
            cursor_captured: false,
            recapture: None,
            cursor_free: false,
            held: None,
            last_cursor: None,
            touch: Touches::default(),
            held_input: HeldInput::default(),
            last_frame: Instant::now(),
            last_redraw: None,
            throttle_background: running_beside_copies(),
            project_frame_rate_cap: 0,
            started: false,
            in_background: false,
        }
    }

    /// The shortest time between two frames of a window, or `None` with no
    /// cap: what the game set, else the project's setting. A profiler
    /// recording that asks for uncapped frames lifts it.
    fn frame_interval(&self) -> Option<std::time::Duration> {
        if profiling::uncap_frame_rate() {
            return None;
        }
        cap_interval(
            self.control
                .frame_rate_cap()
                .unwrap_or(self.project_frame_rate_cap),
        )
    }

    // ── What the game asks of the window ──────────────────────────────────────

    /// Set the cursor up for the input mode a script set, follow level
    /// changes (the render pipeline, the free camera's start) and quit when
    /// asked.
    fn follow_game_control(&mut self, event_loop: &ActiveEventLoop) {
        let mode = self.control.input_mode();
        if mode != self.input_mode {
            self.input_mode = mode;
            match mode {
                InputMode::Ui => self.release_cursor(),
                InputMode::Game => {
                    if !self.control.cursor_free() {
                        if let Some(handle) = self.input_window() {
                            self.capture_cursor(handle);
                        }
                    }
                }
            }
        }
        for event in self.control.take_level_events() {
            match event {
                LevelEvent::Begun { .. } | LevelEvent::Failed { .. } => {
                    // Whatever would have let a held cursor go ends with the level.
                    self.control.set_cursor_held(false);
                    let work = GpuWork::new(self.gpu.loss(), &self.scene_store);
                    for window in self.windows.values_mut() {
                        work.run(|| window.renderer.follow_level_pipeline());
                    }
                }
                LevelEvent::Loaded {
                    level,
                    editor_camera,
                } => {
                    let primary = self
                        .primary_window
                        .and_then(|handle| self.windows.get_mut(&handle));
                    // The editor camera saved in the level file, so the first
                    // frame without a game camera matches the editor view; a 2D
                    // level's kind is looked at straight on instead.
                    if let (Some(cam), Some(window)) =
                        (FreeCam::for_level(&level, editor_camera), primary)
                    {
                        window.freecam = cam;
                    }
                }
            }
        }
        self.follow_cursor_requests();
        self.follow_window_options(event_loop);
        self.follow_quit(event_loop);
    }

    fn follow_quit(&mut self, event_loop: &ActiveEventLoop) {
        if self.control.quit_requested() {
            self.release_cursor();
            tracing::info!("The game quit: closing");
            event_loop.exit();
        }
    }

    // ── Cursor capture ────────────────────────────────────────────────────────

    /// The focused window the cursor belongs to, if a window has focus.
    fn input_window(&self) -> Option<WindowHandle> {
        self.focused_window
            .or(self.primary_window)
            .filter(|handle| self.windows.get(handle).is_some_and(|w| w.focused))
    }

    /// Follow [`GameControl::cursor_free`] and [`GameControl::cursor_held`].
    fn follow_cursor_requests(&mut self) {
        let free = self.control.cursor_free();
        if free != self.cursor_free {
            self.cursor_free = free;
            if free && self.cursor_captured && self.held.is_none() {
                self.ungrab_cursor();
            }
        }
        match held_step(
            self.control.cursor_held(),
            self.held.is_some(),
            self.cursor_captured,
        ) {
            HeldStep::Hold => self.hold_cursor(),
            HeldStep::LetGo => self.ungrab_cursor(),
            HeldStep::Keep => {}
        }
    }

    /// Hide the cursor and hold it where it is, for a drag.
    fn hold_cursor(&mut self) {
        let Some((handle, gw)) = self
            .input_window()
            .and_then(|handle| self.windows.get(&handle).map(|gw| (handle, gw)))
        else {
            // No window to hold it in; the button may come up elsewhere.
            self.control.set_cursor_held(false);
            return;
        };
        // `Locked` holds it in place; where the platform has none, it is at
        // least kept in the window, and put back when let go.
        let ok = gw
            .window
            .set_cursor_grab(CursorGrabMode::Locked)
            .or_else(|_| gw.window.set_cursor_grab(CursorGrabMode::Confined))
            .is_ok();
        if ok {
            gw.window.set_cursor_visible(false);
            self.held = Some(HeldCursor {
                at: self.last_cursor,
            });
            self.cursor_captured = true;
            self.focused_window = Some(handle);
            self.pointer.set_captured(true);
        }
    }

    fn capture_cursor(&mut self, handle: WindowHandle) {
        profiling::profile_scope!("Game::capture_cursor");
        let Some(gw) = self.windows.get(&handle) else {
            return;
        };
        // Try confined first (stays in window), fall back to locked (OS-locked).
        let ok = gw
            .window
            .set_cursor_grab(CursorGrabMode::Confined)
            .or_else(|_| gw.window.set_cursor_grab(CursorGrabMode::Locked))
            .is_ok();
        if ok {
            gw.window.set_cursor_visible(false);
            self.cursor_captured = true;
            self.focused_window = Some(handle);
            self.pointer.set_captured(true);
        }
    }

    /// Mouse motion for the focused window's free camera.
    fn drive_freecam(&mut self, dx: f64, dy: f64) {
        if let Some(handle) = self.focused_window {
            if let Some(gw) = self.windows.get_mut(&handle) {
                gw.freecam.on_mouse_delta(dx, dy);
            }
        }
    }

    /// Let the cursor go, and drop the game's request to hold it: Escape, a
    /// menu, the focus leaving.
    fn release_cursor(&mut self) {
        self.control.set_cursor_held(false);
        self.ungrab_cursor();
    }

    /// The OS window of `handle` and whether it has focus, also while it waits
    /// for a device: the cursor can be captured in it then too.
    fn os_window(&self, handle: WindowHandle) -> Option<(Arc<Window>, bool)> {
        if let Some(gw) = self.windows.get(&handle) {
            return Some((gw.window.clone(), gw.focused));
        }
        let waiting = self.waiting.iter().find(|w| w.handle == handle)?;
        Some((waiting.window.clone(), waiting.window.has_focus()))
    }

    /// Free the cursor. One held for a drag goes back where it was, however
    /// the hold ended: the game letting go, Escape, a menu.
    fn ungrab_cursor(&mut self) {
        let held = self.held.take();
        if let Some((window, focused)) = self.focused_window.and_then(|at| self.os_window(at)) {
            let _ = window.set_cursor_grab(CursorGrabMode::None);
            window.set_cursor_visible(true);
            if let Some((x, y)) = restore_position(held, focused) {
                // Not every platform can move the cursor.
                let _ = window.set_cursor_position(winit::dpi::PhysicalPosition::new(x, y));
                self.last_cursor = Some((x, y));
                self.pointer.set_cursor(x, y);
            }
        }
        self.cursor_captured = false;
        self.pointer.set_captured(false);
    }

    // ── Touch ─────────────────────────────────────────────────────────────────

    /// One finger's event on `handle`'s window, as pointer input
    /// ([`crate::touch`]).
    fn on_touch(&mut self, handle: WindowHandle, touch: winit::event::Touch) {
        let scene_store = &self.scene_store;
        let game_input = self.control.input_mode() == InputMode::Game;
        let input = self.touch.handle(
            touch.phase,
            touch.id,
            (touch.location.x, touch.location.y),
            |x, y| {
                engine_backend::scene::game_hooks::pointer_claimed(
                    &scene_store.read_traced().world,
                    x,
                    y,
                )
            },
            game_input,
        );
        if let Some(input) = input {
            self.focused_window = Some(handle);
            self.apply_touch(input);
        }
    }

    /// Publish what a finger did: its own event, and for the pointer finger
    /// the mouse's events too.
    fn apply_touch(&mut self, input: TouchInput) {
        use pulsar_events::builtin::{TouchDown, TouchMoved, TouchUp};
        let channel = pulsar_events::gamma::Channel::Global;
        match input {
            TouchInput::Down {
                finger,
                x,
                y,
                claimed,
                ..
            } => self.events.publish(
                channel,
                TouchDown {
                    finger: finger as i64,
                    x,
                    y,
                    claimed,
                },
            ),
            TouchInput::Move { finger, x, y, .. } => self.events.publish(
                channel,
                TouchMoved {
                    finger: finger as i64,
                    x,
                    y,
                },
            ),
            TouchInput::Up { finger, x, y, .. } => self.events.publish(
                channel,
                TouchUp {
                    finger: finger as i64,
                    x,
                    y,
                },
            ),
        }
        let (TouchInput::Down { x, y, primary, .. }
        | TouchInput::Move { x, y, primary, .. }
        | TouchInput::Up { x, y, primary, .. }) = input;
        if primary {
            self.last_cursor = Some((x, y));
            self.pointer.set_cursor(x, y);
        }
        match input {
            TouchInput::Down {
                primary: true,
                claimed: true,
                ..
            } => self.events.publish(
                channel,
                pulsar_events::builtin::PointerClaimedDown { button: 0, x, y },
            ),
            TouchInput::Down {
                primary: true,
                claimed: false,
                ..
            } => self.events.publish(
                channel,
                pulsar_events::builtin::MouseButtonDown { button: 0 },
            ),
            // A look drag goes the captured mouse's way: the tick publishes
            // the motion and the frame may show it ahead of the tick.
            TouchInput::Move {
                dx, dy, look: true, ..
            } => {
                self.pointer.set_captured(true);
                self.pointer.add_motion(dx, dy, crate::latency::stamp());
                if !self.pointer.has_raw_feed() {
                    self.drive_freecam(dx, dy);
                }
            }
            TouchInput::Move {
                primary: true,
                dx,
                dy,
                claimed,
                ..
            } => {
                // A finger on a button or a slider turns no view.
                let (dx, dy) = if claimed { (0.0, 0.0) } else { (dx, dy) };
                self.events
                    .publish(channel, pulsar_events::builtin::MouseMoved { x, y, dx, dy });
            }
            TouchInput::Up {
                primary,
                claimed,
                look,
                ..
            } => {
                if primary || look {
                    self.pointer.set_captured(self.cursor_captured);
                }
                if primary && claimed {
                    self.events.publish(
                        channel,
                        pulsar_events::builtin::PointerClaimedUp { button: 0, x, y },
                    );
                } else if primary {
                    self.events
                        .publish(channel, pulsar_events::builtin::MouseButtonUp { button: 0 });
                }
            }
            TouchInput::Down { primary: false, .. } | TouchInput::Move { primary: false, .. } => {}
        }
    }

    // ── Background ────────────────────────────────────────────────────────────

    /// Back from the background: surfaces again, then the simulation.
    fn return_to_foreground(&mut self, event_loop: &ActiveEventLoop) {
        if !std::mem::take(&mut self.in_background) {
            return;
        }
        // A device lost meanwhile gets new surfaces with the new one
        // (`recovery`).
        let work = GpuWork::new(self.gpu.loss(), &self.scene_store);
        if !work.is_lost() {
            for window in self.windows.values_mut() {
                work.run(|| window.restore_surface(&self.gpu.instance));
                window.window.request_redraw();
            }
        }
        self.recovery.back_in_foreground(Instant::now());
        for (handle, desc) in std::mem::take(&mut self.initial_windows) {
            self.open_window(event_loop, handle, desc);
        }
        self.last_frame = Instant::now();
        self.last_redraw = None;
        self.control.set_in_background(false);
        tracing::info!("Back in the foreground");
    }

    // ── Window lifecycle ──────────────────────────────────────────────────────

    /// Open a window. Its renderer takes the pipeline selected for the level
    /// loading or loaded (or the fallback while there is none).
    fn open_window(
        &mut self,
        event_loop: &ActiveEventLoop,
        handle: WindowHandle,
        desc: WindowDescriptor,
    ) {
        profiling::profile_scope!("Game::open_window");
        let mut attrs = Window::default_attributes()
            .with_title(&desc.title)
            .with_inner_size(winit::dpi::LogicalSize::new(desc.width, desc.height));
        if desc.fullscreen {
            attrs = attrs.with_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
        }

        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                tracing::error!("Failed to create window '{}': {:?}", desc.title, e);
                return;
            }
        };

        self.winit_to_handle.insert(window.id(), handle);
        let waiting = recovery::WaitingWindow {
            handle,
            window: window.clone(),
            freecam: FreeCam::default(),
            editor_mode: desc.editor_mode,
        };
        if self.recovery.is_waiting() {
            self.waiting.push(waiting);
            return;
        }
        if !self.gpu.has_device() {
            profiling::profile_scope!("Game::init_gpu_device");
            // Without a driver this fails before a card is looked for.
            let made = (self.gpu.instance.create_surface(window.clone()))
                .map_err(gpu::GpuError::from)
                .and_then(|surface| self.gpu.ensure_device(&surface));
            if let Err(error) = made {
                crate::crash_report::cannot_draw(&error.to_string());
                panic!("The game cannot draw: {error}");
            }
        }

        let game_window = {
            profiling::profile_scope!("Game::create_window_renderer");
            // The renderer fills the scene's GPU copy: see `GpuWork::run`.
            let _turn = self.scene_store.turn();
            GpuWork::new(self.gpu.loss(), &self.scene_store).run(|| {
                GameWindow::new(
                    handle,
                    window,
                    &self.gpu,
                    desc.editor_mode,
                    &self.scene_store,
                )
            })
        };
        let Some(game_window) = game_window else {
            // Built with the others on the next device.
            self.waiting.push(waiting);
            return;
        };
        self.windows.insert(handle, game_window);
        tracing::info!(id = handle.id(), title = %desc.title, "Window opened");
    }

    fn close_window(&mut self, handle: WindowHandle) {
        // While the window is still known, so its cursor can be let go. Its
        // later events are dropped, the releases among them.
        if self.focused_window == Some(handle) {
            self.release_cursor();
            self.held_input.release_all(&self.events);
        }
        let closed = match self.windows.remove(&handle) {
            Some(gw) => {
                let (closed, panic) = gw.leave_device();
                if let Some(panic) = panic {
                    // Goes on when the device turns out not to be lost.
                    GpuWork::new(self.gpu.loss(), &self.scene_store)
                        .run(|| std::panic::resume_unwind(panic));
                }
                Some(closed)
            }
            None => (self.waiting.iter())
                .position(|waiting| waiting.handle == handle)
                .map(|at| self.waiting.swap_remove(at)),
        };
        if let Some(closed) = closed {
            self.winit_to_handle.remove(&closed.window.id());
            self.bridge.remove_camera(handle);
            if self.focused_window == Some(handle) {
                self.focused_window = None;
            }
            tracing::info!(id = handle.id(), "Window closed");
        }
    }

    /// Whether no window is left, those that wait for a device included.
    fn all_closed(&self) -> bool {
        self.windows.is_empty() && self.waiting.is_empty()
    }

    fn spawn_ecs_thread(&mut self) {
        if let Some(tick_loop) = self.tick_loop.take() {
            self.ecs_thread = Some(spawn_tick_thread(tick_loop));
        }
    }

    /// Stop the tick thread and wait for it: its loop ends the session
    /// (`end_play` of every live component, the physics thread joined) before
    /// it returns, and the process must not exit before that. `running` is
    /// cleared again until the thread is done, since a thread that had not
    /// started its loop yet would set it.
    pub(crate) fn join_ecs_thread(&mut self, running: &std::sync::atomic::AtomicBool) {
        if let Some(handle) = self.ecs_thread.take() {
            join_tick_thread(handle, running);
        }
    }
}

/// A cursor held for the game.
#[derive(Clone, Copy)]
struct HeldCursor {
    /// Where it was taken hold of, in window pixels.
    at: Option<(f64, f64)>,
}

/// What to do about [`GameControl::cursor_held`].
#[derive(Debug, PartialEq, Eq)]
enum HeldStep {
    Hold,
    LetGo,
    Keep,
}

/// A captured cursor (mouse-look) is already hidden and stays captured.
fn held_step(wanted: bool, holding: bool, captured: bool) -> HeldStep {
    match (wanted, holding) {
        (true, false) if !captured => HeldStep::Hold,
        (false, true) => HeldStep::LetGo,
        _ => HeldStep::Keep,
    }
}

/// Where to put the cursor when it is freed: where a hold took it, unless the
/// window lost the focus, as the cursor is then another application's.
fn restore_position(held: Option<HeldCursor>, focused: bool) -> Option<(f64, f64)> {
    held.filter(|_| focused).and_then(|held| held.at)
}

/// Whether a left click that nothing on screen took captures the cursor.
fn click_captures(control: &GameControl) -> bool {
    control.input_mode() == InputMode::Game && !control.cursor_free()
}

/// Run `tick_loop` on a thread of its own.
pub(crate) fn spawn_tick_thread(
    mut tick_loop: crate::tick::TickLoop,
) -> std::thread::JoinHandle<()> {
    let handle = editor_task_queue::spawn_thread(
        editor_task_queue::ThreadSpec::new("pulsar-ecs", editor_task_queue::ThreadRole::Service)
            .owner("pulsar_game"),
        move || {
            let control = tick_loop.control();
            crate::crash_report::watch_tick(|| control.request_quit(), || tick_loop.run_blocking());
        },
    )
    .expect("Failed to spawn ECS tick thread");
    tracing::info!("ECS tick thread started");
    handle
}

/// Stop a tick thread and wait for it to end the session.
pub(crate) fn join_tick_thread(
    handle: std::thread::JoinHandle<()>,
    running: &std::sync::atomic::AtomicBool,
) {
    let deadline = Instant::now() + std::time::Duration::from_secs(10);
    while !handle.is_finished() && Instant::now() < deadline {
        running.store(false, std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    if handle.is_finished() {
        let _ = handle.join();
        tracing::info!("ECS tick thread ended its session");
    } else {
        tracing::error!("ECS tick thread did not end its session within 10 s");
    }
}

impl ApplicationHandler<WindowCommand> for PulsarApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        profiling::profile_scope!("Game::resumed");
        if std::mem::replace(&mut self.started, true) {
            self.return_to_foreground(event_loop);
            return;
        }
        for (handle, desc) in std::mem::take(&mut self.initial_windows) {
            self.open_window(event_loop, handle, desc);
        }

        // The simulation ticks as often as the display refreshes (unless the
        // project says otherwise): an input waits for the next tick, which at
        // 60 Hz on a faster display is the largest part of the input delay.
        let rate = tick_rate_hz(event_loop);
        if let Some(tick_loop) = self.tick_loop.as_mut() {
            tick_loop.set_tick_rate_hz(rate);
        }
        tracing::info!(tick_rate_hz = rate, "Simulation tick rate");
        self.control
            .set_displays(window_options::displays(event_loop));
        self.late_look = self.content.settings().simulation.late_look;
        self.project_hdr = self.content.settings().window.hdr_output;
        tracing::info!(late_look = self.late_look, "Late look");
        self.project_frame_rate_cap = project_frame_rate_cap();
        tracing::info!(
            fps = self.project_frame_rate_cap,
            "Frame rate cap (0: none)"
        );

        // Mouse motion is taken where the OS delivers it and drained by the tick
        // where it reads input; without the OS thread the event loop feeds the
        // same accumulator.
        let raw = self.pointer.start_raw_input();
        if let Some(tick_loop) = self.tick_loop.as_mut() {
            tick_loop.set_pointer_sampler(self.pointer.clone());
        }
        tracing::info!(raw_input_thread = raw, "Pointer sampling");

        // The tick thread loads the levels (`tick::levels`): nothing of
        // gameplay runs while one is partly in the world.
        self.spawn_ecs_thread();
    }

    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        self.in_background = true;
        self.control.set_in_background(true);
        // The finger's release does not come once the window is gone.
        for input in self.touch.cancel() {
            self.apply_touch(input);
        }
        self.release_cursor();
        let work = GpuWork::new(self.gpu.loss(), &self.scene_store);
        for window in self.windows.values_mut() {
            work.run(|| window.release_surface());
        }
        tracing::info!("In the background");
    }

    fn memory_warning(&mut self, _event_loop: &ActiveEventLoop) {
        profiling::profile_scope!("Game::memory_warning");
        engine_backend::scene::respond_to_low_memory(&mut self.scene_store.write_traced().world);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: WindowCommand) {
        match event {
            WindowCommand::Open { handle, desc } => {
                // No surface can be made in the background: it opens on return.
                if self.in_background {
                    self.initial_windows.push((handle, desc));
                } else {
                    self.open_window(event_loop, handle, desc);
                }
            }
            WindowCommand::Close { handle } => {
                self.close_window(handle);
                if self.all_closed() {
                    tracing::info!("All windows closed — exiting");
                    event_loop.exit();
                }
            }
        }
    }

    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _device_id: DeviceId,
        event: DeviceEvent,
    ) {
        // Raw mouse motion — only forwarded to the freecam of the focused window
        // when the cursor is captured.
        if let DeviceEvent::MouseMotion { delta: (dx, dy) } = event {
            if self.cursor_captured {
                profiling::profile_scope!("Game::mouse_motion");
                // With the OS-side thread the raw motion reaches the sampler
                // (and, through it, the free camera in `about_to_wait`) and the
                // process's raw mouse registration is that thread's: winit sends
                // no motion at all. Without it this is the earliest the game
                // sees the motion.
                if !self.pointer.has_raw_feed() {
                    self.pointer.add_motion(dx, dy, crate::latency::stamp());
                    self.drive_freecam(dx, dy);
                }
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        winit_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(&handle) = self.winit_to_handle.get(&winit_id) else {
            return;
        };

        let _event_scope = match &event {
            WindowEvent::RedrawRequested => None,
            _ => Some(profiling::ProfileScope::new_static("Game::window_event")),
        };
        // Which kind of event it was, so a slow one is named in a recording.
        let _kind_scope = window_event_kind(&event).map(profiling::ProfileScope::new_static);

        match event {
            // ── Window management ─────────────────────────────────────────────
            WindowEvent::CloseRequested => {
                self.release_cursor();
                self.close_window(handle);
                if self.all_closed() {
                    event_loop.exit();
                }
            }

            WindowEvent::Moved(_) => {
                if let Some(gw) = self.windows.get_mut(&handle) {
                    gw.output.ask_soon(Instant::now());
                }
                self.note_display();
            }

            WindowEvent::Resized(size) => {
                if let Some(gw) = self.windows.get_mut(&handle) {
                    GpuWork::new(self.gpu.loss(), &self.scene_store)
                        .run(|| gw.resize(&self.gpu.device(), size.width, size.height));
                }
            }

            // ── Focus ─────────────────────────────────────────────────────────
            WindowEvent::Focused(focused) => {
                self.pointer.set_focused(focused);
                if let Some(gw) = self.windows.get_mut(&handle) {
                    gw.focused = focused;
                    gw.next_redraw = Instant::now();
                    gw.output.ask_soon(Instant::now());
                }
                if focused {
                    self.focused_window = Some(handle);
                    // Mouse-look goes on, unless a menu came up meanwhile.
                    if self.recapture.take_if(|w| *w == handle).is_some()
                        && click_captures(&self.control)
                    {
                        self.capture_cursor(handle);
                    }
                } else {
                    // A cursor held for a drag is not mouse-look.
                    if self.cursor_captured && self.held.is_none() {
                        self.recapture = Some(handle);
                    }
                    // Always release on blur — other apps need the cursor.
                    self.release_cursor();
                    // What is held may come up where this window cannot hear it.
                    self.held_input.release_all(&self.events);
                    if let Some(gw) = self.windows.get_mut(&handle) {
                        gw.freecam.forget_keys();
                    }
                }
            }

            // ── Keyboard ──────────────────────────────────────────────────────
            WindowEvent::KeyboardInput {
                event: key_event, ..
            } => {
                let pressed = key_event.state == ElementState::Pressed;
                if !key_event.repeat {
                    if self.pointer.has_raw_feed() {
                        self.pointer.handled_key();
                    } else {
                        crate::latency::note_input();
                    }
                    if let winit::keyboard::PhysicalKey::Code(code) = key_event.physical_key {
                        let key = code as i64;
                        if pressed {
                            self.held_input.key_down(&self.events, key);
                        } else {
                            self.held_input.key_up(&self.events, key);
                        }
                    }
                }

                // What the keys type, a held key's repeats included.
                let typed = key_event.text.as_deref().filter(|_| pressed);
                if let Some(typed) = typed.and_then(pulsar_events::builtin::TextTyped::of) {
                    self.events
                        .publish(pulsar_events::gamma::Channel::Global, typed);
                }

                // Escape releases the cursor.
                if pressed {
                    if let winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape) =
                        &key_event.logical_key
                    {
                        self.release_cursor();
                        return;
                    }
                }

                if let (Some(gw), winit::keyboard::PhysicalKey::Code(code)) =
                    (self.windows.get_mut(&handle), key_event.physical_key)
                {
                    gw.freecam.on_key(code as i64, pressed);
                }
            }

            // ── Cursor and wheel — published as input events. While the
            //    cursor is captured the raw motion in `device_event` is used
            //    instead, so the two never double up.
            WindowEvent::CursorMoved { position, .. } => {
                let (x, y) = (position.x, position.y);
                let (dx, dy) = self
                    .last_cursor
                    .map_or((0.0, 0.0), |(lx, ly)| (x - lx, y - ly));
                self.last_cursor = Some((x, y));
                self.pointer.set_cursor(x, y);
                if !self.cursor_captured && (dx != 0.0 || dy != 0.0) {
                    self.events.publish(
                        pulsar_events::gamma::Channel::Global,
                        pulsar_events::builtin::MouseMoved { x, y, dx, dy },
                    );
                }
            }

            WindowEvent::MouseWheel { delta, .. } => {
                let (x, y) = match delta {
                    winit::event::MouseScrollDelta::LineDelta(x, y) => (f64::from(x), f64::from(y)),
                    // About 40 pixels is a notch on a precision touchpad.
                    winit::event::MouseScrollDelta::PixelDelta(p) => (p.x / 40.0, p.y / 40.0),
                };
                self.events.publish(
                    pulsar_events::gamma::Channel::Global,
                    pulsar_events::builtin::MouseWheel { x, y },
                );
            }

            // ── Mouse buttons — published as input events; a left click
            //    also captures the cursor ─────────────────────────────────────
            WindowEvent::MouseInput { state, button, .. } => {
                let index = match button {
                    winit::event::MouseButton::Left => 0,
                    winit::event::MouseButton::Right => 1,
                    winit::event::MouseButton::Middle => 2,
                    winit::event::MouseButton::Back => 3,
                    winit::event::MouseButton::Forward => 4,
                    winit::event::MouseButton::Other(n) => i64::from(n),
                };
                // With a free cursor, something on screen may take the press
                // (an on-screen button): gameplay does not see it then, and
                // the cursor stays free.
                let at = self.last_cursor.unwrap_or_default();
                if state == ElementState::Pressed {
                    let claimed = !self.cursor_captured
                        && self.last_cursor.is_some()
                        && engine_backend::scene::game_hooks::pointer_claimed(
                            &self.scene_store.read_traced().world,
                            at.0,
                            at.1,
                        );
                    self.held_input
                        .button_down(&self.events, index, claimed, at);
                    // A menu (`InputMode::Ui`) keeps the cursor free.
                    // So does a game whose player points with it.
                    if !claimed
                        && button == winit::event::MouseButton::Left
                        && !self.cursor_captured
                        && click_captures(&self.control)
                    {
                        self.capture_cursor(handle);
                    }
                } else {
                    self.held_input.button_up(&self.events, index, at);
                }
            }

            // ── Touch: every finger, the first also the pointer. A desktop's touch
            //    screen also arrives as mouse events, which are used there.
            WindowEvent::Touch(touch) if cfg!(any(target_os = "android", target_os = "ios")) => {
                self.on_touch(handle, touch);
            }

            // ── Render ────────────────────────────────────────────────────────
            WindowEvent::RedrawRequested => {
                profiling::profile_scope!("Game::Frame");
                // Frame markers drive the profiler's frame-time graph.
                let now = Instant::now();
                if let Some(last) = self.last_redraw.replace(now) {
                    profiling::record_frame(
                        "Game",
                        now.duration_since(last).as_secs_f32() * 1000.0,
                    );
                    // Video memory at this frame, while a recording asks for it.
                    engine_backend::services::vram_capture::sample_frame();
                }
                // The frame acquires its surface first (the wait for the
                // display), then `sample` runs: it advances the shared world's
                // SceneDB state, the render flushes its GPU mirror (Helio's scene join
                // reads the mirrored rows directly; same seam the editor
                // viewport renderer uses, binding the meshes that finished
                // loading so they upload with this frame, SceneDB#84), and
                // answers the camera. Camera precedence: a gameplay-pushed
                // bridge camera wins, then the SHARED world's (the view
                // target's camera, the best CameraComponent, a Camera-typed
                // entity), then the freecam. See `camera_selection`.
                let unfocused_interval = self.unfocused_interval();
                let frame_interval = self.frame_interval();
                let work = GpuWork::new(self.gpu.loss(), &self.scene_store);
                let scene_store = &self.scene_store;
                let bridge = &self.bridge;
                let view_targets = &self.view_targets;
                let pacer = &self.pacer;
                let pointer = &self.pointer;
                // A menu turns no view.
                let late_look = self.late_look
                    && self.control.input_mode() == InputMode::Game
                    && !self.control.input_locked();
                let time_scale = self.control.time_scale();
                // A spectator sees through the free camera.
                let spectating = self.control.is_spectating();
                // The first window, or any once that is closed.
                let tells_picture = self
                    .primary_window
                    .is_none_or(|first| first == handle || !self.windows.contains_key(&first));
                if let Some(gw) = self.windows.get_mut(&handle) {
                    // Lock wait, scene step and camera, for `frame_stats`.
                    let mut sampled = [std::time::Duration::ZERO; 3];
                    // Before the frame, so a hold it asks for (a surface that
                    // cannot be shown) replaces the cap's deadline.
                    if let Some(interval) = frame_interval {
                        gw.next_redraw = gw.cap.frame_drawn(interval, now);
                    }
                    // Every frame: a renderer built again starts without it.
                    let budget = gw.frame_budget(frame_interval, now);
                    gw.renderer.renderer.set_frame_budget(budget);
                    let drawn = gw.render(&work, pacer, pointer, time_scale, |renderer, turn| {
                        let started = Instant::now();
                        {
                            profiling::profile_scope!("Game::step_scene");
                            let mut store = scene_store.write_traced();
                            sampled[0] = started.elapsed();
                            renderer.step_scene(&mut store);
                        }
                        let stepped = Instant::now();
                        sampled[1] = stepped - started - sampled[0];
                        // The view as the last tick left it, turned by the mouse
                        // motion no tick has consumed yet (`late_look`).
                        profiling::profile_scope!("Game::camera_for_frame");
                        let motion = crate::late_look::pending_motion(pointer, turn);
                        let store = scene_store.read_traced();
                        let view = view_targets.local_view();
                        let look = match (motion.filter(|_| late_look), view.target()) {
                            (Some(motion), Some(pawn)) if motion != [0.0; 2] => {
                                engine_backend::scene::game_hooks::pending_view_turn(
                                    &store.world,
                                    pawn,
                                    motion,
                                )
                            }
                            _ => None,
                        };
                        let camera = camera_for_frame_turned(
                            bridge.camera(handle),
                            &store,
                            view,
                            look.as_ref(),
                        );
                        let camera = camera.filter(|_| !spectating);
                        if look.is_some() {
                            crate::latency::look_shown(pointer.take_unshown_motion());
                        }
                        sampled[2] = stepped.elapsed();
                        camera
                    });
                    if drawn.is_none() {
                        return;
                    }
                    gw.finish_stats(sampled);
                    if tells_picture && self.control.is_loading() {
                        let (is_building, is_settling) = gw.renderer.picture_pending();
                        self.control.tell_picture(is_building, is_settling);
                    }
                    // Asked of the window: one that never had focus gets no
                    // event saying so.
                    if let Some(interval) = unfocused_interval {
                        if !gw.window.has_focus() {
                            gw.next_redraw = gw.next_redraw.max(now + interval);
                        }
                    }
                }
            }

            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.in_background {
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        }
        // The event loop has pumped its queue: how long raw motion waited for
        // it, and the free camera takes it.
        if self.pointer.has_raw_feed() {
            self.pointer.handled_motion();
            if let Some((dx, dy)) = self.pointer.take_view_motion() {
                self.drive_freecam(dx, dy);
            }
        }
        if !self.follow_device_loss(event_loop) {
            // The simulation goes on without a device, and may end the game.
            self.follow_quit(event_loop);
            return;
        }
        self.follow_game_control(event_loop);
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;

        // Advance every window's freecam and request a redraw for the ones
        // that are due; sleep until the earliest of the rest instead of
        // spinning.
        let mut wake: Option<Instant> = None;
        // The free camera stands down only while a possessed pawn's camera is
        // the view: a pawn with no camera leaves the view to the free camera.
        // A menu suspends it too.
        let suspended = self.control.input_mode() == InputMode::Ui
            || (self.control.input_locked() && !self.control.is_ejected())
            || (!self.control.is_spectating()
                && self.possession.is_possessed()
                && view_target_drives_camera(
                    &self.scene_store.read_traced(),
                    self.view_targets.local(),
                ));
        let work = GpuWork::new(self.gpu.loss(), &self.scene_store);
        let spectator = self.control.take_spectator_start();
        for (handle, gw) in &mut self.windows {
            if let Some(start) = spectator {
                gw.freecam.start_spectating(start);
            }
            gw.freecam.set_suspended(suspended);
            gw.freecam.fly(dt, &gw.renderer);
            if self.primary_window == Some(*handle) {
                let pushed = self
                    .bridge
                    .camera(*handle)
                    .filter(|_| !self.control.is_spectating());
                let camera = pushed.unwrap_or_else(|| gw.freecam.to_render_camera());
                self.free_view.set(camera.pose());
            }
            // A surface that could not be made on the way back to the
            // foreground: a redraw would only spin without it.
            if gw.surface.is_none() && now >= gw.next_redraw {
                work.run(|| gw.restore_surface(&self.gpu.instance));
            }
            if now >= gw.next_redraw && gw.surface.is_some() {
                gw.window.request_redraw();
            } else {
                wake = Some(wake.map_or(gw.next_redraw, |w| w.min(gw.next_redraw)));
            }
        }
        event_loop.set_control_flow(match wake {
            // Since the look above.
            _ if work.is_lost() => ControlFlow::Poll,
            Some(at) => ControlFlow::WaitUntil(at),
            None => ControlFlow::Wait,
        });
    }
}

// ── Helpers ───────────────────────────────────────────────────────────────────

/// Project setting `graphics.frame_rate_cap`: frames a second, 0 for none.
fn project_frame_rate_cap() -> u32 {
    match engine_state::settings::global_config().get(
        engine_state::settings::NS_PROJECT,
        "graphics",
        "frame_rate_cap",
    ) {
        Ok(engine_state::settings::ConfigValue::Int(fps)) => fps.clamp(0, 1000) as u32,
        _ => 0,
    }
}

/// The time between frames at `fps` frames a second; `None` for 0.
fn cap_interval(fps: u32) -> Option<std::time::Duration> {
    (fps > 0).then(|| std::time::Duration::from_secs(1) / fps)
}

/// The simulation rate: project setting `simulation.tick_rate_hz`, or 0 for
/// the primary display's refresh rate, clamped to 60..=240.
fn tick_rate_hz(event_loop: &ActiveEventLoop) -> f64 {
    let configured = match engine_state::settings::global_config().get(
        engine_state::settings::NS_PROJECT,
        "simulation",
        "tick_rate_hz",
    ) {
        Ok(engine_state::settings::ConfigValue::Int(hz)) => hz,
        _ => 0,
    };
    if configured > 0 {
        return configured.clamp(30, 1000) as f64;
    }
    event_loop
        .primary_monitor()
        .and_then(|monitor| monitor.refresh_rate_millihertz())
        .map_or(60.0, |millihertz| (f64::from(millihertz) / 1000.0).round())
        .clamp(60.0, 240.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_captures_only_in_the_game_mode_with_a_cursor_that_is_not_free() {
        let control = GameControl::default();
        assert!(click_captures(&control));
        control.set_cursor_free(true);
        assert!(!click_captures(&control));
        control.set_cursor_free(false);
        control.set_input_mode(InputMode::Ui);
        assert!(!click_captures(&control));
    }

    #[test]
    fn a_hold_takes_a_free_cursor_and_is_let_go_once() {
        assert_eq!(held_step(true, false, false), HeldStep::Hold);
        assert_eq!(held_step(true, true, true), HeldStep::Keep);
        assert_eq!(held_step(false, true, true), HeldStep::LetGo);
        assert_eq!(held_step(false, false, false), HeldStep::Keep);
        // Mouse-look stays captured through a hold and after it.
        assert_eq!(held_step(true, false, true), HeldStep::Keep);
        assert_eq!(held_step(false, false, true), HeldStep::Keep);
    }

    #[test]
    fn a_held_cursor_goes_back_only_under_a_focused_window() {
        let held = Some(HeldCursor {
            at: Some((12.0, 34.0)),
        });
        assert_eq!(restore_position(held, true), Some((12.0, 34.0)));
        assert_eq!(restore_position(held, false), None);
        assert_eq!(restore_position(None, true), None);
        assert_eq!(restore_position(Some(HeldCursor { at: None }), true), None);
    }
}
