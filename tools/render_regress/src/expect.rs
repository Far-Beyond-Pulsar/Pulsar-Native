//! A case's stored values (`regression/refs/<case>/expect.toml`): for each
//! measured value its reference, the noise floor the same build showed over
//! the bless runs, and the tolerance set from it.
//!
//! The noise is the largest leave-one-out deviation: each bless run against
//! the others (the mean of the others' images, or of their values), so a
//! later run, compared with the mean of every bless run, meets a reference at
//! least as close as the noise assumed. The tolerance is `K` times that
//! noise, and never below the value's resolution (`floor`): what a change
//! smaller than is not a rendering fault (an 8-bit capture's rounding, one
//! speckle pixel). A distance to the truth (a path tracer's image) fails only
//! when it grows: an improvement passes. A value a build only reports (GPU
//! times, this machine's) takes a wide band and is shown as above it; a GPU time
//! there fails only where the run asks for it (`--gpu-times`).

use serde::{Deserialize, Serialize};

/// The tolerance is this many times the measured noise.
pub const K: f64 = 3.0;

/// How a value is judged.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    /// A distance to the reference image (0 is identical): at most the
    /// tolerance.
    Below,
    /// Within the tolerance of the reference, either way.
    Near,
    /// A measure against the truth ([`truth_error`]): no further from it than
    /// the reference by the tolerance. Closer passes.
    Truth,
    /// This machine's numbers: reported, and marked when above the reference
    /// by more than the tolerance.
    Report,
}

/// What a measured value says, which decides how it is judged.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Meaning {
    /// How much a build's output changed.
    Change,
    /// How far it is from the truth.
    Truth,
    /// This machine's numbers (GPU times, frame statistics).
    Machine,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Value {
    /// `<metric id>.<value>`, e.g. `image.mad`, `temporal.speckle_px`.
    pub name: String,
    pub check: Check,
    pub reference: f64,
    pub noise: f64,
    pub tolerance: f64,
    /// Each bless run's value (for `below`, against the other runs).
    pub runs: Vec<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Expect {
    pub case: String,
    /// The commits the references were made from.
    pub build: String,
    pub runs: u32,
    /// Bless runs set aside because the others disagreed with them (a
    /// fault some runs show), and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub set_aside: Vec<String>,
    #[serde(rename = "value")]
    pub values: Vec<Value>,
}

/// How a value is judged, from its name and what it says.
pub fn check_for(value: &str, meaning: Meaning) -> Check {
    match (meaning, short(value)) {
        (Meaning::Machine, _) => Check::Report,
        (Meaning::Truth, _) => Check::Truth,
        (Meaning::Change, "mad" | "tile_max") => Check::Below,
        (Meaning::Change, _) => Check::Near,
    }
}

/// A value's own name, without its metric's (`lit_pt.canopy.mre`: `mre`).
pub fn short(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// How far a value measured against the truth is from it: a light ratio's
/// distance from 1, an error itself.
pub fn truth_error(name: &str, value: f64) -> f64 {
    match short(name) {
        "ratio" => (value - 1.0).abs(),
        _ => value,
    }
}

/// The resolution of a value: no tolerance is set below it.
pub fn floor(value: &str, reference: f64) -> f64 {
    match value {
        // A quarter of an 8-bit display step on average over the image; a
        // whole step within a tile (fewer pixels to average its rounding).
        "mad" => 0.25 / 255.0,
        "tile_max" => 1.0 / 255.0,
        // 1 pixel in 10,000 of the picture.
        "bright_share" | "dark_share" => 1.0e-4,
        // 0.2% of the light.
        "lum_ratio" | "ratio" | "mre" => 0.002,
        // One speckle pixel a frame; an event frame.
        "speckle_px" | "events" => 1.0,
        // Two pixels of a 1080p picture.
        "dots_ppm" => 1.0,
        // 2% of the value.
        _ => 0.02 * reference.abs(),
    }
}

/// A reported value's band: a quarter of it, or the noise's multiple.
pub const REPORT_BAND: f64 = 0.25;

/// The reference, noise and tolerance of a value from its bless runs. For
/// `below` values `runs` are already leave-one-out distances; for the
/// others each run's value is taken against the mean of the others.
pub fn from_runs(name: &str, check: Check, runs: Vec<f64>) -> Value {
    let short = short(name);
    let n = runs.len() as f64;
    let mean = runs.iter().sum::<f64>() / n.max(1.0);
    let (reference, noise) = match check {
        Check::Below => (mean, runs.iter().copied().fold(0.0, f64::max)),
        _ if short == "lum_ratio" => (
            1.0,
            runs.iter().map(|v| (v - 1.0).abs()).fold(0.0, f64::max),
        ),
        _ => {
            let total: f64 = runs.iter().sum();
            let noise = if runs.len() < 2 {
                0.0
            } else {
                runs.iter()
                    .map(|v| (v - (total - v) / (n - 1.0)).abs())
                    .fold(0.0, f64::max)
            };
            (mean, noise)
        }
    };
    let mut tolerance = (K * noise).max(floor(short, reference));
    if check == Check::Report {
        tolerance = tolerance.max(REPORT_BAND * reference.abs());
    }
    Value {
        name: name.to_owned(),
        check,
        reference,
        noise,
        tolerance,
        runs,
    }
}

/// The verdict on `measured` against its stored value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    Pass,
    Fail,
    Report,
    /// This machine's number, above its reference by more than its band.
    Above,
}

pub fn judge(value: &Value, measured: f64) -> Verdict {
    if !measured.is_finite() {
        return if value.check == Check::Report {
            Verdict::Report
        } else {
            Verdict::Fail
        };
    }
    match value.check {
        Check::Below if measured <= value.tolerance => Verdict::Pass,
        Check::Near if (measured - value.reference).abs() <= value.tolerance => Verdict::Pass,
        Check::Truth
            if truth_error(&value.name, measured)
                <= truth_error(&value.name, value.reference) + value.tolerance =>
        {
            Verdict::Pass
        }
        Check::Report if measured > value.reference + value.tolerance => Verdict::Above,
        Check::Report => Verdict::Report,
        _ => Verdict::Fail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tolerance_is_three_times_the_leave_one_out_spread() {
        let v = from_runs("temporal.speckle_px", Check::Near, vec![10.0, 10.3, 9.7]);
        assert!((v.reference - 10.0).abs() < 1e-9);
        // 10.3 against (10.0 + 9.7) / 2 = 9.85: 0.45.
        assert!((v.noise - 0.45).abs() < 1e-9);
        assert!((v.tolerance - 1.35).abs() < 1e-9);
        assert_eq!(judge(&v, 11.3), Verdict::Pass);
        assert_eq!(judge(&v, 11.4), Verdict::Fail);
    }

    #[test]
    fn an_image_closer_to_the_truth_passes_and_a_further_one_fails() {
        let error = from_runs("lit_pt.mre", Check::Truth, vec![0.93; 3]);
        assert_eq!(judge(&error, 0.16), Verdict::Pass);
        assert_eq!(judge(&error, 0.94), Verdict::Fail);
        // Too bright by 8%: 2% too dark is closer, 9% too dark is not.
        let ratio = from_runs("lit_pt.ratio", Check::Truth, vec![1.08; 3]);
        assert_eq!(judge(&ratio, 0.98), Verdict::Pass);
        assert_eq!(judge(&ratio, 0.91), Verdict::Fail);
    }

    #[test]
    fn a_gpu_time_above_its_band_is_marked_and_a_faster_one_is_not() {
        let time = from_runs("gpu_graphics_ms", Check::Report, vec![4.0; 3]);
        assert_eq!(judge(&time, 4.9), Verdict::Report);
        assert_eq!(judge(&time, 5.1), Verdict::Above);
        assert_eq!(judge(&time, 1.0), Verdict::Report);
    }

    #[test]
    fn a_bit_identical_case_keeps_its_floor() {
        let v = from_runs("image.mad", Check::Below, vec![0.0, 0.0, 0.0]);
        assert_eq!(v.tolerance, 0.25 / 255.0);
    }
}
