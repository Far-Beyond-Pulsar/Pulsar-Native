//! What a render process tells whoever launched it: one line of standard
//! output per event, [`PREFIX`] and the event as JSON.

use serde::{Deserialize, Serialize};

pub const PREFIX: &str = "PULSAR_MOVIE_PROGRESS ";

/// An event of a render.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Progress {
    /// The level is loaded and the driver is ready.
    Started {
        /// Frames of this run, the ones already on disk included.
        total: u64,
        /// Frames already finished by a previous run, skipped.
        skipped: u64,
        /// At most this much is still to be written.
        estimated_bytes: u64,
    },
    /// What the process is doing that takes a while.
    Phase {
        name: String,
    },
    /// A frame is on disk.
    Frame {
        frame: u64,
        done: u64,
        total: u64,
    },
    Finished {
        written: u64,
        skipped: u64,
        output: String,
    },
    Failed {
        message: String,
    },
}

impl Progress {
    /// The line to print.
    pub fn line(&self) -> String {
        format!(
            "{PREFIX}{}",
            serde_json::to_string(self).unwrap_or_else(|_| "{}".into())
        )
    }

    /// The event a line of the process's output carries, if it carries one.
    pub fn parse(line: &str) -> Option<Self> {
        serde_json::from_str(line.trim_end().strip_prefix(PREFIX)?).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_reads_back() {
        let event = Progress::Frame {
            frame: 4,
            done: 5,
            total: 48,
        };
        assert_eq!(Progress::parse(&event.line()), Some(event));
        assert_eq!(Progress::parse("hello"), None);
    }
}
