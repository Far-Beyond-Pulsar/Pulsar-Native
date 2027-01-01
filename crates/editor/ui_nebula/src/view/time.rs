//! The visible time window and how times and amounts are printed.

/// The shortest window the timeline zooms to.
pub const MIN_WINDOW_NS: f64 = 10_000.0;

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

    /// `[start, end]` with a little room on both sides.
    pub fn around(start: u64, end: u64) -> Self {
        let pad = end.saturating_sub(start) / 30 + 1_000_000;
        Self::new(start.saturating_sub(pad), end.saturating_add(pad))
    }

    pub fn len(&self) -> f64 {
        self.end - self.start
    }

    pub fn x_of(&self, t: u64, left: f32, width: f32) -> f32 {
        left + ((t as f64 - self.start) / self.len() * f64::from(width)) as f32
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

/// A duration as the views print it.
pub fn duration(ns: u64) -> String {
    let ms = ns as f64 / 1.0e6;
    if ms >= 3_600_000.0 {
        format!("{:.1} h", ms / 3_600_000.0)
    } else if ms >= 120_000.0 {
        format!("{:.1} min", ms / 60_000.0)
    } else if ms >= 10_000.0 {
        format!("{:.2} s", ms / 1000.0)
    } else if ms < 0.01 {
        format!("{:.1} µs", ns as f64 / 1000.0)
    } else if ms < 10.0 {
        format!("{ms:.2} ms")
    } else {
        format!("{ms:.1} ms")
    }
}

/// A size in bytes.
pub fn bytes(v: u64) -> String {
    let mb = v as f64 / f64::from(1 << 20);
    if mb < 1.0 {
        format!("{:.0} KB", v as f64 / 1024.0)
    } else if mb < 1024.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{:.2} GB", mb / 1024.0)
    }
}

/// A count with thousands separators.
pub fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A share as a whole percentage.
pub fn percent(share: f64) -> String {
    format!("{:.0}%", share.clamp(0.0, 1.0) * 100.0)
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's `test` macro would replace `#[test]`.
    use super::{count, duration, Window, MIN_WINDOW_NS};

    #[test]
    fn zoom_keeps_the_time_under_the_pointer() {
        let w = Window::new(1_000_000, 2_000_000);
        let z = w.zoom(0.5, 0.25, 1.0e12);
        assert_eq!(z.len(), 500_000.0);
        assert_eq!(z.start + z.len() * 0.25, 1_250_000.0);
        assert_eq!(w.zoom(1.0e-9, 0.0, 1.0e12).len(), MIN_WINDOW_NS);
    }

    #[test]
    fn amounts_are_printed_in_the_unit_that_reads() {
        assert_eq!(duration(500), "0.5 µs");
        assert_eq!(duration(2_500_000), "2.50 ms");
        assert_eq!(duration(90_000_000_000), "90.00 s");
        assert_eq!(count(1_234_567), "1,234,567");
    }
}
