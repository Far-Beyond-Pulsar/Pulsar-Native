//! A game's log, written by a thread of its own.
//!
//! Drawing, the tick and physics all log. If they wrote the lines themselves,
//! each would stand still for as long as whatever takes the log does: a full
//! pipe, a busy disk. Here they only hand the line over. When the writer falls
//! [`LINES`] behind, further lines are dropped and the game goes on.

use std::io::Write;
use std::time::{Duration, Instant};

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
use crate::crash_report::run_log;
use tracing_appender::non_blocking::{ErrorCounter, NonBlocking, NonBlockingBuilder, WorkerGuard};
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

pub use crate::log_sinks::{add_sink, LogSink};

/// How many lines may wait to be written.
const LINES: usize = 16_384;
/// How long the end of a log waits for room for its note on missing lines.
const NOTE_WAIT: Duration = Duration::from_millis(500);
/// How long the end of a log waits for the lines that are still to be written.
const CLOSE_WAIT: Duration = Duration::from_secs(2);

/// The writer thread of a log. Dropping it writes the lines that still wait,
/// so keep it until the game has ended, and drop it before
/// [`std::process::exit`], which drops nothing.
#[must_use = "the log ends when this is dropped"]
pub struct LogGuard(Vec<Writer>);

struct Writer {
    dropped: ErrorCounter,
    thread: WorkerGuard,
}

impl Drop for LogGuard {
    fn drop(&mut self) {
        for Writer { dropped, thread } in std::mem::take(&mut self.0) {
            note_missing(&dropped);
            close(thread);
        }
    }
}

/// Say how many lines were dropped. The note goes through the same queue as
/// the lines it is about, which may still be full, so try until it is taken.
fn note_missing(dropped: &ErrorCounter) {
    let lines = dropped.dropped_lines();
    if lines == 0 {
        return;
    }
    let until = Instant::now() + NOTE_WAIT;
    loop {
        let before = dropped.dropped_lines();
        tracing::warn!(lines, "The log was written too slowly: lines are missing");
        if dropped.dropped_lines() == before || Instant::now() >= until {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// End the writer on a thread that can be left behind: with a full queue and
/// nothing taking standard output, `WorkerGuard`'s drop prints there, and
/// would keep an ended game from exiting.
fn close(writer: WorkerGuard) {
    let (done, closed) = std::sync::mpsc::channel::<()>();
    let spawned = editor_task_queue::spawn_thread(
        editor_task_queue::ThreadSpec::new(
            "pulsar-log-close",
            editor_task_queue::ThreadRole::Service,
        )
        .owner("pulsar_game"),
        move || {
            drop(writer);
            let _ = done.send(());
        },
    );
    if spawned.is_ok() {
        let _ = closed.recv_timeout(CLOSE_WAIT);
    }
}

/// Send the log to `out`, from a thread of its own.
pub(crate) fn on_a_thread(out: impl Write + Send + 'static) -> (NonBlocking, LogGuard) {
    let (lines, thread) = NonBlockingBuilder::default()
        .lossy(true)
        .buffered_lines_limit(LINES)
        .thread_name("pulsar-log")
        .finish(out);
    let writer = Writer {
        dropped: lines.error_counter(),
        thread,
    };
    (lines, LogGuard(vec![writer]))
}

/// The layer that feeds the [`add_sink`] sinks, from a thread of its own.
pub(crate) fn to_sinks<S>() -> (impl tracing_subscriber::Layer<S>, LogGuard)
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    use tracing_subscriber::Layer as _;

    let (lines, guard) = on_a_thread(crate::log_sinks::Sinks);
    let wanted = tracing_subscriber::filter::dynamic_filter_fn(|_, _| crate::log_sinks::wanted());
    let layer = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(lines)
        .with_filter(wanted);
    (layer, guard)
}

/// Send the log of this program to its standard output, and a released game's
/// to its file (`crash_report`). `RUST_LOG` picks what is logged. The `main` of
/// every game calls this first.
pub fn start() -> LogGuard {
    let filter = std::env::var("RUST_LOG").unwrap_or_else(|_| "info,psgc=warn".into());
    let (lines, mut guard) = on_a_thread(std::io::stdout());
    let log = tracing_subscriber::registry().with(tracing_subscriber::EnvFilter::new(filter));
    // Before standard output's: the two share how a span's fields are
    // written, and those would have that one's colours.
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    let log = {
        use tracing_subscriber::Layer as _;

        let (lines, mut file) = on_a_thread(run_log::Lines);
        guard.0.append(&mut file.0);
        let wanted = tracing_subscriber::filter::dynamic_filter_fn(|_, _| run_log::wanted());
        log.with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(lines)
                .with_filter(wanted),
        )
    };
    // Before standard output's, for the same reason as the file's.
    let (sinks, mut added) = to_sinks();
    guard.0.append(&mut added.0);
    let log = log.with(sinks);
    let log = log.with(tracing_subscriber::fmt::layer().with_writer(lines));
    log.init();
    guard
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, Receiver, Sender};

    /// Takes a line only when it is told to, or after a while so that a test
    /// fails and does not hang, and passes it on.
    struct Slow(Receiver<()>, Sender<Vec<u8>>);

    impl Write for Slow {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let _ = self.0.recv_timeout(Duration::from_secs(5));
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
        // Would take a while if a line were written here.
        for line in [b"0\n", b"1\n", b"2\n"] {
            lines.write_all(line).unwrap();
        }
        assert!(read.try_recv().is_err(), "nothing was written yet");
        drop(go_on);
        drop(guard);
        let next = || read.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!([next(), next(), next()], [b"0\n", b"1\n", b"2\n"]);
    }

    /// The note on missing lines is written even when the queue is still full
    /// as the log ends.
    #[test]
    fn missing_lines_are_told_of_when_the_queue_is_full_at_the_end() {
        let (go_on, told) = channel::<()>();
        let (written, read) = channel();
        let (mut lines, guard) = on_a_thread(Slow(told, written));
        let log = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(lines.clone())
            .finish();
        for _ in 0..LINES + 10 {
            lines.write_all(b"x\n").unwrap();
        }
        let later = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            drop(go_on);
        });
        tracing::subscriber::with_default(log, || drop(guard));
        later.join().unwrap();
        let mut all = Vec::new();
        while let Ok(line) = read.recv_timeout(Duration::from_secs(10)) {
            all.extend(line);
        }
        assert!(String::from_utf8_lossy(&all).contains("lines are missing"));
    }
}
