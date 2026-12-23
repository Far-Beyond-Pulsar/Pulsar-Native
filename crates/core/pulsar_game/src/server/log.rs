//! A dedicated server's log: standard output, and a file with a limit when
//! one is asked for.

use std::io::{self, Write};
use std::path::Path;

use engine_fs::disk_budget::CappedLog;
use parking_lot::Mutex;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;
use tracing_subscriber::{fmt, EnvFilter};

/// The segments a [`CappedLog`] keeps: the start, the previous and the current.
const SEGMENTS: u64 = 3;

/// The log file, shared by every thread that logs.
struct LogFile(Mutex<CappedLog>);

impl Write for &LogFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.lock().flush()
    }
}

/// Send the process's log to standard output and, when given, to `file`, which
/// never takes more than `limit` bytes of disk. `RUST_LOG` picks what is
/// logged. A log another host already set up stays.
pub(super) fn open(file: Option<&Path>, limit: u64) -> Result<(), String> {
    let file = match file {
        None => None,
        Some(path) => {
            let log = CappedLog::open(path, limit / SEGMENTS)
                .map_err(|e| format!("--log {}: {e}", path.display()))?;
            let log: &'static LogFile = Box::leak(Box::new(LogFile(Mutex::new(log))));
            Some(fmt::layer().with_ansi(false).with_writer(move || log))
        }
    };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer())
        .with(file)
        .try_init();
    Ok(())
}
