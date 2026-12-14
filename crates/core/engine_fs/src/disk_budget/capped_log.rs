//! A log file that cannot grow without bound.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Writes a log of at most three segments, so a message repeated in a loop
/// costs a fixed amount of disk:
///
/// - `<name>.log`: the newest lines, at the path given;
/// - `<name>.start.log`: the first segment, kept: how the run started;
/// - `<name>.previous.log`: the segment before the current one. What was
///   between it and the start is gone.
pub struct CappedLog {
    path: PathBuf,
    segment_bytes: u64,
    /// `None` only while rotating, or after a reopen failed.
    file: Option<File>,
    written: u64,
    kept_start: bool,
}

impl CappedLog {
    /// Open `path` for appending, with at most `segment_bytes` in each segment.
    pub fn open(path: impl Into<PathBuf>, segment_bytes: u64) -> io::Result<Self> {
        let path = path.into();
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let written = file.metadata()?.len();
        Ok(Self {
            path,
            segment_bytes: segment_bytes.max(1),
            file: Some(file),
            written,
            kept_start: false,
        })
    }

    fn sibling(&self, which: &str) -> PathBuf {
        let stem = self.path.file_stem().unwrap_or_default().to_string_lossy();
        self.path.with_file_name(format!("{stem}.{which}.log"))
    }

    fn rotate(&mut self) -> io::Result<()> {
        // Closed first: Windows refuses to rename some open files.
        self.file = None;
        let to = self.sibling(if self.kept_start { "previous" } else { "start" });
        let renamed = fs::rename(&self.path, &to).is_ok();
        self.kept_start |= renamed;
        // A rename that failed (another process holds the file) empties it
        // instead: the limit holds either way.
        let file = if renamed {
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?
        } else {
            File::create(&self.path)?
        };
        self.file = Some(file);
        self.written = 0;
        let note = format!(
            "--- continued: the log is capped; earlier lines are in {} ---\n",
            display_name(&to)
        );
        self.append(note.as_bytes())
    }

    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        let Some(file) = &mut self.file else {
            return Err(io::Error::other("the log file could not be reopened"));
        };
        file.write_all(bytes)?;
        self.written += bytes.len() as u64;
        Ok(())
    }
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

impl Write for CappedLog {
    /// Takes all of `buffer`. A segment ends between two writes, so a line
    /// written whole is never split; one longer than a segment is cut to it.
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let kept = &buffer[..buffer.len().min(self.segment_bytes as usize)];
        if self.file.is_none()
            || (self.written > 0 && self.written + kept.len() as u64 > self.segment_bytes)
        {
            self.rotate()?;
        }
        self.append(kept)?;
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut self.file {
            Some(file) => file.flush(),
            None => Ok(()),
        }
    }
}
