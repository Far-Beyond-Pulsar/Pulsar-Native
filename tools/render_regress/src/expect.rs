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
//! speckle pixel). A value a build only reports (GPU times, this machine's)
//! takes a wide band and never fails.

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
    /// Reported only (this machine's numbers): never fails.
    Report,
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

/// How a value is judged, from its name and whether its metric only reports.
pub fn check_for(value: &str, report_only: bool) -> Check {
    if report_only {
        return Check::Report;
    }
    match value {
        "mad" | "tile_max" => Check::Below,
        _ => Check::Near,
    }
}

/// The resolution of a value: no tolerance is set below it.
pub fn floor(value: &str, reference: f64) -> f64 {
    match value {
        // A quarter of an 8-bit display step on average over the image; a
        // whole step within a tile (fewer pixels to average its rounding).
        "mad" => 0.25 / 255.0,
        "tile_max" => 1.0 / 255.0,
        // 0.2% of the light.
        "lum_ratio" | "ratio" | "mre" => 0.002,
        // One speckle pixel a frame; an event frame.
        "speckle_px" | "events" => 1.0,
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
    let short = name.rsplit('.').next().unwrap_or(name);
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
    fn a_bit_identical_case_keeps_its_floor() {
        let v = from_runs("image.mad", Check::Below, vec![0.0, 0.0, 0.0]);
        assert_eq!(v.tolerance, 0.25 / 255.0);
    }
}
