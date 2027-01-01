//! The scheduler: one thread that draws every runtime in priority order, each
//! at its output's pace, and builds renderers on the task pool.
use crate::clock::Instant;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use super::headset::Share;
use super::runtime::Runtime;
use super::{global, FrameTarget, RenderRuntimes, RuntimeState};

/// Raises the system timer resolution to 1 ms while held.
///
/// The scheduler paces frames by sleeping on a condvar until the next is due.
/// On Windows that sleep wakes on the system timer tick, 15.625 ms by default:
/// every frame was held to the next tick, so the viewport drew at 64 Hz on any
/// display faster than that, with the render thread idle for a third of the
/// time (a captured profile: frames exactly 15.5 to 15.6 ms apart, 9.6 ms of
/// work in each). Other engines and Chromium raise it the same way. Since Windows 10
/// 2004 the request applies to this process only.
struct FineTimerResolution;

impl FineTimerResolution {
    #[cfg(windows)]
    const PERIOD_MS: u32 = 1;

    fn acquire() -> Self {
        #[cfg(windows)]
        // SAFETY: a plain winmm call; paired with `timeEndPeriod` in `drop`.
        unsafe {
            windows::Win32::Media::timeBeginPeriod(Self::PERIOD_MS);
        }
        Self
    }
}

impl Drop for FineTimerResolution {
    fn drop(&mut self) {
        #[cfg(windows)]
        // SAFETY: ends the period `acquire` began.
        unsafe {
            windows::Win32::Media::timeEndPeriod(Self::PERIOD_MS);
        }
    }
}

/// How often a headset's viewport shows its picture.
const MIRROR_EVERY: Duration = Duration::from_millis(33);
/// How often a runtime waiting on a headset looks again.
const HEADSET_CHECK: Duration = Duration::from_millis(100);

/// How soon a runtime whose frames are still on the GPU looks again.
const GPU_BEHIND_CHECK: Duration = Duration::from_millis(1);
/// How soon a heavy runtime that stood aside for an interactive one looks again.
const YIELD_CHECK: Duration = Duration::from_millis(8);
/// The scheduler's longest sleep when nothing is due.
const IDLE_WAIT: Duration = Duration::from_millis(250);
/// How soon a runtime whose renderer another thread holds (the editor UI
/// reading the camera or feeding selections) looks again.
const LOCKED_CHECK: Duration = Duration::from_millis(1);

/// The turn of a runtime whose renderer is locked. A build in flight wakes the
/// scheduler when it is done; anyone else holds the renderer for microseconds
/// and wakes nobody, so treating it as idle stops the viewport for
/// [`IDLE_WAIT`].
fn locked_elsewhere(building: bool, now: Instant) -> Step {
    if building {
        return Step::Idle;
    }
    profiling::profile_scope!("render scheduler: renderer locked elsewhere");
    Step::DueAt(now + LOCKED_CHECK)
}

impl RenderRuntimes {
    /// The scheduler's loop.
    pub(super) fn run(&'static self, ctx: &editor_task_queue::TaskContext) {
        profiling::set_thread_name("Helio Runtimes");
        let _timer = FineTimerResolution::acquire();
        let mut plugin_generation = pulsar_plugins::generation();
        let mut memory = super::memory::Reporting::default();
        while !self.stop.load(Ordering::Acquire) {
            ctx.heartbeat();
            let generation = pulsar_plugins::generation();
            if generation != plugin_generation {
                plugin_generation = generation;
                self.destroy_disabled_owners();
            }
            let mut runtimes: Vec<Arc<Runtime>> = self
                .runtimes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            runtimes.sort_by_key(|runtime| {
                -runtime
                    .description
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .priority
            });
            let now = Instant::now();
            self.free_retired(&mut memory);
            self.report_memory(&mut memory, now);
            let mut next = now + IDLE_WAIT;
            let mut drew = false;
            let mut overdue = super::pacing::Overdue::new();
            let interactive = runtimes
                .iter()
                .filter(|runtime| runtime.is_interactive())
                .count();
            for runtime in &runtimes {
                match self.step(runtime, now, interactive) {
                    Step::Drew(at) => {
                        drew = true;
                        next = next.min(at);
                    }
                    Step::DueAt(at) => next = next.min(at),
                    Step::Overdue(waited, output, interval) => {
                        // Those not picked look again shortly.
                        next = next.min(now + YIELD_CHECK);
                        overdue.offer(waited, (runtime, output, interval));
                    }
                    Step::Idle => {}
                }
            }
            // After every other frame of the pass, one that stood aside too long.
            if let Some((runtime, output, interval)) = overdue.take() {
                if let Step::Drew(at) = self.turn(runtime, &output, Instant::now(), interval, None)
                {
                    drew = true;
                    next = next.min(at);
                }
            }
            ctx.set_idle(!drew && runtimes.iter().all(|r| r.state() != RuntimeState::Running));
            self.sleep_until(next);
        }
    }

    fn sleep_until(&self, until: Instant) {
        // Named so that a gap between frames shows what the thread was doing.
        profiling::profile_scope!("render scheduler: idle wait");
        let (flag, condvar) = &self.wake;
        let mut woken = flag.lock().unwrap_or_else(|e| e.into_inner());
        while !*woken {
            let now = Instant::now();
            if now >= until {
                break;
            }
            woken = condvar
                .wait_timeout(woken, until - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        *woken = false;
    }

    fn destroy_disabled_owners(&self) {
        let mut runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
        runtimes.retain(|runtime| {
            let origin = runtime
                .description
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .origin;
            let keep = pulsar_plugins::origin_enabled(origin);
            if !keep {
                runtime
                    .task
                    .context()
                    .warn("destroyed: the plugin that owns it is no longer enabled");
                runtime.set_state(RuntimeState::Stopped);
                runtime.task.finish();
            }
            keep
        });
    }

    /// One runtime's turn in a pass.
    /// `interactive` is how many runtimes are being used right now (this one
    /// included when it is one).
    fn step(&self, runtime: &Arc<Runtime>, now: Instant, interactive: usize) -> Step {
        let held = runtime
            .held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match held {
            Some(RuntimeState::Paused) => {
                // A failure stays readable: its owner may pause before it
                // has looked.
                if !matches!(runtime.state(), RuntimeState::Failed(_)) {
                    runtime.set_state(RuntimeState::Paused);
                }
                return Step::Idle;
            }
            Some(RuntimeState::Stopped) => {
                if runtime.state() != RuntimeState::Stopped {
                    if let Ok(mut renderer) = runtime.renderer.try_lock() {
                        renderer.release_gpu_resources();
                        runtime.set_state(RuntimeState::Stopped);
                        runtime.task.context().info("stopped: GPU resources freed");
                    }
                }
                return Step::Idle;
            }
            _ => {}
        }
        let Some(output) = runtime
            .output
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        else {
            return Step::Idle;
        };
        if output.is_lost() {
            // Nothing made on that device works again, and holding it keeps
            // the dead device and all it allocated. A hidden viewport would
            // otherwise keep them until it next drew.
            if !super::memory::free(&runtime.renderer) {
                return Step::DueAt(now + HEADSET_CHECK);
            }
            crate::services::gpu_clock::forget(&output.device());
            runtime.in_flight.reset();
            if runtime.state() != RuntimeState::Lost {
                runtime
                    .task
                    .context()
                    .error("the output's GPU device was lost");
                runtime.set_state(RuntimeState::Lost);
            }
            let mut held = runtime.output.lock().unwrap_or_else(|e| e.into_inner());
            if held.as_ref().is_some_and(|now| Arc::ptr_eq(now, &output)) {
                *held = None;
            }
            return Step::Idle;
        }
        if matches!(
            runtime.state(),
            RuntimeState::Lost | RuntimeState::Failed(_)
        ) {
            return Step::Idle;
        }
        let (width, height) = output.size();
        if width == 0 || height == 0 {
            return Step::Idle;
        }
        if let Some(step) = self.hidden_step(runtime, now) {
            return step;
        }
        // While a headset draws, only its viewport shows anything, and that
        // is the headset's picture: nothing else draws or builds.
        let share = self.headset_share(&runtime.renderer);
        if matches!(share, Share::Wait) {
            return Step::DueAt(now + HEADSET_CHECK);
        }
        // A build in flight holds the renderer: nothing to do until it is done.
        let Ok(needs_build) = runtime
            .renderer
            .try_lock()
            .map(|mut renderer| renderer.needs_build())
        else {
            return locked_elsewhere(runtime.building.load(Ordering::Acquire), now);
        };
        if needs_build {
            // A first build, the one after a stop or a pipeline swap
            // compiles pipelines: a pooled task, so the other
            // runtimes keep drawing (the one being rebuilt shows its last
            // frame meanwhile).
            self.build_in_background(runtime, &output);
            return Step::Idle;
        }
        if runtime.state() != RuntimeState::Running {
            runtime.set_state(RuntimeState::Running);
        }
        if !runtime.wants_frames() {
            runtime.set_quiet(true);
            return Step::Idle;
        }
        // The one frame policy (`pacing`): a visible viewport of a minimized
        // window sleeps, of a background window draws slowly, of a window in
        // use draws as fast as the GPU and `viewport.max_fps` let it.
        let windowed = runtime.is_windowed();
        let interval = if windowed {
            match super::pacing::current().pace(runtime.presence(), runtime.frame_kind()) {
                super::Pace::Asleep => {
                    runtime.set_quiet(true);
                    return Step::Idle;
                }
                super::Pace::Every(interval) => interval,
            }
        } else {
            output.frame_interval()
        };
        runtime.set_quiet(false);
        if let Err(at) = runtime.cadence().due(now, interval) {
            return Step::DueAt(at);
        }
        if !output.ready() {
            // Its last frame's readback is still on the GPU.
            return Step::DueAt(now + GPU_BEHIND_CHECK);
        }
        if !runtime.in_flight.has_room(&output.device()) {
            // The GPU is behind: look again shortly instead of queueing more.
            return Step::DueAt(now + GPU_BEHIND_CHECK);
        }
        let mirrored = match share {
            Share::Mirror(picture) => Some(picture),
            _ => None,
        };
        // One thread draws every runtime: a heavy one that is not being used
        // gives way to one that is, for a bounded time (`pacing::heavy_turn`).
        // Only viewports do: a capture draws when asked, and a headset's mirror
        // takes its pointer input. Asked last, so only a frame that could draw
        // now is ever offered as overdue.
        if windowed && mirrored.is_none() {
            let own = runtime.is_interactive();
            let since = runtime.cadence().since_drawn(now);
            let cost = Duration::from_micros(runtime.frame_us.load(Ordering::Relaxed));
            match super::pacing::heavy_turn(cost, own, interactive - usize::from(own), since) {
                super::pacing::HeavyTurn::Draw => {}
                super::pacing::HeavyTurn::StandAside => return Step::DueAt(now + YIELD_CHECK),
                super::pacing::HeavyTurn::Overdue(waited) => {
                    return Step::Overdue(waited, output, interval)
                }
            }
        }
        self.turn(runtime, &output, now, interval, mirrored)
    }

    /// Draw a runtime that is due, and say when it is next.
    fn turn(
        &self,
        runtime: &Arc<Runtime>,
        output: &Arc<dyn FrameTarget>,
        now: Instant,
        interval: Duration,
        mirrored: Option<super::Picture>,
    ) -> Step {
        // This thread draws every runtime: one that panics (a GPU dying under
        // it, a faulty pass) must not take the others with it.
        let mirroring = mirrored.is_some();
        let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.draw(runtime, output, now, interval, mirrored)
        }));
        match drawn {
            Err(panic) => {
                after_panic(
                    runtime,
                    output,
                    why_panicked(&*panic, "drawing a frame panicked"),
                );
                return Step::Idle;
            }
            // Its owner took the renderer meanwhile: the turn is still owed.
            Ok(false) => return Step::DueAt(now + LOCKED_CHECK),
            Ok(true) => {}
        }
        if mirroring {
            // Its own steady pace, focused or not: the pointer events a
            // headset's controllers send are taken in these frames.
            return Step::Drew(now + MIRROR_EVERY.max(output.frame_interval()));
        }
        // Next due one frame on, at the pace the frame just drawn decided.
        let interval = if runtime.is_windowed() {
            match super::pacing::current().pace(runtime.presence(), runtime.frame_kind()) {
                super::Pace::Asleep => IDLE_WAIT,
                super::Pace::Every(interval) => interval,
            }
        } else {
            output.frame_interval()
        };
        Step::Drew(runtime.cadence().next(interval).unwrap_or(now + interval))
    }

    /// A hidden tab's turn when `viewport.hidden_release_seconds` is set, or a
    /// game plays in the editor (`play`): it
    /// frees its renderer's GPU resources once hidden that long and builds
    /// nothing until it is shown (the scene stays; showing it builds the
    /// renderer again on the task pool). `None`: the normal path.
    fn hidden_step(&self, runtime: &Arc<Runtime>, now: Instant) -> Option<Step> {
        if !runtime.is_windowed() {
            return None;
        }
        let visible = super::play::shown(
            runtime.visible.load(Ordering::Acquire),
            runtime.presence().focused,
        );
        // Another runtime that is shown may draw the same renderer.
        let shared_with_shown = !visible
            && self
                .runtimes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .any(|other| {
                    !Arc::ptr_eq(other, runtime)
                        && Arc::ptr_eq(&other.renderer, &runtime.renderer)
                        && other.visible.load(Ordering::Acquire)
                });
        if shared_with_shown {
            return None;
        }
        let built = match runtime.renderer.try_lock() {
            Ok(renderer) => renderer.is_initialized(),
            Err(_) => return None,
        };
        let step = super::play::applied(super::pacing::current()).hidden_step(
            visible,
            built,
            &mut runtime
                .hidden_since
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
            now,
        );
        match step {
            super::pacing::HiddenStep::Normal => None,
            super::pacing::HiddenStep::ReleaseAt(at) => {
                // Hidden but built: it draws nothing, and wakes to free itself.
                runtime.set_quiet(true);
                Some(Step::DueAt(at))
            }
            super::pacing::HiddenStep::Release => {
                if super::memory::free(&runtime.renderer) {
                    runtime.set_state(RuntimeState::Stopped);
                    runtime
                        .task
                        .context()
                        .info("hidden: GPU resources freed, built again when shown");
                    runtime.publish_details();
                }
                Some(Step::Idle)
            }
            super::pacing::HiddenStep::Skip => {
                runtime.set_quiet(true);
                Some(Step::Idle)
            }
        }
    }

    fn build_in_background(&self, runtime: &Arc<Runtime>, output: &Arc<dyn FrameTarget>) {
        if runtime.building.load(Ordering::Acquire) || self.building.swap(true, Ordering::AcqRel) {
            return;
        }
        runtime.building.store(true, Ordering::Release);
        let runtime = Arc::clone(runtime);
        let output = Arc::clone(output);
        let label = runtime
            .description
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .label
            .clone();
        // Only a first build is "starting": a rebuild keeps the runtime
        // running on its last frame.
        if runtime
            .renderer
            .try_lock()
            .is_ok_and(|renderer| !renderer.is_initialized())
        {
            runtime.set_state(RuntimeState::Starting);
        }
        editor_task_queue::global().submit(
            editor_task_queue::TaskDescription::new(
                format!("Build Helio renderer: {label}"),
                "render",
                editor_task_queue::TaskDuration::Long,
            ),
            {
                // Held by the work, so that a build that is cancelled before it
                // runs does not keep every later one from starting.
                let release = {
                    let runtime = Arc::clone(&runtime);
                    editor_task_queue::OnDrop::new(move || {
                        runtime.building.store(false, Ordering::Release);
                        global().building.store(false, Ordering::Release);
                    })
                };
                move |task: editor_task_queue::TaskContext| {
                    task.set_phase("Creating the scene renderer and render graph");
                    let (device, queue) = (output.device(), output.queue());
                    let (width, height) = output.size();
                    // A panic in a pass constructor is the build's failure, not the
                    // scheduler's: the flags below are released either way.
                    let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let _span = runtime.task.context().span().entered();
                        runtime
                            .renderer
                            .lock()
                            .map(|mut renderer| {
                                renderer.prepare_for_render(
                                    &device,
                                    &queue,
                                    width,
                                    height,
                                    output.format(),
                                )
                            })
                            .unwrap_or(false)
                    }));
                    drop(release);
                    let result = match built {
                        Ok(true) => {
                            runtime.set_state(RuntimeState::Running);
                            Ok(())
                        }
                        // Its output's device was lost meanwhile: the next pass
                        // says so and a new output builds it again.
                        Ok(false) if output.is_lost() => Ok(()),
                        Ok(false) => Err("the renderer could not be built".to_string()),
                        Err(ref panic) => {
                            let reason = why_panicked(&**panic, "building the renderer panicked");
                            after_panic(&runtime, &output, reason);
                            Err(reason.to_string())
                        }
                    };
                    if let (Err(reason), Ok(_)) = (&result, &built) {
                        runtime.task.context().error(reason);
                        runtime.set_state(RuntimeState::Failed(reason.clone()));
                    }
                    runtime.publish_details();
                    global().wake();
                    result
                }
            },
        );
    }

    fn draw(
        &self,
        runtime: &Arc<Runtime>,
        output: &Arc<dyn FrameTarget>,
        now: Instant,
        interval: Duration,
        mirrored: Option<super::Picture>,
    ) -> bool {
        // The renderer's own logs while it draws belong to this runtime's task.
        let _span = runtime.task.context().span().entered();
        let Ok(mut renderer) = runtime.renderer.try_lock() else {
            // The owner holds it (an edit, a capture): next pass.
            profiling::profile_scope!("render scheduler: renderer locked elsewhere");
            return false;
        };
        runtime.cadence().draw(now, interval);
        if runtime.stats.get().is_none() {
            if let Some(feed) = renderer.stats_feed() {
                runtime.stats.get_or_init(|| feed);
            }
        }
        let started = Instant::now();
        tracing::trace!(target: "render_runtimes", runtime = runtime.id, "draw: renderer locked");
        renderer.set_stand_in(mirrored);
        if runtime.reset_history.swap(false, Ordering::AcqRel) {
            renderer.reset_taa();
        }
        // How long this frame is meant to take, for passes that stream work
        // in: with no limit on the rate, a refresh of the display. None while
        // a recording lifts the cap: it measures what the work costs.
        let limit = super::pacing::current().full_rate();
        renderer.set_frame_budget((!profiling::uncap_frame_rate()).then(|| {
            if runtime.is_windowed() && !limit.is_zero() {
                limit
            } else {
                output.frame_interval()
            }
        }));
        if let Some(callback) = runtime
            .before_frame
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            callback();
        }
        tracing::trace!(target: "render_runtimes", runtime = runtime.id, "draw: input latched");
        let (device, queue, format) = (output.device(), output.queue(), output.format());
        let (width, height) = output.size();
        // No renderer draws on another thread meanwhile.
        let _drawing = global().drawing();
        // A pipeline swap or project-setting rebuild happens here, at a frame
        // boundary, before the frame takes the output's submit permission.
        if !renderer.prepare_for_render(&device, &queue, width, height, format) {
            return true;
        }
        tracing::trace!(target: "render_runtimes", runtime = runtime.id, "draw: prepared");
        let claimed = runtime.claim_frame();
        let published = output.draw(&mut |view, width, height| {
            tracing::trace!(target: "render_runtimes", "draw: output acquired");
            let submitted =
                renderer.render_frame_to_surface(&device, &queue, view, width, height, format);
            if submitted.is_some() {
                runtime.in_flight.submitted(&queue);
            }
            tracing::trace!(target: "render_runtimes", "draw: rendered");
            submitted
        });
        tracing::trace!(target: "render_runtimes", runtime = runtime.id, published, "draw: done");
        // What the frame was for decides the next one's pace.
        runtime
            .kind
            .store(renderer.frame_kind().to_bits(), Ordering::Release);
        drop(renderer);
        let took = started.elapsed();
        runtime
            .frame_us
            .store(took.as_micros() as u64, Ordering::Relaxed);
        if published {
            let frames = runtime.frames.fetch_add(1, Ordering::AcqRel) + 1;
            runtime.task.context().tick(took);
            claimed.drawn();
            // The details are a snapshot for the Renderers view: a few times
            // a second is plenty.
            if frames % 30 == 1 {
                runtime.publish_details();
            }
        }
        true
    }
}

/// What a person reads of a panic while drawing: `reason`, unless the graphics
/// card's memory ran out, which they can do something about.
fn why_panicked(panic: &(dyn std::any::Any + Send), reason: &'static str) -> &'static str {
    use crate::services::device_loss::{is_out_of_memory, OUT_OF_GPU_MEMORY};
    if is_out_of_memory(&editor_task_queue::panic_message(panic)) {
        OUT_OF_GPU_MEMORY
    } else {
        reason
    }
}

/// A runtime whose renderer panicked, made able to draw again: its lock
/// usable and its half-done GPU resources gone, so the next build starts
/// clean. It stays failed until it is given another output (which the window
/// system does on replacing a lost device).
fn after_panic(runtime: &Arc<Runtime>, output: &Arc<dyn FrameTarget>, reason: &str) {
    runtime.task.context().error(reason);
    // A panic left the lock marked broken, which would refuse the owner and
    // every later frame.
    runtime.renderer.clear_poison();
    // On a dead device, freeing may panic too.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Ok(mut renderer) = runtime.renderer.lock() {
            renderer.release_gpu_resources();
        }
    }));
    runtime.renderer.clear_poison();
    let replaced = runtime
        .output
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|now| !Arc::ptr_eq(now, output));
    runtime.set_state(if replaced {
        // The new output arrived while this one was failing.
        RuntimeState::Starting
    } else if output.is_lost() {
        RuntimeState::Lost
    } else {
        RuntimeState::Failed(reason.to_string())
    });
    runtime.publish_details();
}

enum Step {
    /// Drew a frame; the next is due at the instant given.
    Drew(Instant),
    DueAt(Instant),
    /// Stood aside too long (`pacing::Overdue`): how long, its output and its
    /// interval.
    Overdue(Duration, Arc<dyn FrameTarget>, Duration),
    Idle,
}
