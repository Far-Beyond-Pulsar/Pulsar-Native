//! What Play measured: the time between the game's published frames, between
//! the editor window's frames beside it, and each call of the game's tick.
//!
//! The Game tab shows the last second or so; Stop writes the whole session to
//! the log, which is how two builds are compared on one machine.

use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

/// Bucket width of a [`Histogram`], in milliseconds.
const BUCKET_MS: f64 = 0.25;
/// The last bucket holds everything from here up (500 ms).
const BUCKETS: usize = 2000;
/// A frame this long is a hitch the player sees.
const HITCH_MS: f64 = 50.0;
/// How much of the latest past [`FrameTimes::recent`] covers.
const RECENT: Duration = Duration::from_secs(1);

/// Durations counted in fixed buckets, so that an hour of Play takes the same
/// memory as a second of it.
struct Histogram {
    buckets: Box<[u32; BUCKETS]>,
    count: u64,
    total_ms: f64,
    max_ms: f64,
    hitches: u64,
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            buckets: Box::new([0; BUCKETS]),
            count: 0,
            total_ms: 0.0,
            max_ms: 0.0,
            hitches: 0,
        }
    }
}

impl Histogram {
    fn add(&mut self, took: Duration) {
        let ms = took.as_secs_f64() * 1000.0;
        let bucket = ((ms / BUCKET_MS) as usize).min(BUCKETS - 1);
        self.buckets[bucket] = self.buckets[bucket].saturating_add(1);
        self.count += 1;
        self.total_ms += ms;
        self.max_ms = self.max_ms.max(ms);
        if ms >= HITCH_MS {
            self.hitches += 1;
        }
    }

    fn mean_ms(&self) -> f64 {
        if self.count == 0 {
            0.0
        } else {
            self.total_ms / self.count as f64
        }
    }

    /// The upper edge of the bucket the `p`th part of the samples ends in.
    fn percentile_ms(&self, p: f64) -> f64 {
        let wanted = (self.count as f64 * p).ceil() as u64;
        let mut seen = 0;
        for (bucket, count) in self.buckets.iter().enumerate() {
            seen += u64::from(*count);
            if seen >= wanted && seen > 0 {
                if bucket == BUCKETS - 1 {
                    return self.max_ms;
                }
                return ((bucket + 1) as f64 * BUCKET_MS).min(self.max_ms);
            }
        }
        0.0
    }

    fn describe(&self) -> String {
        if self.count == 0 {
            return "none".into();
        }
        format!(
            "{} samples, mean {:.2} ms, p50 {:.2}, p95 {:.2}, p99 {:.2}, max {:.2}, {} over {HITCH_MS:.0} ms",
            self.count,
            self.mean_ms(),
            self.percentile_ms(0.50),
            self.percentile_ms(0.95),
            self.percentile_ms(0.99),
            self.max_ms,
            self.hitches,
        )
    }
}

/// Times between events that happen one after another.
#[derive(Default)]
struct Intervals {
    last: Option<Instant>,
    all: Histogram,
}

impl Intervals {
    fn mark(&mut self, now: Instant) -> Option<Duration> {
        let took = self.last.replace(now).map(|last| now - last);
        if let Some(took) = took {
            self.all.add(took);
        }
        took
    }
}

#[derive(Default)]
struct Session {
    game_frames: Intervals,
    editor_frames: Intervals,
    ticks: Histogram,
    /// The current stretch of [`RECENT`]: its start, frames and tick time.
    stretch: Option<Instant>,
    frames: u32,
    tick_total: Duration,
    tick_count: u32,
    recent: Option<Recent>,
}

impl Session {
    /// Close the stretch once it is long enough.
    fn roll(&mut self, now: Instant) {
        let start = *self.stretch.get_or_insert(now);
        let passed = now - start;
        if passed < RECENT {
            return;
        }
        self.recent = Some(Recent {
            frames_per_second: f64::from(self.frames) / passed.as_secs_f64(),
            tick_ms: if self.tick_count == 0 {
                0.0
            } else {
                self.tick_total.as_secs_f64() * 1000.0 / f64::from(self.tick_count)
            },
        });
        self.stretch = Some(now);
        self.frames = 0;
        self.tick_total = Duration::ZERO;
        self.tick_count = 0;
    }
}

/// The last full second of a running game.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Recent {
    pub frames_per_second: f64,
    /// The mean time one tick of the game took.
    pub tick_ms: f64,
}

impl Recent {
    /// For the Game tab's badge. The frame time is what the rate means for one
    /// frame.
    pub(super) fn label(&self) -> String {
        if self.frames_per_second <= 0.0 {
            return format!("no frames · tick {:.1} ms", self.tick_ms);
        }
        format!(
            "{:.0} fps ({:.1} ms) · tick {:.1} ms",
            self.frames_per_second,
            1000.0 / self.frames_per_second,
            self.tick_ms
        )
    }
}

/// The measurements of one Play, shared by the threads that take them.
#[derive(Clone, Default)]
pub(super) struct FrameTimes(Arc<Mutex<Session>>);

impl FrameTimes {
    /// The game published a frame.
    pub(super) fn game_frame(&self) {
        let now = Instant::now();
        let mut session = self.0.lock();
        session.game_frames.mark(now);
        session.frames += 1;
        session.roll(now);
    }

    /// The editor window began a frame.
    pub(super) fn editor_frame(&self) {
        self.0.lock().editor_frames.mark(Instant::now());
    }

    /// One tick of the game took this long.
    pub(super) fn tick(&self, took: Duration) {
        let mut session = self.0.lock();
        session.ticks.add(took);
        session.tick_total += took;
        session.tick_count += 1;
        session.roll(Instant::now());
    }

    /// Nothing shows the game, or the editor's frames stop coming: the gap
    /// until the next one is not a frame time.
    pub(super) fn gap(&self) {
        let mut session = self.0.lock();
        session.game_frames.last = None;
        session.editor_frames.last = None;
        session.stretch = None;
        session.frames = 0;
        session.tick_total = Duration::ZERO;
        session.tick_count = 0;
        session.recent = None;
    }

    pub(super) fn recent(&self) -> Option<Recent> {
        self.0.lock().recent
    }

    /// Write the session to the log and start over.
    pub(super) fn report_and_reset(&self) {
        let session = std::mem::take(&mut *self.0.lock());
        if session.ticks.count == 0 {
            return;
        }
        tracing::info!(
            "PiE frame times: game frames: {}",
            session.game_frames.all.describe()
        );
        tracing::info!(
            "PiE frame times: editor window frames: {}",
            session.editor_frames.all.describe()
        );
        tracing::info!("PiE frame times: game ticks: {}", session.ticks.describe());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_are_read_from_the_buckets() {
        let mut times = Histogram::default();
        for _ in 0..99 {
            times.add(Duration::from_millis(10));
        }
        times.add(Duration::from_millis(80));
        assert_eq!(times.count, 100);
        assert_eq!(times.hitches, 1);
        assert!((times.percentile_ms(0.50) - 10.25).abs() < 1e-9);
        assert!((times.percentile_ms(0.99) - 10.25).abs() < 1e-9);
        assert!((times.percentile_ms(1.0) - 80.0).abs() < 1e-9);
    }

    #[test]
    fn a_frame_longer_than_the_buckets_reports_itself() {
        let mut times = Histogram::default();
        times.add(Duration::from_secs(2));
        assert!((times.percentile_ms(0.99) - 2000.0).abs() < 1e-9);
    }
}
