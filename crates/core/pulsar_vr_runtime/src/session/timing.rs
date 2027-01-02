//! Where a headset frame's time goes, logged every couple of seconds. A
//! headset shows a new picture every refresh (8.3 ms at 120 Hz); a frame not
//! ready in time is made up from the last one, which is what stutter is.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

/// How often the numbers are logged.
const EVERY: Duration = Duration::from_secs(2);
/// How many of the costliest GPU passes are named.
const PASSES: usize = 6;

/// A part of the frame on the headset's thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    /// Waiting for the runtime to ask for the next frame.
    Pace,
    /// Waiting for the editor to let go of the GPU: the viewport's drawing
    /// turn and the queue lock, over the frame's calls.
    Locks,
    /// OpenXR's own begin, release and end.
    Runtime,
    /// Recording and submitting both eyes.
    Eyes,
}

const PARTS: [(Part, &str); 4] = [
    (Part::Pace, "waiting for the headset"),
    (Part::Locks, "waiting for the editor's GPU locks"),
    (Part::Runtime, "OpenXR calls"),
    (Part::Eyes, "recording both eyes"),
];

#[derive(Clone, Copy, Default)]
struct Spent {
    total: Duration,
    worst: Duration,
}

/// The frames since the last report.
#[derive(Default)]
pub(super) struct Timing {
    since: Option<Instant>,
    /// Frames the headset asked for, and those drawn for it.
    asked: u32,
    drawn: u32,
    /// Refreshes that passed with no frame of ours.
    missed: u64,
    /// The headset's refresh interval and the last frame's display time, in
    /// nanoseconds.
    period: i64,
    shown_at: Option<i64>,
    /// This frame's time in each part.
    frame: [Duration; PARTS.len()],
    spent: [Spent; PARTS.len()],
    /// GPU milliseconds of each eye, summed, and how often they were known.
    gpu: [(f32, u32); 2],
    passes: Vec<(&'static str, f32)>,
}

impl Timing {
    /// The runtime asked for a frame to be shown at `time`, one every
    /// `period` (both nanoseconds).
    pub fn asked(&mut self, time: i64, period: i64) {
        self.asked += 1;
        self.period = period;
        if let Some(last) = self.shown_at.replace(time) {
            if period > 0 {
                // To the nearest whole refresh: display times jitter.
                let refreshes = (time - last + period / 2) / period;
                self.missed += refreshes.saturating_sub(1).max(0) as u64;
            }
        }
    }

    /// `took` of this frame went on `part`.
    pub fn add(&mut self, part: Part, took: Duration) {
        self.frame[part as usize] += took;
    }

    /// What eye `eye`'s latest measured frame cost on the GPU.
    pub fn gpu(&mut self, eye: usize, total_ms: f32, passes: &[(&'static str, f32)]) {
        self.gpu[eye].0 += total_ms;
        self.gpu[eye].1 += 1;
        if eye == 0 {
            self.passes = passes.to_vec();
        }
    }

    /// The frame is over (`drawn`: pictures were made for it). Returns the
    /// report when one is due.
    pub fn end_frame(&mut self, drawn: bool, now: Instant) -> Option<String> {
        self.drawn += u32::from(drawn);
        for (spent, took) in self.spent.iter_mut().zip(std::mem::take(&mut self.frame)) {
            spent.total += took;
            spent.worst = spent.worst.max(took);
        }
        let since = *self.since.get_or_insert(now);
        let over = now.saturating_duration_since(since);
        if over < EVERY {
            return None;
        }
        let report = self.report(over);
        *self = Self {
            since: Some(now),
            shown_at: self.shown_at,
            ..Default::default()
        };
        Some(report)
    }

    fn report(&mut self, over: Duration) -> String {
        let frames = f64::from(self.asked.max(1));
        let hz = if self.period > 0 {
            1e9 / self.period as f64
        } else {
            0.0
        };
        let mut report = format!(
            "VR timing: {:.1} frames/s drawn of a {hz:.0} Hz headset ({:.1} ms each); {} \
             refreshes missed",
            f64::from(self.drawn) / over.as_secs_f64().max(1e-9),
            self.period as f64 / 1e6,
            self.missed,
        );
        let ms = |time: Duration| time.as_secs_f64() * 1000.0;
        for ((_, name), spent) in PARTS.iter().zip(&self.spent) {
            let _ = write!(
                report,
                " | {name} {:.1} ms (worst {:.1})",
                ms(spent.total) / frames,
                ms(spent.worst)
            );
        }
        for (eye, name) in ["left", "right"].into_iter().enumerate() {
            let (total, known) = self.gpu[eye];
            match known {
                0 => _ = write!(report, " | GPU {name} eye not measured"),
                _ => _ = write!(report, " | GPU {name} eye {:.1} ms", total / known as f32),
            }
        }
        self.passes.sort_by(|a, b| b.1.total_cmp(&a.1));
        if !self.passes.is_empty() {
            let costliest: Vec<String> = self
                .passes
                .iter()
                .take(PASSES)
                .map(|(name, ms)| format!("{name} {ms:.1}"))
                .collect();
            let _ = write!(
                report,
                " | costliest left-eye passes (ms): {}",
                costliest.join(", ")
            );
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 120 Hz.
    const PERIOD: i64 = 8_333_333;

    #[test]
    fn a_headset_drawn_every_third_refresh_misses_two_of_three() {
        let start = Instant::now();
        let mut timing = Timing::default();
        let mut report = None;
        // 40 frames a second for just over two seconds.
        for frame in 0..=81_i64 {
            timing.asked(frame * 3 * PERIOD + (frame % 2) * 1000, PERIOD);
            timing.add(Part::Eyes, Duration::from_millis(10));
            timing.add(Part::Locks, Duration::from_millis(1));
            timing.add(Part::Locks, Duration::from_millis(2));
            timing.gpu(0, 12.0, &[("Cheap", 0.5), ("Dear", 6.0)]);
            let now = start + Duration::from_millis(25 * frame as u64);
            report = report.or(timing.end_frame(true, now));
        }
        let report = report.expect("a report after two seconds");
        assert!(report.contains("120 Hz headset (8.3 ms each)"), "{report}");
        assert!(report.contains("160 refreshes missed"), "{report}");
        assert!(
            report.contains("recording both eyes 10.0 ms (worst 10.0)"),
            "{report}"
        );
        // A part met twice in a frame is that frame's sum.
        assert!(report.contains("GPU locks 3.0 ms (worst 3.0)"), "{report}");
        assert!(report.contains("GPU left eye 12.0 ms"), "{report}");
        assert!(report.contains("GPU right eye not measured"), "{report}");
        assert!(report.contains("(ms): Dear 6.0, Cheap 0.5"), "{report}");
    }

    #[test]
    fn a_frame_every_refresh_misses_none() {
        let mut timing = Timing::default();
        for frame in 0..100_i64 {
            timing.asked(frame * PERIOD, PERIOD);
        }
        assert_eq!(timing.missed, 0);
    }
}
