//! The headset's session: one thread, paced by the headset, that tracks,
//! draws both eyes and submits them.

mod eyes;
mod mirror;
mod report;
mod timing;
mod turns;

use timing::{Part, Timing};
use turns::Turns;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _};
use editor_task_queue::{ServiceDescription, TaskContext, ThreadRole};
use engine_backend::services::gpu_renderer::GpuRenderer;
use engine_backend::services::render_runtimes::{DrivenRuntime, RuntimeDescription, UpdateMode};
use glam::DVec3;
use helio_xr::{SessionEvent, XrInput, XrSession, XrSwapchain};
use parking_lot::Mutex;
use pulsar_vr::controls::Bindings;
use pulsar_vr::{xr, Pose};

use crate::boot::{self, Booted};
use crate::rig::Rig;
use crate::shared;

/// What a session starts from.
pub struct SessionSetup {
    /// The editor's viewport renderer: the eyes draw its level, with its
    /// pipeline.
    pub viewport: Arc<std::sync::Mutex<GpuRenderer>>,
    /// Where the user appears: the head's position and the way it looks.
    pub eye: DVec3,
    pub yaw: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Idle,
    Running { worn: bool },
    Failed(String),
}

static STATE: Mutex<State> = Mutex::new(State::Idle);
static STOP: AtomicBool = AtomicBool::new(false);

pub(crate) fn state() -> State {
    STATE.lock().clone()
}

/// Wait, up to `patience`, for a running session to be over: a replacement
/// GPU is made once the lost one's session is gone.
pub(crate) fn wait_until_over(patience: Duration) {
    let start = Instant::now();
    while matches!(state(), State::Running { .. }) && start.elapsed() < patience {
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// How long a runtime asked to end the session may take.
const EXIT_PATIENCE: Duration = Duration::from_secs(3);

/// Enter VR. Fails without a GPU made through OpenXR, or while a session
/// runs; errors after that end the session and show in [`crate::status`].
pub fn start(setup: SessionSetup) -> anyhow::Result<()> {
    let booted = boot::booted().context("the GPU was not made through OpenXR")?;
    if booted.lost() {
        bail!("the GPU made through OpenXR was lost");
    }
    {
        let mut state = STATE.lock();
        if matches!(*state, State::Running { .. }) {
            bail!("a VR session is already running");
        }
        *state = State::Running { worn: false };
    }
    STOP.store(false, Ordering::Release);
    shared::clear();
    let description = ServiceDescription::new("VR headset", "vr", "vr-headset", ThreadRole::Render)
        .owner("pulsar_vr_runtime")
        // The runtime holds the loop while the headset sleeps.
        .no_heartbeat();
    let started = editor_task_queue::spawn_service(description, move |task| {
        let ending = Ending;
        let result = run(&booted, setup, task);
        // Before the state says it is over: whoever waits for that may close
        // the connection this GPU holds.
        drop(booted);
        std::mem::forget(ending);
        shared::clear();
        *STATE.lock() = match &result {
            Ok(()) => State::Idle,
            Err(error) => {
                tracing::error!("The VR session ended: {error:#}");
                State::Failed(format!("{error:#}"))
            }
        };
        result.map_err(|error| format!("{error:#}"))
    });
    if let Err(error) = started {
        *STATE.lock() = State::Idle;
        return Err(error).context("starting the VR thread");
    }
    Ok(())
}

/// Dropped only by a panic unwinding the session: the session is over all the
/// same.
struct Ending;

impl Drop for Ending {
    fn drop(&mut self) {
        shared::clear();
        *STATE.lock() = State::Failed("the VR thread stopped; see its log".to_owned());
    }
}

/// Leave VR. The session ends within a few frames.
pub fn stop() {
    STOP.store(true, Ordering::Release);
}

/// The runtime's `time` on the profiler's clock, where it can be converted.
fn display_unix_ns(booted: &Booted, time: openxr::Time) -> Option<u64> {
    #[cfg(windows)]
    {
        let counter = booted.xr.performance_counter(time)?;
        Some(engine_backend::services::gpu_clock::unix_of_host_counter(
            u64::try_from(counter).ok()?,
        ))
    }
    #[cfg(not(windows))]
    {
        let _ = (booted, time);
        None
    }
}

fn run(booted: &Booted, setup: SessionSetup, task: &TaskContext) -> anyhow::Result<()> {
    // The profiler's lane for this thread.
    profiling::set_thread_name("VR headset");
    report::declare_scopes();
    let mut reported = report::Report::default();
    task.set_phase("Creating the session");
    let instance = &booted.xr.instance;
    let mut input = XrInput::new(instance).context("declaring controller input")?;
    let mut session = XrSession::create(
        instance,
        booted.xr.system,
        &booted.instance,
        &booted.device,
        &booted.queue,
    )
    .context("creating the OpenXR session")?;
    input
        .attach(&session.session)
        .context("attaching controller input")?;
    let mut swapchain = XrSwapchain::create(
        &booted.device,
        &session.session,
        session.width,
        session.height,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    )
    .context("creating the headset's images")?;
    if swapchain.array_size < 2 {
        bail!("the runtime offers no two-layer images, which each eye needs");
    }
    tracing::info!(
        width = swapchain.width,
        height = swapchain.height,
        format = ?swapchain.format,
        "VR session created"
    );

    let runtime = DrivenRuntime::register(RuntimeDescription {
        label: "Headset (both eyes)".into(),
        origin: pulsar_plugins::engine_origin!(),
        scene_label: "the level".into(),
        priority: 20,
        mode: UpdateMode::Always,
    });
    runtime.set_size(swapchain.width, swapchain.height);
    task.set_phase("Preparing the eyes' renderers");
    let gpu = eyes::Gpu {
        device: &booted.device,
        queue: &booted.queue,
    };
    let mut eyes = eyes::Eyes::new(
        &setup.viewport,
        gpu,
        [swapchain.width, swapchain.height],
        swapchain.format,
    )
    .context("creating the eyes' renderers")?;
    let turns = Turns::new();
    // From the first frame the headset shows, the viewport shows its left
    // eye and the other viewports wait. Dropped with this function, however
    // it ends.
    let claim =
        engine_backend::services::render_runtimes::global().claim_for_headset(&setup.viewport);
    let mut mirror = mirror::Mirror::new(claim, gpu, [swapchain.width, swapchain.height]);

    let mut bindings = Bindings::default();
    let mut preferences =
        pulsar_settings::editor::vr::Watch::new(engine_state::settings::global_config());
    let mut timing = Timing::default();
    let mut rig: Option<Rig> = None;
    let mut last_frame = Instant::now();
    let mut leaving: Option<Instant> = None;
    task.set_phase("Waiting for the headset");
    loop {
        if (STOP.load(Ordering::Acquire) || task.is_cancelled()) && leaving.is_none() {
            leaving = Some(Instant::now());
            // Refused while the session is not running; then there is
            // nothing to wait for.
            if session.request_exit().is_err() {
                return Ok(());
            }
        }
        if leaving.is_some_and(|since| since.elapsed() > EXIT_PATIENCE) {
            tracing::warn!("The runtime did not end the VR session in time");
            return Ok(());
        }
        match session.poll_events().context("reading OpenXR events")? {
            Some(SessionEvent::Exit) => return Ok(()),
            Some(SessionEvent::LossPending) => bail!("the VR runtime went away"),
            _ => {}
        }
        if booted.lost() {
            bail!("the GPU was lost");
        }
        if !session.session_begun {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }

        // One headset frame, from the runtime's pacing wait to its submission.
        profiling::profile_scope!("VR::frame");
        let waiting = Instant::now();
        let frame = {
            profiling::profile_scope!("VR::wait for headset (xrWaitFrame)");
            session.wait_frame().context("waiting for the headset")?
        };
        let began = Instant::now();
        timing.add(Part::Pace, waiting.elapsed());
        reported.asked(
            u64::try_from(frame.predicted_display_period.as_nanos()).unwrap_or(0),
            frame.should_render,
            || display_unix_ns(booted, frame.predicted_display_time),
        );
        timing.asked(
            frame.predicted_display_time.as_nanos(),
            frame.predicted_display_period.as_nanos(),
        );
        turns
            .with_queue(&mut timing, || {
                profiling::profile_scope!("VR::xrBeginFrame");
                session.begin_frame()
            })
            .context("beginning a headset frame")?;
        let time = frame.predicted_display_time;
        let dt = last_frame.elapsed().as_secs_f64().min(0.1);
        last_frame = Instant::now();
        let worn = session.is_focused();
        if state() != (State::Running { worn }) {
            *STATE.lock() = State::Running { worn };
            task.set_phase(if worn {
                "Drawing to the headset"
            } else {
                "Waiting for the headset"
            });
        }

        let mut shown = Vec::new();
        if frame.should_render {
            let (flags, views) = {
                profiling::profile_scope!("VR::locate eyes (xrLocateViews)");
                session
                    .locate_raw_views(time)
                    .context("locating the eyes")?
            };
            let tracked = flags.contains(
                openxr::ViewStateFlags::POSITION_VALID | openxr::ViewStateFlags::ORIENTATION_VALID,
            );
            if tracked && views.len() >= 2 {
                let controls = {
                    profiling::profile_scope!("VR::read controllers");
                    xr::read(&mut input, &session, time).context("reading the controllers")?
                };
                let head_in_stage = xr::head(&views);
                let rig =
                    rig.get_or_insert_with(|| Rig::aligned(setup.eye, setup.yaw, head_in_stage));
                let handedness = shared::handedness();
                let asked = bindings.update(controls.state, handedness);
                // Move first, so everything this frame is where it will be
                // seen.
                rig.navigation = preferences.current().navigation;
                rig.snap_turn(asked.snap_turn, rig.to_world(head_in_stage));
                rig.fly(asked.fly, asked.rise, rig.to_world(head_in_stage), dt);
                let head = rig.to_world(head_in_stage);
                let hands = controls.hands(|pose: Pose| rig.to_world(pose));
                shared::publish(
                    shared::Tracking {
                        head,
                        hands,
                        trigger: asked.trigger,
                        grab: asked.grab,
                        scroll: asked.scroll,
                        moving: shared::is_moving(
                            asked.fly * rig.navigation.flight_speed,
                            asked.rise * rig.navigation.vertical_speed,
                        ),
                        menu: asked.menu,
                        menu_stick: asked.menu_stick,
                    },
                    &asked,
                );

                if let Some(_frame) = runtime.begin_frame() {
                    let image = {
                        profiling::profile_scope!("VR::acquire headset image");
                        swapchain
                            .acquire_image()
                            .context("taking the headset's image")?
                    };
                    let overlay =
                        shared::overlay().map(|overlay| overlay.place_tracked(&hands, head));
                    let layer = |eye| {
                        swapchain
                            .layer_view(image, eye)
                            .context("the headset's image has no layer for an eye")
                    };
                    let targets = eyes::Targets {
                        eyes: [layer(0)?, layer(1)?],
                        size: [swapchain.width, swapchain.height],
                        format: swapchain.format,
                    };
                    turns.drawing(&mut timing, || {
                        {
                            profiling::profile_scope!("VR::record eyes");
                            eyes.draw(gpu, targets, &views, rig, overlay);
                        }
                        profiling::profile_scope!("VR::mirror");
                        mirror.update(gpu, targets);
                    });
                    for (eye, (total, passes)) in eyes.gpu_timings() {
                        timing.gpu(eye, total, &passes);
                    }
                    turns
                        .with_queue(&mut timing, || {
                            profiling::profile_scope!("VR::release headset image");
                            swapchain.present()
                        })
                        .context("releasing the headset's image")?;
                    shown = views;
                }
            }
        }
        let drawn = !shown.is_empty();
        turns
            .with_queue(&mut timing, || {
                profiling::profile_scope!("VR::xrEndFrame");
                session.end_frame(time, &swapchain, &shown)
            })
            .context("submitting the headset frame")?;
        reported.frame_over(began);
        if let Some(report) = timing.end_frame(drawn, Instant::now()) {
            // Only while worn: an unworn headset asks for frames at no
            // particular pace.
            if worn {
                tracing::info!("{report}");
            }
        }
        task.heartbeat();
    }
}
