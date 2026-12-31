//! What a render process is asked to do, as the JSON file `--render-movie`
//! names.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Frames a second, as a fraction, so that 23.976 is exact (24000/1001).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameRate {
    pub numerator: u32,
    #[serde(default = "one")]
    pub denominator: u32,
}

fn one() -> u32 {
    1
}

impl Default for FrameRate {
    fn default() -> Self {
        Self {
            numerator: 24,
            denominator: 1,
        }
    }
}

impl FrameRate {
    /// Seconds from the start to frame `frame`, computed from the number so
    /// that it does not drift.
    pub fn time_of(self, frame: u64) -> f64 {
        frame as f64 * f64::from(self.denominator) / f64::from(self.numerator)
    }

    /// Seconds a frame.
    pub fn frame_seconds(self) -> f64 {
        self.time_of(1)
    }

    /// Frames of a movie `seconds` long: the last one starts before the end.
    pub fn frames_in(self, seconds: f64) -> u64 {
        let frames = seconds * f64::from(self.numerator) / f64::from(self.denominator);
        // A length that is a whole number of frames stays one.
        (frames - 1e-6).ceil().max(1.0) as u64
    }
}

/// A movie to render.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MovieJob {
    /// The level, relative to the content root; `None`: the startup level.
    #[serde(default)]
    pub level: Option<String>,
    /// The id of a [`MovieDriverRegistration`](crate::MovieDriverRegistration).
    pub driver: String,
    /// What the driver is given (which sequence, ...).
    #[serde(default)]
    pub driver_input: serde_json::Value,
    /// The folder the files go into. Relative: to the job file's folder.
    pub output: PathBuf,
    /// The files' name: `<name>.000123.png`.
    pub name: String,
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_height")]
    pub height: u32,
    #[serde(default)]
    pub frame_rate: FrameRate,
    /// The first frame to render.
    #[serde(default)]
    pub first_frame: u64,
    /// The last frame to render; `None`: to the end of the driver's length.
    #[serde(default)]
    pub last_frame: Option<u64>,
    /// Frames simulated and drawn before the first one kept: particles and
    /// physics run up, temporal histories settle.
    #[serde(default = "default_warmup")]
    pub warmup_frames: u32,
    /// Frames drawn at a camera cut before the first one kept, the game
    /// standing still.
    #[serde(default = "default_cut_warmup")]
    pub cut_warmup_frames: u32,
    /// How long one frame may take to have everything it shows before the
    /// render fails.
    #[serde(default = "default_settle_timeout")]
    pub settle_timeout_seconds: f32,
    /// Room that must stay free on the output's disk.
    #[serde(default = "default_min_free")]
    pub min_free_mb: u64,
    /// Render every frame again, replacing what a previous run wrote.
    /// Otherwise finished frames are kept and skipped.
    #[serde(default)]
    pub overwrite: bool,
    /// Moments each frame is drawn at and averaged, in linear HDR before the
    /// tone map: motion blur, and anti-aliasing from jittering each one. 1:
    /// one moment, the frame's time.
    #[serde(default = "one")]
    pub samples: u32,
    /// How long of the frame the shutter is open, as the angle of a film
    /// camera's: 360 is the whole frame, 180 half of it. Used when `samples`
    /// is above 1.
    #[serde(default = "default_shutter")]
    pub shutter_angle: f32,
    /// Also write each frame as `<name>.000123.exr`: the scene-linear picture
    /// before exposure, tone map and grade, as 16-bit floats.
    #[serde(default)]
    pub exr: bool,
    /// Also encode the frames to `<name>.mp4` with the `ffmpeg` on this
    /// machine's `PATH` (nothing is downloaded).
    #[serde(default)]
    pub video: bool,
    /// Also encode the frames to `<name>.webm`, which keeps what a
    /// `background` leaves clear. The same `ffmpeg` does it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub webm: bool,
    /// Also write the sound of the frames to `<name>.wav`, mixed by the
    /// audio plugin without a device, and put it in the video.
    #[serde(default)]
    pub audio: bool,
    /// What each frame starts from: sRGB and an alpha, not multiplied. The
    /// files keep the alpha, so `[0, 0, 0, 0]` gives a picture that is clear
    /// where nothing is drawn. It shows only through a pipeline that does not
    /// cover the picture itself, such as one of a plugin's screen layer alone.
    /// `None`: the pipeline fills the picture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<[u8; 4]>,
    /// A renderer debug view whose picture is the frame (the reference path
    /// tracer's). `None`: the pipeline's own picture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug_view: Option<u32>,
    /// Times each moment is drawn, the game standing still, before it is
    /// kept: what a view that sums over frames needs to converge.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub draws_per_moment: u32,
}

fn is_one(n: &u32) -> bool {
    *n == 1
}

fn default_shutter() -> f32 {
    180.0
}

fn default_width() -> u32 {
    1920
}
fn default_height() -> u32 {
    1080
}
fn default_warmup() -> u32 {
    32
}
fn default_cut_warmup() -> u32 {
    8
}
fn default_settle_timeout() -> f32 {
    120.0
}
fn default_min_free() -> u64 {
    2048
}

impl MovieJob {
    /// The job of the file at `path`, its output folder made absolute.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = engine_fs::virtual_fs::read_to_string(path)
            .map_err(|e| format!("cannot read the job {}: {e}", path.display()))?;
        let mut job: Self = serde_json::from_str(&text)
            .map_err(|e| format!("{}: not a movie job: {e}", path.display()))?;
        if job.output.is_relative() {
            let base = path.parent().unwrap_or_else(|| Path::new("."));
            job.output = base.join(&job.output);
        }
        job.output = std::path::absolute(&job.output)
            .map_err(|e| format!("{}: {e}", job.output.display()))?;
        job.check()?;
        Ok(job)
    }

    /// Why this job cannot be rendered, if it cannot.
    pub fn check(&self) -> Result<(), String> {
        let FrameRate {
            numerator,
            denominator,
        } = self.frame_rate;
        if numerator == 0 || denominator == 0 {
            return Err("frame_rate needs a numerator and a denominator above 0".into());
        }
        if !(1..=16384).contains(&self.width) || !(1..=16384).contains(&self.height) {
            return Err(format!(
                "{}x{} is no frame size: 1 to 16384 a side",
                self.width, self.height
            ));
        }
        let name_ok = !self.name.is_empty()
            && !self.name.starts_with('.')
            && !self
                .name
                .chars()
                .any(|c| "/\\:*?\"<>|".contains(c) || c.is_control());
        if !name_ok {
            return Err(format!("`{}` is no file name", self.name));
        }
        if self.last_frame.is_some_and(|last| last < self.first_frame) {
            return Err("last_frame is before first_frame".into());
        }
        if self.settle_timeout_seconds.is_nan() || self.settle_timeout_seconds <= 0.0 {
            return Err("settle_timeout_seconds must be above 0".into());
        }
        if !(1..=65536).contains(&self.draws_per_moment) {
            return Err("draws_per_moment must be 1 to 65536".into());
        }
        if !(1..=1024).contains(&self.samples) {
            return Err("samples must be 1 to 1024".into());
        }
        if !(self.shutter_angle > 0.0 && self.shutter_angle <= 360.0) {
            return Err("shutter_angle must be above 0 and at most 360".into());
        }
        if self.background.is_some() && (self.samples > 1 || self.exr) {
            return Err(
                "a background works without `samples` and `exr`: what they add up is the \
                 scene's light, which has no alpha"
                    .into(),
            );
        }
        if self.video && self.is_clear() {
            return Err("an MP4 cannot be transparent: use `webm`".into());
        }
        if (self.video || self.webm)
            && (!self.width.is_multiple_of(2) || !self.height.is_multiple_of(2))
        {
            return Err("video needs an even width and height".into());
        }
        Ok(())
    }

    /// Whether the pictures have parts to see through.
    pub fn is_clear(&self) -> bool {
        self.background.is_some_and(|[.., alpha]| alpha < 255)
    }

    /// The moments frame `frame` is drawn at, in order: its own time for one
    /// sample, otherwise spread over the part of the frame the shutter is
    /// open. All of a frame's come before the next frame's.
    pub fn sample_times(&self, frame: u64) -> Vec<f64> {
        let start = self.frame_rate.time_of(frame);
        if self.samples <= 1 {
            return vec![start];
        }
        let open = f64::from(self.shutter_angle) / 360.0 * self.frame_rate.frame_seconds();
        (0..self.samples)
            .map(|sample| start + open * (f64::from(sample) + 0.5) / f64::from(self.samples))
            .collect()
    }

    /// The frames to render of a movie `length` seconds long.
    pub fn frames(&self, length: f64) -> Result<std::ops::Range<u64>, String> {
        if !(length.is_finite() && length > 0.0) {
            return Err(format!(
                "the driver's length is {length} s: nothing to render"
            ));
        }
        let end = self.frame_rate.frames_in(length);
        let end = self.last_frame.map_or(end, |last| end.min(last + 1));
        if self.first_frame >= end {
            return Err(format!(
                "first_frame {} is past the movie's {end} frames",
                self.first_frame
            ));
        }
        Ok(self.first_frame..end)
    }

    /// Everything that decides what a frame looks like, to notice that the
    /// files of a previous run were made by another job.
    pub fn picture_settings(&self) -> serde_json::Value {
        let mut settings = serde_json::to_value(self).unwrap_or_default();
        if let Some(settings) = settings.as_object_mut() {
            for name in [
                "output",
                "first_frame",
                "last_frame",
                "settle_timeout_seconds",
                "min_free_mb",
                "overwrite",
                // Further files of the same pictures.
                "exr",
                "video",
                "webm",
                "audio",
            ] {
                settings.remove(name);
            }
        }
        settings
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job() -> MovieJob {
        serde_json::from_value(serde_json::json!({
            "driver": "d", "output": "out", "name": "shot"
        }))
        .unwrap()
    }

    #[test]
    fn a_whole_number_of_frames_stays_one() {
        let rate = FrameRate {
            numerator: 24000,
            denominator: 1001,
        };
        assert_eq!(rate.frames_in(rate.time_of(48)), 48);
        assert_eq!(FrameRate::default().frames_in(2.0), 48);
        assert_eq!(FrameRate::default().frames_in(2.01), 49);
        assert_eq!(FrameRate::default().frames_in(0.001), 1);
    }

    #[test]
    fn the_range_is_cut_to_the_length() {
        let mut job = job();
        assert_eq!(job.frames(1.0).unwrap(), 0..24);
        job.first_frame = 10;
        job.last_frame = Some(100);
        assert_eq!(job.frames(1.0).unwrap(), 10..24);
        job.first_frame = 24;
        job.last_frame = None;
        assert!(job.frames(1.0).is_err());
        assert!(job.frames(0.0).is_err());
    }

    #[test]
    fn bad_names_and_sizes_are_refused() {
        for name in ["", ".x", "a/b", "a:b"] {
            let mut bad = job();
            bad.name = name.into();
            assert!(bad.check().is_err(), "{name}");
        }
        let mut bad = job();
        bad.width = 0;
        assert!(bad.check().is_err());
        assert!(job().check().is_ok());
    }

    #[test]
    fn a_clear_background_goes_where_alpha_is_kept() {
        let mut job = job();
        job.background = Some([0, 0, 0, 0]);
        job.webm = true;
        assert!(job.check().is_ok());
        job.video = true;
        assert!(job.check().is_err(), "an MP4 has no alpha");
        job.background = Some([0, 0, 0, 255]);
        assert!(job.check().is_ok());
        job.samples = 4;
        assert!(job.check().is_err(), "added up light has no alpha");
    }

    #[test]
    fn samples_cover_the_open_shutter_in_order() {
        let mut job = job();
        assert_eq!(job.sample_times(12), vec![0.5]);
        job.samples = 4;
        let times = job.sample_times(0);
        let frame = 1.0 / 24.0;
        assert_eq!(times.len(), 4);
        assert!(times.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(times[0] > 0.0 && times[3] < frame / 2.0);
        job.shutter_angle = 360.0;
        assert!(job.sample_times(0)[3] < job.sample_times(1)[0]);
        job.shutter_angle = 0.0;
        assert!(job.check().is_err());
    }

    #[test]
    fn the_range_does_not_change_the_picture() {
        let mut other = job();
        other.first_frame = 3;
        other.overwrite = true;
        assert_eq!(job().picture_settings(), other.picture_settings());
        other.width = 640;
        assert_ne!(job().picture_settings(), other.picture_settings());
    }
}
