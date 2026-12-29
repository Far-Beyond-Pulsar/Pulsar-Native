//! The files of a movie: one image a frame, each written beside its name and
//! renamed into place, so that a file with a frame's name is a whole frame
//! and a run that was stopped goes on where it was.
//!
//! The folder also holds `<name>.movie.json`, what the frames were made
//! from. A run whose job would draw other pictures refuses the folder rather
//! than mixing two movies, unless it was told to overwrite.

use std::io::Write as _;
use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::MovieJob;

/// Bytes a PNG of RGBA8 takes at most, with room for its chunks.
fn png_bound(width: u32, height: u32) -> u64 {
    u64::from(width) * u64::from(height) * 4 + u64::from(height) + 4096
}

/// The image sequence a job writes.
#[derive(Debug)]
pub struct ImageSequence {
    folder: PathBuf,
    name: String,
    width: u32,
    height: u32,
    min_free: u64,
    overwrite: bool,
}

impl ImageSequence {
    /// Makes the folder and records what the frames come from.
    pub fn open(job: &MovieJob) -> Result<Self, String> {
        let folder = job.output.clone();
        std::fs::create_dir_all(&folder).map_err(|e| say("make", &folder, &e))?;
        let this = Self {
            folder,
            name: job.name.clone(),
            width: job.width,
            height: job.height,
            min_free: job.min_free_mb.saturating_mul(1 << 20),
            overwrite: job.overwrite,
        };
        let record = this.folder.join(format!("{}.movie.json", this.name));
        let settings = job.picture_settings();
        if !job.overwrite {
            if let Ok(old) = std::fs::read_to_string(&record) {
                if serde_json::from_str::<serde_json::Value>(&old)
                    .ok()
                    .as_ref()
                    != Some(&settings)
                {
                    return Err(format!(
                        "{} holds frames of a different job (see {}): change the output or \
                         the name, or set `overwrite`",
                        this.folder.display(),
                        record.display()
                    ));
                }
                return Ok(this);
            }
        }
        this.commit(&record, |file| {
            serde_json::to_writer_pretty(file, &settings).map_err(|e| e.to_string())
        })?;
        Ok(this)
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The file of frame `frame`.
    pub fn path(&self, frame: u64) -> PathBuf {
        self.folder.join(format!("{}.{frame:06}.png", self.name))
    }

    /// Whether a previous run finished the frame.
    pub fn is_finished(&self, frame: u64) -> bool {
        !self.overwrite && self.path(frame).is_file()
    }

    /// The bytes the unfinished frames of `frames` take at most.
    pub fn estimate(&self, frames: Range<u64>) -> u64 {
        let left = frames.filter(|&frame| !self.is_finished(frame)).count() as u64;
        left.saturating_mul(png_bound(self.width, self.height))
    }

    /// Fails when `bytes` more would leave less room than the job keeps free.
    pub fn check_room(&self, bytes: u64) -> Result<(), String> {
        let Some(free) = free_space(&self.folder) else {
            // A disk the system does not describe (a network share): the
            // write itself says when it is full.
            return Ok(());
        };
        if free < self.min_free.saturating_add(bytes) {
            return Err(format!(
                "not enough room in {}: {} MB free, {} MB needed and {} MB kept free",
                self.folder.display(),
                free >> 20,
                bytes >> 20,
                self.min_free >> 20
            ));
        }
        Ok(())
    }

    /// Writes frame `frame`: tightly packed RGBA8 rows, sRGB encoded.
    pub fn write_png(&self, frame: u64, pixels: &[u8]) -> Result<(), String> {
        let expected = u64::from(self.width) * u64::from(self.height) * 4;
        if pixels.len() as u64 != expected {
            return Err(format!(
                "frame {frame} has {} bytes, {expected} expected",
                pixels.len()
            ));
        }
        self.check_room(png_bound(self.width, self.height))?;
        self.commit(&self.path(frame), |file| {
            let mut encoder = png::Encoder::new(file, self.width, self.height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
            encoder.set_compression(png::Compression::Fast);
            let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
            writer.write_image_data(pixels).map_err(|e| e.to_string())?;
            writer.finish().map_err(|e| e.to_string())
        })
    }

    /// Writes `path` through `<path>.tmp` and a rename.
    fn commit(
        &self,
        path: &Path,
        write: impl FnOnce(&mut std::io::BufWriter<std::fs::File>) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut staging = path.as_os_str().to_owned();
        staging.push(".tmp");
        let staging = PathBuf::from(staging);
        let written = (|| {
            let file = std::fs::File::create(&staging).map_err(|e| e.to_string())?;
            let mut file = std::io::BufWriter::new(file);
            write(&mut file)?;
            file.flush().map_err(|e| e.to_string())?;
            drop(file);
            std::fs::rename(&staging, path).map_err(|e| e.to_string())
        })();
        written.map_err(|e| {
            let _ = std::fs::remove_file(&staging);
            say("write", path, &e)
        })
    }
}

fn say(what: &str, path: &Path, error: &dyn std::fmt::Display) -> String {
    format!("cannot {what} {}: {error}", path.display())
}

/// Bytes free on the disk `path` is on, where the system says.
fn free_space(path: &Path) -> Option<u64> {
    let path = std::path::absolute(path).ok()?;
    sysinfo::Disks::new_with_refreshed_list()
        .list()
        .iter()
        .filter(|disk| path.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().as_os_str().len())
        .map(|disk| disk.available_space())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(folder: &Path) -> MovieJob {
        serde_json::from_value(serde_json::json!({
            "driver": "d", "output": folder, "name": "shot",
            "width": 2, "height": 2, "min_free_mb": 0
        }))
        .unwrap()
    }

    #[test]
    fn finished_frames_are_skipped_and_leftovers_are_not_frames() {
        let dir = tempfile::tempdir().unwrap();
        let sequence = ImageSequence::open(&job(dir.path())).unwrap();
        sequence.write_png(1, &[255; 16]).unwrap();
        std::fs::write(dir.path().join("shot.000002.png.tmp"), b"half").unwrap();
        assert!(sequence.is_finished(1));
        assert!(!sequence.is_finished(2));
        assert_eq!(sequence.estimate(0..3), 2 * png_bound(2, 2));
        let again = ImageSequence::open(&job(dir.path())).unwrap();
        assert!(again.is_finished(1));
    }

    #[test]
    fn another_jobs_folder_is_refused_unless_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        ImageSequence::open(&job(dir.path()))
            .unwrap()
            .write_png(0, &[0; 16])
            .unwrap();
        let mut other = job(dir.path());
        other.width = 4;
        assert!(ImageSequence::open(&other).is_err());
        other.overwrite = true;
        let sequence = ImageSequence::open(&other).unwrap();
        assert!(!sequence.is_finished(0), "overwrite renders it again");
    }

    #[test]
    fn a_full_disk_and_a_wrong_size_fail() {
        let dir = tempfile::tempdir().unwrap();
        let mut full = job(dir.path());
        full.min_free_mb = u64::MAX >> 20;
        let sequence = ImageSequence::open(&full).unwrap();
        if free_space(dir.path()).is_some() {
            assert!(sequence.write_png(0, &[0; 16]).is_err());
        }
        let sequence = ImageSequence::open(&full);
        assert!(sequence.is_ok());
        assert!(ImageSequence::open(&full)
            .unwrap()
            .write_png(0, &[0; 4])
            .is_err());
    }
}
