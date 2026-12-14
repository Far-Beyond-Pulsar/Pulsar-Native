//! The visible time window, frame streams, budgets and frame navigation.

use profiling_store::{Frame, Recording, Stream};

/// The shortest and longest windows the timeline zooms to.
pub const MIN_WINDOW_NS: f64 = 2_000.0;

/// What the timeline shows: `[start, end)` in recording nanoseconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    pub start: f64,
    pub end: f64,
}

impl Window {
    pub fn new(start: u64, end: u64) -> Self {
        Self {
            start: start as f64,
            end: (end.max(start + 1)) as f64,
        }
    }

    pub fn len(&self) -> f64 {
        self.end - self.start
    }

    pub fn x_of(&self, t: u64, left: f32, width: f32) -> f32 {
        left + ((t as f64 - self.start) / self.len() * f64::from(width)) as f32
    }

    pub fn time_at(&self, x: f32, left: f32, width: f32) -> f64 {
        self.start + f64::from((x - left) / width.max(1.0)) * self.len()
    }

    /// Zoom by `factor` (more than 1 zooms out), keeping the time under the
    /// fraction `at` (0 to 1) where it is.
    pub fn zoom(&self, factor: f64, at: f64, limit: f64) -> Self {
        let length = (self.len() * factor).clamp(MIN_WINDOW_NS, limit.max(MIN_WINDOW_NS));
        let centre = self.start + self.len() * at;
        let start = centre - length * at;
        Self {
            start,
            end: start + length,
        }
    }

    pub fn pan_by(&self, ns: f64) -> Self {
        Self {
            start: self.start + ns,
            end: self.end + ns,
        }
    }

    /// Kept so that at least a tenth of the window shows the recording.
    pub fn clamp(&self, t_min: u64, t_max: u64) -> Self {
        let margin = self.len() * 0.9;
        let low = t_min as f64 - margin;
        let high = t_max as f64 + margin - self.len();
        let start = self.start.clamp(low.min(high), high.max(low));
        Self {
            start,
            end: start + self.len(),
        }
    }

    pub fn range_ns(&self) -> (u64, u64) {
        (self.start.max(0.0) as u64, self.end.max(0.0) as u64)
    }
}

/// A frame budget choice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Budget {
    pub label: &'static str,
    pub ms: f64,
}

pub const BUDGETS: [Budget; 6] = [
    Budget {
        label: "30 fps",
        ms: 33.333,
    },
    Budget {
        label: "60 fps",
        ms: 16.667,
    },
    Budget {
        label: "72 Hz",
        ms: 13.889,
    },
    Budget {
        label: "90 Hz",
        ms: 11.111,
    },
    Budget {
        label: "120 Hz",
        ms: 8.333,
    },
    Budget {
        label: "144 Hz",
        ms: 6.944,
    },
];

/// The budget that fits a stream: the headset's own period for a headset
/// stream, else 60 fps.
pub fn default_budget(recording: &Recording, stream: usize) -> usize {
    let Some(s) = recording.streams.get(stream) else {
        return 1;
    };
    // What the producer declared comes first.
    if let Some(&budget) = recording.stream_budgets.get(&s.name).filter(|b| **b > 0) {
        return nearest_budget(budget as f64 / 1.0e6);
    }
    if is_headset_stream(recording.string(s.name)) {
        if let Some(h) = recording.headset.iter().find(|h| h.predicted_period_ns > 0) {
            return nearest_budget(h.predicted_period_ns as f64 / 1.0e6);
        }
        // A headset loop paces itself to the display: its typical frame
        // is the refresh period.
        let durations: Vec<u64> = s.frames.iter().map(|f| f.duration_ns).collect();
        return nearest_budget(median(&durations) as f64 / 1.0e6);
    }
    1
}

/// Whether a stream's name says it is a headset's.
pub fn is_headset_stream(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("headset") || lower.starts_with("vr")
}

fn nearest_budget(ms: f64) -> usize {
    (0..BUDGETS.len())
        .min_by(|&a, &b| {
            (BUDGETS[a].ms - ms)
                .abs()
                .total_cmp(&(BUDGETS[b].ms - ms).abs())
        })
        .unwrap_or(1)
}

/// How a frame compares with its budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Within,
    Over,
    FarOver,
}

pub fn severity(ns: u64, budget_ms: f64) -> Severity {
    let ms = ns as f64 / 1.0e6;
    if ms <= budget_ms * 1.02 {
        Severity::Within
    } else if ms <= budget_ms * 2.02 {
        Severity::Over
    } else {
        Severity::FarOver
    }
}

/// The longest duration over any range of frames, in logarithmic time, so the
/// strip draws a recording of millions of frames in one pass over its pixels.
#[derive(Debug, Default)]
pub struct MaxPyramid {
    /// `levels[0]` is every value; each next level holds the largest of
    /// eight.
    levels: Vec<Vec<u64>>,
}

const FAN: usize = 8;

impl MaxPyramid {
    pub fn new(values: Vec<u64>) -> Self {
        let mut levels = vec![values];
        while levels.last().is_some_and(|l| l.len() > FAN) {
            let next = levels
                .last()
                .expect("one level exists")
                .chunks(FAN)
                .map(|c| c.iter().copied().max().unwrap_or(0))
                .collect();
            levels.push(next);
        }
        Self { levels }
    }

    pub fn of_stream(stream: &Stream) -> Self {
        Self::new(stream.frames.iter().map(|f| f.cost_ns()).collect())
    }

    pub fn len(&self) -> usize {
        self.levels.first().map_or(0, Vec::len)
    }

    /// The largest value in `[from, to)`.
    pub fn max(&self, from: usize, to: usize) -> u64 {
        let mut best = 0;
        let (mut from, mut to) = (from.min(self.len()), to.min(self.len()));
        let mut level = 0;
        while from < to {
            let values = &self.levels[level];
            // The ragged ends are read here; the whole groups one level up.
            while from < to && (from % FAN != 0 || level + 1 == self.levels.len()) {
                best = best.max(values[from]);
                from += 1;
            }
            while from < to && to % FAN != 0 {
                to -= 1;
                best = best.max(values[to]);
            }
            from /= FAN;
            to /= FAN;
            level += 1;
            if level >= self.levels.len() {
                break;
            }
        }
        best
    }

    /// The index of a largest value in `[from, to)`.
    pub fn arg_max(&self, from: usize, to: usize) -> Option<usize> {
        let best = self.max(from, to);
        (from..to.min(self.len())).find(|&i| self.levels[0][i] == best)
    }
}

/// The next frame after `from` (wrapping) that is a spike: over 1.4 times the
/// median.
pub fn next_spike(durations: &[u64], median: u64, from: usize) -> Option<usize> {
    let n = durations.len();
    if n == 0 {
        return None;
    }
    let threshold = median + median * 2 / 5;
    (1..=n)
        .map(|k| (from + k) % n)
        .find(|&i| durations[i] > threshold)
}

pub fn median(durations: &[u64]) -> u64 {
    if durations.is_empty() {
        return 0;
    }
    let mut copy = durations.to_vec();
    let mid = copy.len() / 2;
    *copy.select_nth_unstable(mid).1
}

/// A window around frames `a..=b` with some room on both sides; a headset
/// frame also shows the two refreshes its image may take to arrive.
pub fn fit_frames(stream: &Stream, a: usize, b: usize, extra_after_ns: u64) -> Option<Window> {
    let first = stream.frames.get(a)?;
    let last = stream.frames.get(b)?;
    let start = first.bounds_start_ns();
    let end = last.bounds_end_ns().max(first.bounds_end_ns()) + extra_after_ns;
    let pad = ((end - start) as f64 * 0.12) as u64 + 500_000;
    Some(Window::new(start.saturating_sub(pad), end + pad))
}

/// A frame's times, labelled. With a GPU part: each processor's, and how long
/// after the frame began its last work ended (its latency, which runs beside
/// other frames and so is not held against the budget).
pub fn frame_times(frame: &Frame) -> Vec<(&'static str, String)> {
    match frame.gpu() {
        Some((from, to)) => vec![
            ("CPU", ms(frame.duration_ns)),
            ("GPU", ms(to - from)),
            (
                "Start to finish",
                ms(frame.bounds_end_ns() - frame.bounds_start_ns()),
            ),
        ],
        None => vec![("Duration", ms(frame.duration_ns))],
    }
}

/// Which of a stream's frames the moment `t` is in, or which two it falls
/// between: a moment between frames belongs to neither. `gpu` says the moment
/// is on a GPU lane, where it belongs to the frame whose GPU part covers it,
/// whatever the CPU was doing then.
pub fn frame_position(stream: &Stream, t: u64, gpu: bool) -> String {
    if gpu && stream.has_gpu {
        return match stream.gpu_frame_at(t) {
            Some(i) => format!("frame {i}"),
            None => "no frame of this stream".to_owned(),
        };
    }
    match stream.frame_at(t) {
        None => "before the first frame".to_owned(),
        Some(i) if t <= stream.frames[i].end_ns() => format!("frame {i}"),
        Some(i) if i + 1 < stream.frames.len() => {
            format!("between frames {i} and {}", i + 1)
        }
        Some(_) => "after the last frame".to_owned(),
    }
}

/// A duration as the views print it.
pub fn ms(ns: u64) -> String {
    let v = ns as f64 / 1.0e6;
    if v >= 10_000.0 {
        format!("{:.2} s", v / 1000.0)
    } else if v < 0.01 {
        format!("{:.1} µs", ns as f64 / 1000.0)
    } else if v < 10.0 {
        format!("{v:.2} ms")
    } else {
        format!("{v:.1} ms")
    }
}

/// A size in bytes.
pub fn bytes(v: u64) -> String {
    let mb = v as f64 / (1 << 20) as f64;
    if mb < 1.0 {
        format!("{:.0} KB", v as f64 / 1024.0)
    } else if mb < 1024.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{:.2} GB", mb / 1024.0)
    }
}

/// A change in bytes, with its sign.
pub fn delta_bytes(v: i64) -> String {
    match v {
        0 => "±0".to_owned(),
        v if v > 0 => format!("+{}", bytes(v as u64)),
        v => format!("−{}", bytes(v.unsigned_abs())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pyramid_answers_any_range_like_a_scan() {
        let values: Vec<u64> = (0..5000u64).map(|i| (i * 7919) % 1009).collect();
        let pyramid = MaxPyramid::new(values.clone());
        let mut seed = 3usize;
        for _ in 0..4000 {
            seed = seed.wrapping_mul(31).wrapping_add(17) % 100_000;
            let a = seed % 5001;
            let b = (a + (seed / 7) % 900).min(5000);
            let want = values[a..b].iter().copied().max().unwrap_or(0);
            assert_eq!(pyramid.max(a, b), want, "{a}..{b}");
        }
        assert_eq!(pyramid.max(0, 5000), *values.iter().max().unwrap());
        assert_eq!(MaxPyramid::new(Vec::new()).max(0, 10), 0);
    }

    #[test]
    fn zoom_keeps_the_time_under_the_pointer() {
        let w = Window::new(1_000_000, 2_000_000);
        let z = w.zoom(0.5, 0.25, 1.0e12);
        assert_eq!(z.len(), 500_000.0);
        assert_eq!(z.start + z.len() * 0.25, 1_250_000.0);
        assert_eq!(w.zoom(1.0e-9, 0.0, 1.0e12).len(), MIN_WINDOW_NS);
    }

    #[test]
    fn spikes_and_severity() {
        let durations = [8, 8, 30, 8, 8, 50, 8].map(|d| d * 1_000_000);
        let m = median(&durations);
        assert_eq!(m, 8_000_000);
        assert_eq!(next_spike(&durations, m, 0), Some(2));
        assert_eq!(next_spike(&durations, m, 2), Some(5));
        assert_eq!(next_spike(&durations, m, 5), Some(2));
        assert_eq!(severity(8_400_000, 8.333), Severity::Within);
        assert_eq!(severity(12_000_000, 8.333), Severity::Over);
        assert_eq!(severity(17_000_000, 8.333), Severity::FarOver);
        assert_eq!(delta_bytes(-(3 << 20)), "−3 MB");
    }
}

#[cfg(test)]
mod frame_position_tests {
    use profiling_store::{Frame, Stream};

    #[test]
    fn a_moment_between_frames_belongs_to_neither() {
        let frame = |start_ns, duration_ns| Frame {
            start_ns,
            duration_ns,
            thread_id: 1,
            process_id: 1,
            ..Default::default()
        };
        let stream = Stream {
            name: 0,
            inferred: false,
            has_gpu: false,
            frames: vec![frame(1_000, 400), frame(2_000, 900), frame(3_000, 400)],
        };
        let at = |t| super::frame_position(&stream, t, false);
        assert_eq!(at(999), "before the first frame");
        assert_eq!(at(1_000), "frame 0");
        assert_eq!(at(1_400), "frame 0");
        assert_eq!(at(1_401), "between frames 0 and 1");
        // The second frame lasts over half its period: its end is still its own.
        assert_eq!(at(2_950), "between frames 1 and 2");
        assert_eq!(at(3_401), "after the last frame");
    }
}
