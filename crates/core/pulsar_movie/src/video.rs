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

/// Encode `frames`, all of them on disk, to `<name>.mp4` beside them.
pub fn encode(
    job: &MovieJob,
    files: &ImageSequence,
    frames: Range<u64>,
) -> Result<PathBuf, String> {
    let video = files.folder().join(format!("{}.mp4", job.name));
    // ffmpeg takes the container from the extension.
    let staging = files.folder().join(format!("{}.partial.mp4", job.name));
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
        .args(["-c:v", "libx264", "-crf", "17", "-pix_fmt", "yuv420p"])
        .args(
            job.audio
                .then_some(["-c:a", "aac", "-b:a", "256k"])
                .into_iter()
                .flatten(),
        )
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
    virtual_fs::rename(&staging, &video)
        .map_err(|e| format!("cannot write {}: {e}", video.display()))?;
    Ok(video)
}
