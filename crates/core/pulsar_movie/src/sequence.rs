//! The files of a movie: one image a frame (and its EXR when the job asks),
//! each written atomically, so that a file with a frame's name is a whole
//! frame and a run that was stopped goes on where it was.
//!
//! The folder also holds `<name>.movie.json`, what the frames were made
//! from. A run whose job would draw other pictures refuses the folder rather
//! than mixing two movies, unless it was told to overwrite.

use std::ops::Range;
use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;
use exr::prelude::{Image, SpecificChannels, Vec2, WritableImage as _, f16};

use crate::MovieJob;

/// Bytes a PNG of RGBA8 takes at most, with room for its chunks.
fn png_bound(width: u32, height: u32) -> u64 {
    u64::from(width) * u64::from(height) * 4 + u64::from(height) + 4096
}

/// Bytes an EXR of half-float RGBA takes at most.
fn exr_bound(width: u32, height: u32) -> u64 {
    u64::from(width) * u64::from(height) * 8 + u64::from(height) * 16 + 65536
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
    exr: bool,
}

impl ImageSequence {
    /// Makes the folder and records what the frames come from.
    pub fn open(job: &MovieJob) -> Result<Self, String> {
        let folder = job.output.clone();
        virtual_fs::create_dir_all(&folder).map_err(|e| say("make", &folder, &e))?;
        let this = Self {
            folder,
            name: job.name.clone(),
            width: job.width,
            height: job.height,
            min_free: job.min_free_mb.saturating_mul(1 << 20),
            overwrite: job.overwrite,
            exr: job.exr,
        };
        let record = this.folder.join(format!("{}.movie.json", this.name));
        let settings = job.picture_settings();
        if !job.overwrite {
            if let Ok(old) = virtual_fs::read_to_string(&record) {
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
        let text = serde_json::to_vec_pretty(&settings).map_err(|e| e.to_string())?;
        this.commit(&record, &text)?;
        Ok(this)
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The image of frame `frame`.
    pub fn path(&self, frame: u64) -> PathBuf {
        self.folder.join(format!("{}.{frame:06}.png", self.name))
    }

    /// The EXR of frame `frame`.
    pub fn exr_path(&self, frame: u64) -> PathBuf {
        self.folder.join(format!("{}.{frame:06}.exr", self.name))
    }

    /// Whether a previous run finished the frame.
    pub fn is_finished(&self, frame: u64) -> bool {
        !self.overwrite
            && virtual_fs::is_file(&self.path(frame))
            && (!self.exr || virtual_fs::is_file(&self.exr_path(frame)))
    }

    /// The bytes the unfinished frames of `frames` take at most.
    pub fn estimate(&self, frames: Range<u64>) -> u64 {
        let left = frames.filter(|&frame| !self.is_finished(frame)).count() as u64;
        let mut frame = png_bound(self.width, self.height);
        if self.exr {
            frame = frame.saturating_add(exr_bound(self.width, self.height));
        }
        left.saturating_mul(frame)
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
        let mut file = Vec::new();
        let mut encoder = png::Encoder::new(&mut file, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(pixels).map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
        self.commit(&self.path(frame), &file)
    }

    /// Writes the EXR of frame `frame` from tightly packed rows of four
    /// little-endian `f32`s a pixel, scene-linear. Alpha is written as 1.
    pub fn write_exr(
        &self,
        frame: u64,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> Result<(), String> {
        let expected = u64::from(width) * u64::from(height) * 16;
        if pixels.len() as u64 != expected {
            return Err(format!(
                "frame {frame} has {} bytes of linear colour, {expected} expected",
                pixels.len()
            ));
        }
        self.check_room(exr_bound(width, height))?;
        let channels = SpecificChannels::rgba(|Vec2(x, y): Vec2<usize>| {
            let at = (y * width as usize + x) * 16;
            let channel = |c: usize| {
                let mut bytes = [0; 4];
                bytes.copy_from_slice(&pixels[at + c * 4..at + c * 4 + 4]);
                f16::from_f32(f32::from_le_bytes(bytes))
            };
            (channel(0), channel(1), channel(2), f16::ONE)
        });
        let mut file = std::io::Cursor::new(Vec::new());
        Image::from_channels((width as usize, height as usize), channels)
            .write()
            .to_buffered(&mut file)
            .map_err(|e| say("encode", &self.exr_path(frame), &e))?;
        self.commit(&self.exr_path(frame), file.get_ref())
    }

    fn commit(&self, path: &Path, content: &[u8]) -> Result<(), String> {
        virtual_fs::write_file_atomically(path, content).map_err(|e| say("write", path, &e))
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
        assert!(
            ImageSequence::open(&full)
                .unwrap()
                .write_png(0, &[0; 4])
                .is_err()
        );
    }
}
