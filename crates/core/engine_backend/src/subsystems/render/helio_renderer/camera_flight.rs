//! A camera flight: the viewport's camera taken along a path of timed poses,
//! every frame measured, and frames of the flight kept beside what the same
//! views look like at rest.
//!
//! What an editor viewport shows while its camera moves is what its user
//! sees, and no still picture tests it: temporal filters reproject, content
//! streams in, caches lag. A flight moves the camera as the viewport's own
//! controls do, one continuous step a frame that keeps the temporal history
//! ([`HelioEditorMailbox::move_camera`](super::HelioEditorMailbox::move_camera)),
//! never a cut. It runs in stages:
//!
//! 1. **Start**: cut to the first pose and draw until the view is at rest
//!    (nothing streams in, the temporal histories have settled).
//! 2. **Fly**: the path on the wall clock, so a slow frame moves the camera
//!    further, as it does for a user; or a fixed [`FlightPlan::step`] a
//!    frame, so two builds draw the same frames. Each frame is recorded
//!    ([`FlightFrame`]); the first at or after each of the plan's
//!    [`captures`](FlightPlan::captures) is copied.
//! 3. **Settle**: cut back to each captured pose, draw until it is at rest
//!    and copy that frame. The difference of the two pictures is what moving
//!    did.
//!
//! A frame whose interval is over the plan's [`limit_ms`](FlightPlan::limit_ms)
//! is a spike, and the CPU profiler's scopes of the worst are kept
//! ([`FlightReport::scopes`]).
//!
//! A [`FlightRun`] makes it, on the editor's viewport (`renderer/flight.rs`)
//! or on a game played in the editor (`pulsar_game`'s `GameView`, which flies
//! its free camera with the player ejected); whoever asked listens to a
//! [`FlightListener`], and dropping that ends the flight. While one runs the
//! viewport draws every frame at its output's pace
//! ([`FrameKind::Measured`](crate::services::render_runtimes::FrameKind)),
//! without the editor's grid, gizmo and overlay lines, and the user's camera
//! input is ignored, a flight to a pose (Focus) included. The camera returns to
//! where it was.

use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Weak};
use std::time::Duration;

use super::{DrawnResolution, EditorCameraState};

mod load;
mod run;
mod spikes;

pub use run::{DrawnFrame, FlightRun};

pub use spikes::{
    over_limit, FrameScopes, ScopeTime, ThreadScopes, DEFAULT_LIMIT_MS, MAX_SCOPED_FRAMES,
    SCOPES_PER_THREAD,
};
pub(crate) use spikes::{ClosedFrame, SpikeRecorder};

/// Where the camera is `seconds` into the flight.
#[derive(Clone, Copy, Debug)]
pub struct FlightKey {
    pub seconds: f64,
    pub camera: EditorCameraState,
}

/// A flight to make.
#[derive(Clone, Debug)]
pub struct FlightPlan {
    /// The poses passed, in order of time, the first at 0. Between them the
    /// camera moves smoothly without overshooting either; a heading turns
    /// the short way round.
    pub keys: Vec<FlightKey>,
    /// Seconds into the flight whose frames are kept, in order.
    pub captures: Vec<f64>,
    /// Seconds of flight a frame, or `None` for the wall clock.
    pub step: Option<f64>,
    /// Whether the world animates (wind, water, clouds). Frozen, a moving
    /// frame and its settled one differ by the camera's motion alone.
    pub animate: bool,
    /// The longest a view may take to come to rest before it is taken as it
    /// is.
    pub settle_limit: Duration,
    /// A frame whose interval is longer than this, in milliseconds, is a
    /// spike.
    pub limit_ms: f32,
}

/// More frames of a flight than this are not kept: each is two pictures.
pub const MAX_FLIGHT_CAPTURES: usize = 64;

impl FlightPlan {
    /// The flight's length.
    pub fn seconds(&self) -> f64 {
        self.keys.last().map_or(0.0, |key| key.seconds)
    }

    /// The pose `seconds` into the flight; before it the first, after it the
    /// last.
    pub fn camera_at(&self, seconds: f64) -> EditorCameraState {
        let times: Vec<f64> = self.keys.iter().map(|key| key.seconds).collect();
        let along = |value: &dyn Fn(&EditorCameraState) -> f64| {
            let values: Vec<f64> = self.keys.iter().map(|key| value(&key.camera)).collect();
            monotone(&times, &values, seconds)
        };
        let mut heading = Vec::with_capacity(self.keys.len());
        for key in &self.keys {
            let yaw = f64::from(key.camera.yaw);
            heading.push(match heading.last() {
                Some(&last) => last + short_turn(yaw - last),
                None => yaw,
            });
        }
        EditorCameraState {
            position: std::array::from_fn(|axis| along(&|camera| camera.position[axis])),
            yaw: monotone(&times, &heading, seconds) as f32,
            pitch: along(&|camera| f64::from(camera.pitch)) as f32,
        }
    }

    fn check(&self) -> Result<(), String> {
        let finite = |key: &FlightKey| {
            key.seconds.is_finite()
                && key.camera.position.iter().all(|v| v.is_finite())
                && key.camera.yaw.is_finite()
                && key.camera.pitch.is_finite()
        };
        if self.keys.len() < 2 || !self.keys.iter().all(finite) {
            return Err("a flight needs two or more poses of finite numbers".into());
        }
        if self.keys[0].seconds != 0.0 {
            return Err("a flight's first pose is at 0 seconds".into());
        }
        if self
            .keys
            .windows(2)
            .any(|pair| pair[0].seconds >= pair[1].seconds)
        {
            return Err("a flight's poses are in order of time, no two at once".into());
        }
        if self.captures.len() > MAX_FLIGHT_CAPTURES {
            return Err(format!(
                "a flight keeps at most {MAX_FLIGHT_CAPTURES} frames"
            ));
        }
        let length = self.seconds();
        if self.captures.iter().any(|at| !(0.0..=length).contains(at))
            || self.captures.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err(format!(
                "the captured seconds are in order and within the flight's {length} s"
            ));
        }
        if self
            .step
            .is_some_and(|step| !step.is_finite() || step <= 0.0)
        {
            return Err("a flight's step is a positive number of seconds".into());
        }
        if !self.limit_ms.is_finite() || self.limit_ms <= 0.0 {
            return Err("a flight's frame limit is a positive number of milliseconds".into());
        }
        Ok(())
    }
}

/// `angle` as the equal turn of at most half a circle.
fn short_turn(angle: f64) -> f64 {
    use std::f64::consts::{PI, TAU};
    (angle + PI).rem_euclid(TAU) - PI
}

/// The monotone cubic through `values` at `times` (Fritsch and Carlson 1980):
/// smooth, and between two keys never outside them, so a path over the
/// ground does not dip into it.
fn monotone(times: &[f64], values: &[f64], at: f64) -> f64 {
    let last = times.len() - 1;
    if at <= times[0] {
        return values[0];
    }
    if at >= times[last] {
        return values[last];
    }
    let slope = |i: usize| (values[i + 1] - values[i]) / (times[i + 1] - times[i]);
    let tangent = |i: usize| {
        // An end leaves at its one side's own slope.
        if i == 0 {
            return slope(0);
        }
        if i == last {
            return slope(last - 1);
        }
        let (before, after) = (slope(i - 1), slope(i));
        if before * after <= 0.0 {
            return 0.0;
        }
        // The weighted harmonic mean, which keeps each side monotone.
        let (h0, h1) = (times[i] - times[i - 1], times[i + 1] - times[i]);
        let (w0, w1) = (2.0 * h1 + h0, h1 + 2.0 * h0);
        (w0 + w1) / (w0 / before + w1 / after)
    };
    let i = times.partition_point(|time| *time <= at) - 1;
    let span = times[i + 1] - times[i];
    let u = (at - times[i]) / span;
    let (u2, u3) = (u * u, u * u * u);
    values[i] * (2.0 * u3 - 3.0 * u2 + 1.0)
        + span * tangent(i) * (u3 - 2.0 * u2 + u)
        + values[i + 1] * (3.0 * u2 - 2.0 * u3)
        + span * tangent(i + 1) * (u3 - u2)
}

/// One frame of the flight.
#[derive(Clone, Debug)]
pub struct FlightFrame {
    /// Where on the path it was drawn, in seconds.
    pub seconds: f64,
    /// The pose it was drawn from (the path's, out of solid ground).
    pub camera: EditorCameraState,
    /// Height above the ground, where the scene reports one.
    pub altitude: Option<f64>,
    /// From this frame's start to the next one's: what the frame rate is
    /// made of.
    pub interval_ms: f32,
    /// The render thread's time in the frame, and by phase.
    pub cpu_ms: f32,
    pub phases: Vec<(&'static str, f32)>,
    /// The GPU's time in the frame, and by pass; `None` when its timestamps
    /// were not read back.
    pub gpu_ms: Option<f32>,
    pub passes: Vec<(&'static str, f32)>,
    /// The share of the output's width and height the scene was drawn at.
    /// It changes during a flight under dynamic resolution.
    pub render_scale: f32,
    /// Whether shaders or pipelines were compiling at some point since the
    /// frame before, anywhere in the process.
    pub compiling: bool,
    /// Whether a picture was copied or handed over in it, which stalls.
    pub picture: bool,
}

/// A frame of the flight kept as a picture, and the same view at rest.
#[derive(Clone, Debug)]
pub struct FlightCapture {
    /// The frame, by index into [`FlightReport::frames`].
    pub frame: usize,
    /// Whether the view came to rest within the plan's limit, and after how
    /// long.
    pub settled: bool,
    pub settle_ms: f32,
}

/// What a flight measured.
#[derive(Clone, Debug, Default)]
pub struct FlightReport {
    /// What the renderer drew at.
    pub resolution: Option<DrawnResolution>,
    /// The graphics card, its API and driver that drew it.
    pub gpu: Option<engine_fs::crash_reports::Gpu>,
    /// The frames a second the viewport was limited to (`viewport.max_fps`);
    /// `None`: no limit.
    pub fps_limit: Option<f32>,
    /// The frames a second its host draws at most, whatever they cost: a game
    /// played in the editor draws one a tick. `None`: each as soon as the
    /// last.
    pub paced_hz: Option<f32>,
    /// The share of the processor that other programs used while the path was
    /// flown, from 0 to 1; `None`: the system does not say.
    pub other_cpu: Option<f32>,
    /// How the window presented. The renderer draws off screen and leaves
    /// this `None`; whoever has the window fills it in.
    pub present_mode: Option<String>,
    /// Whether the first view came to rest before the flight began, and
    /// after how long.
    pub start_settled: bool,
    pub start_ms: f32,
    pub frames: Vec<FlightFrame>,
    pub captures: Vec<FlightCapture>,
    /// The CPU profiler's scopes of the longest frames over the limit.
    pub scopes: Vec<FrameScopes>,
    /// Why there are none or only some: something else was recording.
    pub scopes_missing: Option<&'static str>,
}

/// Which of a capture's two pictures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlightPicture {
    Moving,
    Settled,
}

/// What a flight says as it runs.
#[derive(Debug)]
pub enum FlightEvent {
    /// A capture's picture: 4 bytes a pixel, in the output's format.
    Picture {
        capture: usize,
        which: FlightPicture,
        size: (u32, u32),
        format: wgpu::TextureFormat,
        pixels: Vec<u8>,
    },
    /// The flight is over; nothing follows.
    Finished(Result<FlightReport, String>),
}

/// A flight for a renderer to make
/// ([`HelioRenderer::fly`](super::HelioRenderer::fly)).
#[derive(Clone, Debug)]
pub struct CameraFlight {
    pub(super) plan: Arc<FlightPlan>,
    events: Sender<FlightEvent>,
    listener: Weak<()>,
}

/// Hears a flight's events. Dropped, the flight ends.
pub struct FlightListener {
    pub events: Receiver<FlightEvent>,
    _alive: Arc<()>,
}

impl CameraFlight {
    /// The flight `plan` describes and what hears it, or why it cannot fly.
    pub fn new(plan: FlightPlan) -> Result<(Self, FlightListener), String> {
        plan.check()?;
        let (sender, events) = std::sync::mpsc::channel();
        let alive = Arc::new(());
        let flight = Self {
            plan: Arc::new(plan),
            events: sender,
            listener: Arc::downgrade(&alive),
        };
        Ok((
            flight,
            FlightListener {
                events,
                _alive: alive,
            },
        ))
    }

    /// Whether anyone still listens.
    pub(super) fn is_heard(&self) -> bool {
        self.listener.strong_count() > 0
    }

    pub(super) fn say(&self, event: FlightEvent) {
        // A listener gone is noticed at the next frame.
        let _ = self.events.send(event);
    }

    /// End a flight that never started.
    pub fn refuse(&self, reason: String) {
        self.say(FlightEvent::Finished(Err(reason)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pose(y: f64, yaw: f32) -> EditorCameraState {
        EditorCameraState {
            position: [0.0, y, 0.0],
            yaw,
            pitch: 0.0,
        }
    }

    fn plan(keys: &[(f64, f64, f32)]) -> FlightPlan {
        FlightPlan {
            keys: keys
                .iter()
                .map(|&(seconds, y, yaw)| FlightKey {
                    seconds,
                    camera: pose(y, yaw),
                })
                .collect(),
            captures: Vec::new(),
            step: None,
            animate: false,
            settle_limit: Duration::from_secs(1),
            limit_ms: DEFAULT_LIMIT_MS,
        }
    }

    #[test]
    fn the_path_passes_its_poses_and_stays_between_them() {
        let heights = [2.0, 2.0, 150.0, 20_000.0, 5.0];
        let keys: Vec<_> = heights
            .iter()
            .enumerate()
            .map(|(i, y)| (i as f64 * 1.5, *y, 0.0))
            .collect();
        let plan = plan(&keys);
        for (i, y) in heights.iter().enumerate() {
            assert!((plan.camera_at(i as f64 * 1.5).position[1] - y).abs() < 1e-6);
        }
        for step in 0..600 {
            let at = f64::from(step) * 0.01;
            let i = ((at / 1.5) as usize).min(heights.len() - 2);
            let (low, high) = (
                heights[i].min(heights[i + 1]),
                heights[i].max(heights[i + 1]),
            );
            let y = plan.camera_at(at).position[1];
            assert!(
                (low - 1e-6..=high + 1e-6).contains(&y),
                "{y} m at {at} s, between {low} and {high}"
            );
        }
        assert_eq!(plan.camera_at(-1.0).position[1], 2.0);
        assert_eq!(plan.camera_at(100.0).position[1], 5.0);
    }

    /// The camera never jumps: between two frames it moves as far as its
    /// speed takes it, across a key too.
    #[test]
    fn the_path_has_no_jumps() {
        let plan = plan(&[(0.0, 0.0, 0.0), (1.0, 10.0, 1.0), (3.0, 100.0, -1.0)]);
        let mut last = plan.camera_at(0.0);
        for step in 1..=3000 {
            let next = plan.camera_at(f64::from(step) * 0.001);
            // Three times the steepest secant bounds a monotone cubic's slope.
            assert!((next.position[1] - last.position[1]).abs() <= 3.0 * 45.0 * 0.001);
            assert!((next.yaw - last.yaw).abs() <= 3.0 * 0.001 + 1e-5);
            last = next;
        }
    }

    #[test]
    fn a_heading_turns_the_short_way_round() {
        let plan = plan(&[(0.0, 0.0, 3.0), (1.0, 0.0, -3.0)]);
        let halfway = f64::from(plan.camera_at(0.5).yaw);
        assert!((halfway - std::f64::consts::PI).abs() < 1e-5, "{halfway}");
    }

    #[test]
    fn a_flight_that_cannot_fly_says_why() {
        let good = plan(&[(0.0, 0.0, 0.0), (1.0, 1.0, 0.0)]);
        assert!(CameraFlight::new(good.clone()).is_ok());
        let refused = |change: &dyn Fn(&mut FlightPlan)| {
            let mut plan = good.clone();
            change(&mut plan);
            CameraFlight::new(plan).err().expect("refused")
        };
        assert!(refused(&|p| p.keys.truncate(1)).contains("two or more poses"));
        assert!(refused(&|p| p.keys[1].camera.yaw = f32::NAN).contains("finite"));
        assert!(refused(&|p| p.keys[0].seconds = 0.5).contains("0 seconds"));
        assert!(refused(&|p| p.keys[1].seconds = 0.0).contains("order of time"));
        assert!(refused(&|p| p.captures = vec![0.5, 2.0]).contains("within"));
        assert!(refused(&|p| p.captures = vec![0.5, 0.2]).contains("in order"));
        assert!(refused(&|p| p.step = Some(0.0)).contains("positive"));
        assert!(refused(&|p| p.limit_ms = 0.0).contains("frame limit"));
    }

    #[test]
    fn a_flight_nobody_hears_is_over() {
        let (flight, listener) =
            CameraFlight::new(plan(&[(0.0, 0.0, 0.0), (1.0, 1.0, 0.0)])).expect("a flight");
        assert!(flight.is_heard());
        drop(listener);
        assert!(!flight.is_heard());
    }
}
