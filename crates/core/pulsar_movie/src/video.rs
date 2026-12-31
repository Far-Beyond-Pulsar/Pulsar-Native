//! The frames as a video, with the `ffmpeg` the user installed: found on
//! `PATH` or nowhere, never fetched. The frames stay as they are.

use std::ops::Range;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use engine_fs::virtual_fs;

use crate::{ImageSequence, MovieJob};

fn ffmpeg() -> Command {
    let mut command = Command::new("ffmpeg");
    command.args(["-hide_banner", "-loglevel", "error"]);
    command.stdin(Stdio::null()).stdout(Stdio::null());
    command
}

/// Fails when this machine has no `ffmpeg` to run, before frames are rendered
/// for nothing.
pub fn find_encoder() -> Result<(), String> {
    match ffmpeg().arg("-version").status() {
        Ok(status) if status.success() => Ok(()),
        _ => Err("the job asks for a video, and there is no `ffmpeg` on PATH".into()),
    }
}

/// A kind of video file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Video {
    /// H.264: plays everywhere, has no alpha.
    Mp4,
    /// VP9: has the alpha of a job whose background is clear.
    Webm,
}

impl Video {
    /// The ones `job` asks for.
    pub fn of(job: &MovieJob) -> impl Iterator<Item = Self> {
        let mp4 = job.video.then_some(Self::Mp4);
        mp4.into_iter().chain(job.webm.then_some(Self::Webm))
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Webm => "webm",
        }
    }

    fn picture(self) -> &'static str {
        match self {
            Self::Mp4 => "-c:v libx264 -crf 17",
            Self::Webm => "-c:v libvpx-vp9 -crf 15 -b:v 0 -row-mt 1",
        }
    }

    /// How the pixels are kept. VP9 refuses alpha beside its alternate
    /// reference frames.
    fn pixels(self, clear: bool) -> &'static str {
        match self {
            Self::Webm if clear => "-pix_fmt yuva420p -auto-alt-ref 0",
            _ => "-pix_fmt yuv420p",
        }
    }

    fn sound(self) -> &'static str {
        match self {
            Self::Mp4 => "-c:a aac -b:a 256k",
            Self::Webm => "-c:a libopus -b:a 192k",
        }
    }
}

/// The colours as HD video has them, and said so in the file: without it
/// ffmpeg converts as for SD, and players read the result as HD, which shifts
/// every colour.
const COLOUR: &str = "-vf scale=out_color_matrix=bt709:out_range=tv -colorspace bt709 \
                      -color_primaries bt709 -color_trc iec61966-2-1";

/// Encode `frames`, all of them on disk, to a video beside them.
pub fn encode(
    video: Video,
    job: &MovieJob,
    files: &ImageSequence,
    frames: Range<u64>,
) -> Result<PathBuf, String> {
    let extension = video.extension();
    let target = files.folder().join(format!("{}.{extension}", job.name));
    // ffmpeg takes the container from the extension.
    let staging = files
        .folder()
        .join(format!("{}.partial.{extension}", job.name));
    // A `%` of the name is not part of the frame number's pattern.
    let pattern = files.folder().display().to_string().replace('%', "%%");
    let pattern = PathBuf::from(pattern).join(format!("{}.%06d.png", job.name.replace('%', "%%")));
    let rate = format!(
        "{}/{}",
        job.frame_rate.numerator, job.frame_rate.denominator
    );
    let mut command = ffmpeg();
    command
        .args(["-y", "-framerate", &rate])
        .args(["-start_number", &frames.start.to_string()])
        .arg("-i")
        .arg(&pattern);
    if job.audio {
        // The WAV is cut to the same range as the frames.
        command
            .arg("-i")
            .arg(files.folder().join(format!("{}.wav", job.name)));
    }
    let output = command
        .args(["-frames:v", &(frames.end - frames.start).to_string()])
        .args(COLOUR.split_whitespace())
        .args(video.picture().split_whitespace())
        .args(video.pixels(job.is_clear()).split_whitespace())
        .args(if job.audio { video.sound() } else { "" }.split_whitespace())
        .arg(&staging)
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("cannot run ffmpeg: {e}"))?;
    if !output.status.success() {
        let _ = virtual_fs::delete_path(&staging);
        return Err(format!(
            "ffmpeg failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    virtual_fs::rename(&staging, &target)
        .map_err(|e| format!("cannot write {}: {e}", target.display()))?;
    Ok(target)
}
