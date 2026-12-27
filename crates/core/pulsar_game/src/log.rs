//! A game's log, written by a thread of its own.
//!
//! Drawing, the tick and physics all log. If they wrote the lines themselves,
//! each would stand still for as long as whatever takes the log does: a full
//! pipe, a busy disk. Here they only hand the line over. When the writer falls
//! [`LINES`] behind, further lines are dropped and the game goes on.

use std::io::Write;

use tracing_appender::non_blocking::{ErrorCounter, NonBlocking, NonBlockingBuilder, WorkerGuard};

/// How many lines may wait to be written.
const LINES: usize = 16_384;

/// The writer thread of a log. Dropping it writes the lines that still wait,
/// so keep it until the game has ended, and drop it before
/// [`std::process::exit`], which drops nothing.
#[must_use = "the log ends when this is dropped"]
pub struct LogGuard {
    dropped: ErrorCounter,
    _writer: WorkerGuard,
}

impl Drop for LogGuard {
    fn drop(&mut self) {
        let lines = self.dropped.dropped_lines();
        if lines > 0 {
            tracing::warn!(lines, "The log was written too slowly: lines are missing");
        }
    }
}

/// Send the log to `out`, from a thread of its own.
pub(crate) fn on_a_thread(out: impl Write + Send + 'static) -> (NonBlocking, LogGuard) {
    let (lines, writer) = NonBlockingBuilder::default()
        .lossy(true)
        .buffered_lines_limit(LINES)
        .thread_name("pulsar-log")
        .finish(out);
    let guard = LogGuard {
        dropped: lines.error_counter(),
        _writer: writer,
    };
    (lines, guard)
}

/// Send the log of this program to its standard output. `RUST_LOG` picks what
/// is logged. The `main` of every game calls this first.
pub fn start() -> LogGuard {
    let (lines, guard) = on_a_thread(std::io::stdout());
    let filter = std::env::var("RUST_LOG").unwrap_or_else(|_| "info,psgc=warn".into());
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(lines)
        .init();
    guard
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::time::Duration;

    /// Takes a line only when it is told to, and passes it on.
    struct Slow(Receiver<()>, Sender<Vec<u8>>);

    impl Write for Slow {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let _ = self.0.recv();
            let _ = self.1.send(bytes.to_vec());
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// The thread that logs goes on while nothing takes the log, and the lines
    /// that waited are written at the end.
    #[test]
    fn who_logs_does_not_wait_for_the_writer() {
        let (go_on, told) = channel();
        let (written, read) = channel();
        let (mut lines, guard) = on_a_thread(Slow(told, written));
        // Would never return if a line were written here.
        for line in [b"0\n", b"1\n", b"2\n"] {
            lines.write_all(line).unwrap();
        }
        assert!(read.try_recv().is_err(), "nothing was written yet");
        drop(go_on);
        drop(guard);
        let next = || read.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!([next(), next(), next()], [b"0\n", b"1\n", b"2\n"]);
    }
}
