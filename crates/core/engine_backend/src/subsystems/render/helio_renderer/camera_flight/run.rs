//! Running a camera flight on a renderer: the stages, the path's clock, what
//! each frame took, its GPU times and its long frames' scopes. A host (the
//! editor's viewport, a game in Play) poses its camera where
//! [`FlightRun::next_camera`] says, draws, and hands the frame to
//! [`FlightRun::record`]; what it hides or restores around that is its own.

use std::collections::VecDeque;
use std::sync::Arc;

use super::load::LoadMeter;
use super::{
    CameraFlight, ClosedFrame, FlightCapture, FlightEvent, FlightFrame, FlightPicture,
    FlightReport, SpikeRecorder,
};
use crate::clock::Instant;
use crate::gpu::{TextureCopy, TextureReadback};
use crate::services::scope_tap::ScopeTap;
use crate::subsystems::render::helio_renderer::{DrawnResolution, EditorCameraState};

/// How long the pictures and GPU times of a finished flight may still take
/// to come back.
const READBACK_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// A frame a host drew while a flight runs.
pub struct DrawnFrame<'a> {
    pub renderer: &'a helio::Renderer,
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    /// The picture drawn into, its size and the format of its bytes.
    pub target: &'a wgpu::Texture,
    pub size: (u32, u32),
    pub format: wgpu::TextureFormat,
    /// Whether it was drawn at all.
    pub drawn: bool,
    /// When the host started on it.
    pub started: Instant,
    /// Whether anything but time still changes the picture (the camera, the
    /// scene, content streaming in or building): the view is not at rest.
    pub driven: bool,
    pub cpu_ms: f32,
    pub phases: &'a [(&'static str, f32)],
    /// The pose it was drawn from, and its height above the ground.
    pub camera: EditorCameraState,
    pub altitude: Option<f64>,
}

/// A flight being made.
pub struct FlightRun {
    flight: CameraFlight,
    stage: Stage,
    report: FlightReport,
    /// Flown frames whose GPU times have not come back: the graph's frame
    /// index and the frame's place in the report.
    awaiting_gpu: VecDeque<(u64, usize)>,
    /// The flown frame whose length the next frame's start will tell, with
    /// that start on the profiler's clock.
    open_frame: Option<(usize, Instant, u64)>,
    /// The profiler while the path is flown, and what it saw of the spikes.
    tap: Option<ScopeTap>,
    spikes: SpikeRecorder,
    /// What other programs use, counted while the path is flown.
    load: Option<LoadMeter>,
    /// The compiles as of the last frame looked at.
    compiles: Compiles,
    pictures: Vec<Picture>,
}

/// Shader and pipeline compiles as of one moment.
#[derive(Clone, Copy, Debug, Default)]
struct Compiles {
    /// Whether one is running or a pipeline change waits.
    busy: bool,
    /// Compile jobs ever started, so one that ran and finished between two
    /// looks is still seen.
    started: usize,
}

impl Compiles {
    fn now(renderer: &helio::Renderer) -> Self {
        Self {
            busy: helio_core::compile::in_flight() > 0 || renderer.pipeline_change_pending(),
            started: helio_core::compile::started(),
        }
    }

    /// Whether anything compiled from this moment to `later`.
    fn until(self, later: Self) -> bool {
        self.busy || later.busy || self.started != later.started
    }
}

/// A picture on its way back from the GPU.
struct Picture {
    capture: usize,
    which: FlightPicture,
    format: wgpu::TextureFormat,
    readback: TextureReadback,
}

enum Stage {
    /// Drawing one view until it is at rest: the path's start (`None`) or a
    /// capture's. `quiet` counts the frames since anything drove one.
    Rest {
        capture: Option<usize>,
        since: Option<Instant>,
        quiet: u32,
    },
    /// On the path, `seconds` in, having drawn `frames`.
    Fly {
        since: Option<Instant>,
        frames: u32,
        seconds: f64,
    },
    /// Drawn; waiting for what the GPU still has.
    Readback { since: Instant },
}

impl FlightRun {
    pub fn new(flight: CameraFlight) -> Self {
        Self {
            flight,
            stage: Stage::Rest {
                capture: None,
                since: None,
                quiet: 0,
            },
            report: FlightReport::default(),
            awaiting_gpu: VecDeque::new(),
            open_frame: None,
            tap: None,
            spikes: SpikeRecorder::default(),
            load: None,
            compiles: Compiles::default(),
            pictures: Vec::new(),
        }
    }

    /// Whether anyone still waits for the flight.
    pub fn is_heard(&self) -> bool {
        self.flight.is_heard()
    }

    /// Whether the world's animation goes on during it.
    pub fn animates(&self) -> bool {
        self.flight.plan.animate
    }

    /// The seconds of flight a frame, or `None` for the wall clock.
    pub fn step(&self) -> Option<f32> {
        self.flight.plan.step.map(|step| step as f32)
    }

    /// The host draws at most this many frames a second whatever they cost.
    pub fn paced(&mut self, hz: f32) {
        self.report.paced_hz = Some(hz);
    }

    /// The camera for the coming frame, and whether it is a cut.
    pub fn next_camera(&mut self, now: Instant) -> Option<(EditorCameraState, bool)> {
        let plan = &self.flight.plan;
        match &mut self.stage {
            Stage::Rest { since, .. } if since.is_some() => None,
            Stage::Rest { capture, since, .. } => {
                *since = Some(now);
                let camera = match capture {
                    None => plan.camera_at(0.0),
                    Some(capture) => {
                        self.report.frames[self.report.captures[*capture].frame].camera
                    }
                };
                Some((camera, true))
            }
            Stage::Fly {
                since,
                frames,
                seconds,
            } => {
                *seconds = match plan.step {
                    Some(step) => f64::from(*frames) * step,
                    None => now.duration_since(*since.get_or_insert(now)).as_secs_f64(),
                }
                .min(plan.seconds());
                Some((plan.camera_at(*seconds), false))
            }
            Stage::Readback { .. } => None,
        }
    }

    /// Rest at the next capture not yet settled, or wait for the GPU.
    fn after_flight_or_capture(&mut self, next: usize, now: Instant) {
        self.stage = if next < self.report.captures.len() {
            Stage::Rest {
                capture: Some(next),
                since: None,
                quiet: 0,
            }
        } else {
            Stage::Readback { since: now }
        };
    }

    /// Copy the frame just drawn.
    fn keep_picture(
        &mut self,
        frame: &DrawnFrame<'_>,
        capture: usize,
        which: FlightPicture,
    ) -> Result<(), String> {
        let (texture, format) = (frame.target, frame.format);
        if !texture.usage().contains(wgpu::TextureUsages::COPY_SRC)
            || format.block_copy_size(None) != Some(4)
        {
            return Err(format!(
                "the viewport's {format:?} picture cannot be copied in this build"
            ));
        }
        let readback = TextureReadback::new(frame.device, "Camera flight picture", frame.size);
        readback.copy(frame.device, frame.queue, texture);
        self.pictures.push(Picture {
            capture,
            which,
            format,
            readback,
        });
        Ok(())
    }

    /// Close the flown frame the last call drew, now that the next has
    /// started, and take what the profiler saw since that call.
    fn close_frame(&mut self, started: Instant) {
        let limit_ms = self.flight.plan.limit_ms;
        let closed = self.open_frame.take().map(|(frame, began, from_ns)| {
            let interval = started.duration_since(began);
            let interval_ms = interval.as_secs_f32() * 1000.0;
            self.report.frames[frame].interval_ms = interval_ms;
            ClosedFrame {
                frame,
                from_ns,
                to_ns: from_ns.saturating_add(interval.as_nanos() as u64),
                interval_ms,
            }
        });
        let Some(tap) = self.tap.as_mut() else {
            return;
        };
        let mut events = Vec::new();
        if tap.drain(&mut events) {
            self.spikes.observe(events, closed, limit_ms);
        } else {
            self.tap = None;
            self.report.scopes_missing = Some("a profiler recording started during the flight");
        }
    }

    /// The path is flown and its last frame closed: give the profiler back.
    fn finish_scopes(&mut self) {
        self.tap = None;
        self.report.scopes = std::mem::take(&mut self.spikes).finish();
    }

    /// Hand over the pictures that came back.
    fn collect_pictures(&mut self, device: &wgpu::Device) -> Result<(), String> {
        if self.pictures.is_empty() {
            return Ok(());
        }
        let _ = device.poll(wgpu::PollType::Poll);
        let mut waiting = Vec::with_capacity(self.pictures.len());
        for picture in self.pictures.drain(..) {
            match picture.readback.take() {
                TextureCopy::Ready(pixels) => self.flight.say(FlightEvent::Picture {
                    capture: picture.capture,
                    which: picture.which,
                    size: picture.readback.size(),
                    format: picture.format,
                    pixels,
                }),
                TextureCopy::Pending => waiting.push(picture),
                TextureCopy::Empty | TextureCopy::Failed => {
                    return Err("a picture was lost on the GPU".into());
                }
            }
        }
        self.pictures = waiting;
        Ok(())
    }

    /// Give the flown frames the GPU times read back since the last call.
    fn collect_gpu_times(&mut self, renderer: &helio::Renderer) {
        let to_ms = f64::from(renderer.gpu_timestamp_period_ns()) / 1.0e6;
        for done in renderer.completed_gpu_frames() {
            let Some(at) = self
                .awaiting_gpu
                .iter()
                .position(|(index, _)| *index == done.frame_index)
            else {
                continue;
            };
            let (_, frame) = self.awaiting_gpu.remove(at).expect("found above");
            let frame = &mut self.report.frames[frame];
            (frame.gpu_ms, frame.passes) = gpu_times(&done.spans, to_ms);
        }
    }

    /// Record the frame just drawn and decide what the next one is. `Some`
    /// when the flight is over: [`Self::finish`] it with that.
    pub fn record(&mut self, frame: &DrawnFrame<'_>) -> Option<Result<(), String>> {
        if !frame.drawn {
            return Some(Err("the renderer could not draw a frame of it".into()));
        }
        match self.advance(frame) {
            Ok(false) => None,
            Ok(true) => Some(Ok(())),
            Err(reason) => Some(Err(reason)),
        }
    }

    /// Tell the listener how it went.
    pub fn finish(mut self, outcome: Result<(), String>) {
        if self.tap.is_some() {
            self.finish_scopes();
        }
        let Self { flight, report, .. } = self;
        flight.say(FlightEvent::Finished(outcome.map(|()| report)));
    }

    /// [`Self::record`] of a drawn frame: whether the flight is over.
    fn advance(&mut self, frame: &DrawnFrame<'_>) -> Result<bool, String> {
        let (renderer, started) = (frame.renderer, frame.started);
        self.collect_gpu_times(renderer);
        let pictures = self.pictures.len();
        self.collect_pictures(frame.device)?;
        let handed_over = self.pictures.len() < pictures;
        self.close_frame(started);
        if !matches!(self.stage, Stage::Fly { .. }) && self.tap.is_some() {
            self.finish_scopes();
        }
        match self.stage {
            Stage::Rest {
                capture,
                since: Some(since),
                quiet,
            } => {
                let quiet = if frame.driven { 0 } else { quiet + 1 };
                let settled = quiet > renderer.settling_frames();
                let took = started.duration_since(since);
                if !settled && took < self.flight.plan.settle_limit {
                    self.stage = Stage::Rest {
                        capture,
                        since: Some(since),
                        quiet,
                    };
                    return Ok(false);
                }
                let took = took.as_secs_f32() * 1000.0;
                match capture {
                    None => {
                        self.report.resolution =
                            Some(DrawnResolution::of(&renderer.renderer_config()));
                        self.report.gpu = engine_fs::crash_reports::gpu();
                        self.report.start_settled = settled;
                        self.report.start_ms = took;
                        let limit = crate::services::render_runtimes::pacing_policy().max_fps;
                        self.report.fps_limit = (limit > 0.0).then_some(limit);
                        self.compiles = Compiles::now(renderer);
                        self.load = LoadMeter::start();
                        self.tap = ScopeTap::open();
                        if self.tap.is_none() {
                            self.report.scopes_missing = Some("a profiler recording was running");
                        }
                        self.stage = Stage::Fly {
                            since: None,
                            frames: 0,
                            seconds: 0.0,
                        };
                    }
                    Some(capture) => {
                        self.keep_picture(frame, capture, FlightPicture::Settled)?;
                        let kept = &mut self.report.captures[capture];
                        (kept.settled, kept.settle_ms) = (settled, took);
                        self.after_flight_or_capture(capture + 1, started);
                    }
                }
            }
            Stage::Rest { since: None, .. } => {}
            Stage::Fly {
                since,
                frames,
                seconds,
            } => self.record_flown(frame, since, frames, seconds, handed_over)?,
            Stage::Readback { since } => {
                let waiting = !self.pictures.is_empty() || !self.awaiting_gpu.is_empty();
                if !waiting {
                    return Ok(true);
                }
                if started.duration_since(since) >= READBACK_LIMIT {
                    // GPU times can be missing (the profiler drops some when
                    // its buffers are busy); pictures cannot.
                    return if self.pictures.is_empty() {
                        Ok(true)
                    } else {
                        Err("the GPU did not hand its pictures back".into())
                    };
                }
            }
        }
        Ok(false)
    }

    /// Record the frame just flown, keep its picture if it is one asked for,
    /// and go on along the path or leave it.
    fn record_flown(
        &mut self,
        drawn: &DrawnFrame<'_>,
        since: Option<Instant>,
        frames: u32,
        seconds: f64,
        handed_over: bool,
    ) -> Result<(), String> {
        let (renderer, started) = (drawn.renderer, drawn.started);
        let frame = self.report.frames.len();
        let compiles = Compiles::now(renderer);
        let compiling = self.compiles.until(compiles);
        self.compiles = compiles;
        self.report.frames.push(FlightFrame {
            seconds,
            camera: drawn.camera,
            altitude: drawn.altitude,
            interval_ms: 0.0,
            cpu_ms: drawn.cpu_ms,
            phases: drawn.phases.to_vec(),
            gpu_ms: None,
            passes: Vec::new(),
            render_scale: renderer.render_scale(),
            compiling,
            picture: handed_over,
        });
        let began_ns = profiling::now_ns().saturating_sub(started.elapsed().as_nanos() as u64);
        self.open_frame = Some((frame, started, began_ns));
        self.awaiting_gpu
            .push_back((renderer.timing_snapshot().cpu_frame_index, frame));
        let plan = Arc::clone(&self.flight.plan);
        // The first frame at or after a captured second; seconds a
        // slow frame flew past share it.
        let kept = self.report.captures.len();
        if plan.captures.get(kept).is_some_and(|at| *at <= seconds) {
            self.keep_picture(drawn, kept, FlightPicture::Moving)?;
            self.report.frames[frame].picture = true;
            self.report.captures.push(FlightCapture {
                frame,
                settled: false,
                settle_ms: 0.0,
            });
        }
        if seconds < plan.seconds() {
            self.stage = Stage::Fly {
                since,
                frames: frames + 1,
                seconds,
            };
        } else {
            self.report.other_cpu = self.load.take().and_then(LoadMeter::others);
            self.after_flight_or_capture(0, started);
        }
        Ok(())
    }
}

/// A frame's GPU time from the start of its graph to the end, and by pass in
/// the order they ran, in milliseconds. The graph's own envelopes (`__graph_*`,
/// the compute and graphics streams) overlap: the first is what lies between
/// their outer edges.
fn gpu_times(spans: &[helio::GpuSpanTicks], to_ms: f64) -> (Option<f32>, Vec<(&'static str, f32)>) {
    let ms = |begin: u64, end: u64| (end.saturating_sub(begin) as f64 * to_ms) as f32;
    let envelope = spans
        .iter()
        .filter(|span| span.name.starts_with("__graph_"))
        .map(|span| (span.begin, span.end))
        .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)));
    let mut passes: Vec<(&'static str, f32)> = Vec::new();
    for span in spans.iter().filter(|span| !span.name.starts_with("__")) {
        let took = ms(span.begin, span.end);
        match passes.iter_mut().find(|(name, _)| *name == span.name) {
            Some((_, total)) => *total += took,
            None => passes.push((span.name, took)),
        }
    }
    (envelope.map(|(begin, end)| ms(begin, end)), passes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frames_gpu_time_covers_both_streams_and_sums_a_passes_spans() {
        let span = |name, begin, end| helio::GpuSpanTicks { name, begin, end };
        let (total, passes) = gpu_times(
            &[
                span("__renderer_target_clear", 0, 5),
                span("__graph_compute", 10, 60),
                span("cull", 10, 20),
                span("__graph_graphics", 30, 110),
                span("shade", 30, 50),
                span("cull", 60, 65),
            ],
            0.5,
        );
        assert_eq!(total, Some(50.0));
        assert_eq!(passes, vec![("cull", 7.5), ("shade", 10.0)]);
        assert_eq!(gpu_times(&[], 0.5), (None, Vec::new()));
    }

    #[test]
    fn a_compile_between_two_looks_is_seen_even_when_it_is_over() {
        let quiet = Compiles {
            busy: false,
            started: 3,
        };
        let busy = Compiles {
            busy: true,
            ..quiet
        };
        let ran = Compiles {
            started: 4,
            ..quiet
        };
        assert!(!quiet.until(quiet));
        assert!(quiet.until(busy));
        assert!(busy.until(quiet), "it finished during the frame");
        assert!(quiet.until(ran));
    }
}
