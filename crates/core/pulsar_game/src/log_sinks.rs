//! Places the game's own code sends the log to, beside standard output and the
//! files: [`add_sink`](crate::log::add_sink).

use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

type Added = (usize, Box<dyn Write + Send>);

static SINKS: Mutex<Vec<Added>> = Mutex::new(Vec::new());
/// How many there are: read for every event that is logged.
static COUNT: AtomicUsize = AtomicUsize::new(0);
static NEXT: AtomicUsize = AtomicUsize::new(0);

fn sinks() -> MutexGuard<'static, Vec<Added>> {
    SINKS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A place the log goes to, until this is dropped.
#[must_use = "the sink is removed when this is dropped"]
pub struct LogSink(usize);

impl Drop for LogSink {
    fn drop(&mut self) {
        let mut sinks = sinks();
        sinks.retain(|(id, _)| *id != self.0);
        COUNT.store(sinks.len(), Ordering::Relaxed);
    }
}

/// Also send the log to `sink`: each write is one line as it appears on
/// standard output, without colours, and what `RUST_LOG` picks.
///
/// A game's `main` or its own code may call this at any time, before or after
/// the log starts. Lines are written by a thread of the log, so a slow sink
/// does not stop the game, but it delays the other sinks. A sink must not add
/// or remove a sink. A game that runs inside the editor logs to the editor, and
/// its sinks get nothing.
pub fn add_sink(sink: impl Write + Send + 'static) -> LogSink {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut sinks = sinks();
    sinks.push((id, Box::new(sink)));
    COUNT.store(sinks.len(), Ordering::Relaxed);
    LogSink(id)
}

pub(crate) fn wanted() -> bool {
    COUNT.load(Ordering::Relaxed) > 0
}

/// All of them, as one writer.
pub(crate) struct Sinks;

impl Write for Sinks {
    fn write(&mut self, line: &[u8]) -> std::io::Result<usize> {
        for (_, sink) in sinks().iter_mut() {
            // One that fails does not keep the line from the others.
            let _ = sink.write_all(line);
        }
        Ok(line.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        for (_, sink) in sinks().iter_mut() {
            let _ = sink.flush();
        }
        Ok(())
    }
}
