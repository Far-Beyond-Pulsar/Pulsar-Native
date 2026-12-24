//! The game in a headset instead of a window: an OpenXR session, both eyes
//! drawn by the scene's own renderers, the head around the game's camera and
//! the controllers as a gamepad.
//!
//! The game's camera is the player's head (`pulsar_vr::seat`): where gameplay
//! puts and turns it is where the player is, and what the player does in their
//! room is added around that. Only the camera's heading is taken, so the
//! horizon stays level. The player is seated again, facing the camera's way,
//! when a level loads and when the game gets the headset back.
//!
//! The host calls [`HeadsetGame::turn`] in a loop from the thread that pumps
//! the platform's events; a turn that draws is paced by the headset. While the
//! headset is not being used (taken off, the system's menu over the game, the
//! app paused) the game does not simulate.

mod gpu;

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _};
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::services::render_runtimes::{
    self, DrivenRuntime, RuntimeDescription, UpdateMode,
};
use engine_backend::subsystems::render::{
    DeviceOwner, FrameProjection, FrameView, PipelineBuildMode, SceneRenderer, SceneRendererOptions,
};
use glam::DVec3;
use helio_xr::SessionEvent;
use pulsar_component_lifecycle::ViewPose;
use pulsar_vr::seat::{level_facing, Seat};
use pulsar_vr::xr;

use crate::camera_selection::camera_for_frame_turned;
use crate::freecam::FreeCam;
use crate::game_control::{GameControl, LevelEvent};
use crate::render_camera::RenderCamera;
use crate::tick::TickLoop;
use crate::window::{WindowBridge, WindowCommand, WindowHandle};
use gpu::HeadsetGpu;

/// The nearest an eye draws, metres: hands and what they hold come close.
const NEAR: f32 = 0.03;
/// Simulation ticks a second unless the project says otherwise: the lowest
/// rate headsets refresh at.
const TICK_RATE_HZ: f64 = 72.0;
/// How long the runtime may take to end a session it was asked to.
const EXIT_PATIENCE: Duration = Duration::from_secs(3);
/// The profiler stream the headset's frames are marked in.
const STREAM: &str = "Game";

/// What the host does after [`HeadsetGame::turn`].
#[derive(Debug, PartialEq, Eq)]
pub enum Turn {
    /// A frame went to the headset, which paces the next one: call again at
    /// once.
    Frame,
    /// There is no session to draw in yet, or any more: wait a little.
    Wait,
    /// The game is over.
    Over,
}

/// The game and the headset it runs in.
pub struct HeadsetGame {
    /// Left, then right. Declared before `gpu`: dropped before the device.
    eyes: [SceneRenderer; 2],
    runtime: DrivenRuntime,
    gpu: HeadsetGpu,

    control: GameControl,
    events: pulsar_events::EventHub,
    scene: engine_backend::scene::SharedScene,
    view_targets: crate::view_target::ViewTargets,
    head_view: crate::head_view::HeadView,
    bridge: Arc<WindowBridge>,
    view: WindowHandle,
    running: Arc<std::sync::atomic::AtomicBool>,
    tick: Option<std::thread::JoinHandle<()>>,

    /// The view while the level has no camera: the editor's saved one.
    freecam: FreeCam,
    /// Where the player is seated; `None` until the next tracked frame.
    seat: Option<Seat>,
    pad: pulsar_vr::gamepad::Pad,
    focused: bool,
    /// The system paused the app.
    paused: bool,
    /// When the session was asked to end.
    leaving: Option<Instant>,
    last_frame: Option<Instant>,
}

impl HeadsetGame {
    /// Start `game` (already set up) in the headset: load `content`, make the
    /// GPU through OpenXR and start the tick thread. `proxy` is the host's
    /// event loop, which game code's window requests go to.
    pub fn start(
        mut game: TickLoop,
        proxy: winit::event_loop::EventLoopProxy<WindowCommand>,
        content: pulsar_content::ContentRoot,
        title: &str,
    ) -> anyhow::Result<Self> {
        let (bridge, view) = game.prepare_session(proxy, &content);
        let gpu = HeadsetGpu::new(title)?;
        let scene = game.scene_store.clone();
        let size = [gpu.swapchain.width, gpu.swapchain.height];
        let eye = || {
            let mut renderer = SceneRenderer::new(
                Arc::new(gpu.device.clone()),
                Arc::new(gpu.queue.clone()),
                &scene,
                size[0],
                size[1],
                gpu.swapchain.format,
                SceneRendererOptions {
                    pipeline_build: PipelineBuildMode::Background,
                    ..SceneRendererOptions::game(DeviceOwner::Renderer, false)
                },
            );
            renderer.set_profiler_stream(STREAM);
            renderer
        };
        // One eye after the other; the two keep their own history.
        let eyes = [eye(), eye()];
        let runtime = DrivenRuntime::register(RuntimeDescription {
            label: "Headset (both eyes)".into(),
            origin: pulsar_plugins::engine_origin!(),
            scene_label: "game".into(),
            priority: 10,
            mode: UpdateMode::Always,
        });
        runtime.set_size(size[0], size[1]);

        let configured = engine_state::settings::global_config().get(
            engine_state::settings::NS_PROJECT,
            "simulation",
            "tick_rate_hz",
        );
        let rate = match configured {
            Ok(engine_state::settings::ConfigValue::Int(hz)) if hz > 0 => hz.clamp(30, 1000) as f64,
            _ => TICK_RATE_HZ,
        };
        game.set_tick_rate_hz(rate);
        tracing::info!(tick_rate_hz = rate, "Simulation tick rate");

        let control = game.control();
        // Nothing simulates until the headset gives the game focus.
        control.set_in_background(true);
        let events = game.events.clone();
        let view_targets = game.view_targets();
        let head_view = game.head_view();
        let running = Arc::clone(&game.running_flag);
        let tick = Some(crate::windowed_app::spawn_tick_thread(game));
        Ok(Self {
            eyes,
            runtime,
            gpu,
            control,
            events,
            scene,
            view_targets,
            head_view,
            bridge,
            view,
            running,
            tick,
            freecam: FreeCam::default(),
            seat: None,
            pad: Default::default(),
            focused: false,
            paused: false,
            leaving: None,
            last_frame: None,
        })
    }

    /// The system paused or resumed the app. The session states say what is
    /// shown; this stops the simulation at once.
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        self.follow_attention();
    }

    pub fn memory_warning(&mut self) {
        engine_backend::scene::respond_to_low_memory(&mut self.scene.write_traced().world);
    }

    /// Handle the session's events and, while there is a session, draw one
    /// frame. An error ends the game.
    pub fn turn(&mut self) -> anyhow::Result<Turn> {
        self.follow_game_control();
        if self.control.quit_requested() && self.leaving.is_none() {
            self.leaving = Some(Instant::now());
            // Refused while no session runs; then there is nothing to wait
            // for.
            if self.gpu.session.request_exit().is_err() {
                return Ok(Turn::Over);
            }
        }
        if self
            .leaving
            .is_some_and(|since| since.elapsed() > EXIT_PATIENCE)
        {
            tracing::warn!("The runtime did not end the headset session in time");
            return Ok(Turn::Over);
        }
        // One state change a call: take them all.
        while let Some(event) = self
            .gpu
            .session
            .poll_events()
            .context("reading OpenXR events")?
        {
            match event {
                SessionEvent::Exit => return Ok(Turn::Over),
                SessionEvent::LossPending => bail!("the headset's runtime went away"),
                _ => {}
            }
        }
        if self.gpu.loss.is_lost() {
            bail!("the GPU was lost");
        }
        self.follow_attention();
        if !self.gpu.session.session_begun {
            return Ok(Turn::Wait);
        }
        self.frame()?;
        Ok(Turn::Frame)
    }

    /// Simulate only while the player is in the game, and let go of the
    /// controllers when they are not.
    fn follow_attention(&mut self) {
        let focused =
            self.gpu.session.session_begun && self.gpu.session.is_focused() && !self.paused;
        if focused == self.focused {
            return;
        }
        self.focused = focused;
        self.control.set_in_background(!focused);
        if focused {
            self.seat = None;
            tracing::info!("The game has the headset");
        } else {
            for (control, value) in self.pad.release() {
                publish_pad(&self.events, control, value);
            }
            tracing::info!("The game does not have the headset");
        }
    }

    fn follow_game_control(&mut self) {
        for event in self.control.take_level_events() {
            match event {
                LevelEvent::Begun { .. } | LevelEvent::Failed { .. } => {
                    for eye in &mut self.eyes {
                        eye.follow_level_pipeline();
                    }
                }
                LevelEvent::Loaded {
                    level,
                    editor_camera,
                } => {
                    if let Some(camera) = FreeCam::for_level(&level, editor_camera) {
                        self.freecam = camera;
                    }
                    self.seat = None;
                }
            }
        }
    }

    /// One headset frame, from the runtime's pacing wait to its submission.
    fn frame(&mut self) -> anyhow::Result<()> {
        profiling::profile_scope!("Game::headset_frame");
        let now = Instant::now();
        if let Some(last) = self.last_frame.replace(now) {
            profiling::record_frame(STREAM, now.duration_since(last).as_secs_f32() * 1000.0);
        }
        let frame = self
            .gpu
            .session
            .wait_frame()
            .context("waiting for the headset")?;
        self.gpu
            .session
            .begin_frame()
            .context("beginning a headset frame")?;
        let time = frame.predicted_display_time;
        let mut shown = Vec::new();
        if frame.should_render {
            let (flags, views) = self
                .gpu
                .session
                .locate_raw_views(time)
                .context("locating the eyes")?;
            let tracked = flags.contains(
                openxr::ViewStateFlags::POSITION_VALID | openxr::ViewStateFlags::ORIENTATION_VALID,
            );
            if tracked && views.len() >= 2 {
                self.read_controllers(time)?;
                if self.draw(&views)? {
                    shown = views;
                }
            }
        }
        self.gpu
            .session
            .end_frame(time, &self.gpu.swapchain, &shown)
            .context("submitting the headset frame")?;
        Ok(())
    }

    /// Publish what the controllers changed.
    fn read_controllers(&mut self, time: openxr::Time) -> anyhow::Result<()> {
        let controls = xr::read(&mut self.gpu.input, &self.gpu.session, time)
            .context("reading the controllers")?;
        if self.focused {
            for (control, value) in self.pad.update(controls.state) {
                publish_pad(&self.events, control, value);
            }
        }
        Ok(())
    }

    /// Step the scene once and draw it into both eyes' layers. `false` when
    /// the runtime is paused and nothing was drawn.
    fn draw(&mut self, views: &[openxr::View]) -> anyhow::Result<bool> {
        let Some(_frame) = self.runtime.begin_frame() else {
            return Ok(false);
        };
        let _span = self.runtime.task().span().entered();
        let image = self
            .gpu
            .swapchain
            .acquire_image()
            .context("taking the headset's image")?;
        {
            let _drawing = render_runtimes::global().drawing();
            {
                profiling::profile_scope!("Game::step_scene");
                self.eyes[0].step_scene(&mut self.scene.write_traced());
            }
            let camera = {
                let pushed = self.bridge.camera(self.view);
                let world = {
                    let store = self.scene.read_traced();
                    camera_for_frame_turned(pushed, &store, self.view_targets.local(), None)
                };
                // No game camera: the view saved with the level.
                world.unwrap_or_else(|| saved_view(&mut self.freecam, &mut self.eyes[0]))
            };
            let up = self.eyes[0]
                .camera_ground(camera.position)
                .up
                .unwrap_or(DVec3::Y);
            let anchor = level_facing(
                camera.position,
                camera.forward.as_dvec3(),
                camera.up.as_dvec3(),
                up,
            );
            let head = xr::head(views);
            let seat = *self.seat.get_or_insert_with(|| Seat::new(head));
            let looking = seat.to_world(anchor, head);
            self.head_view.set(ViewPose {
                position: looking.position.to_array(),
                forward: looking.forward().as_vec3().to_array(),
                up: looking.up().as_vec3().to_array(),
            });
            let size = [self.gpu.swapchain.width, self.gpu.swapchain.height];
            for (index, (eye, view)) in self.eyes.iter_mut().zip(views).enumerate() {
                let pose = seat.to_world(anchor, xr::view_pose(view));
                let prepared = eye.prepare_frame(
                    &FrameView {
                        eye: pose.position,
                        coordinate_space: camera.coordinate_space,
                        forward: pose.forward().as_vec3(),
                        up: pose.up().as_vec3(),
                        aspect: size[0] as f32 / size[1].max(1) as f32,
                        projection: FrameProjection::Eye {
                            projection: helio_xr::camera::projection_from_fov(view.fov, NEAR),
                            near: NEAR,
                            far: camera.far.max(NEAR * 2.0),
                        },
                        crop: None,
                    },
                    size,
                );
                let layer = self
                    .gpu
                    .swapchain
                    .layer_view(image, index as u32)
                    .context("the headset's image has no layer for an eye")?;
                if let Err(error) = eye.render(&prepared.camera, layer) {
                    tracing::error!(eye = index, "Render error: {error:?}");
                }
            }
        }
        self.gpu
            .swapchain
            .present()
            .context("releasing the headset's image")?;
        Ok(true)
    }

    /// Stop the tick thread and wait for it to end the session, before the
    /// GPU goes.
    pub fn finish(mut self) {
        self.running
            .store(false, std::sync::atomic::Ordering::SeqCst);
        if let Some(tick) = self.tick.take() {
            crate::windowed_app::join_tick_thread(tick, &self.running);
        }
    }
}

/// The level's saved view, standing on the ground there.
fn saved_view(freecam: &mut FreeCam, renderer: &mut SceneRenderer) -> RenderCamera {
    let ground = renderer.camera_ground(freecam.position());
    freecam.follow_ground(ground);
    freecam.to_render_camera()
}

fn publish_pad(events: &pulsar_events::EventHub, control: &str, value: f64) {
    events.publish(
        pulsar_events::gamma::Channel::Global,
        pulsar_events::builtin::GamepadChanged {
            control: control.to_owned(),
            value,
        },
    );
}
