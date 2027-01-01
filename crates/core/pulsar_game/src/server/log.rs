//! A dedicated server's log: standard output, and a file with a limit when
//! one is asked for.

use std::path::Path;

use engine_fs::disk_budget::CappedLog;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;
use tracing_subscriber::{fmt, EnvFilter};

use crate::log::{on_a_thread, LogGuard};

/// The segments a [`CappedLog`] keeps: the start, the previous and the current.
const SEGMENTS: u64 = 3;

/// Send the process's log to standard output and, when given, to `file`, which
/// never takes more than `limit` bytes of disk. `RUST_LOG` picks what is
/// logged. A log another host already set up stays. Both are written by threads
/// of their own, for as long as what this returns is kept.
pub(super) fn open(file: Option<&Path>, limit: u64) -> Result<Vec<LogGuard>, String> {
    let (output, guard) = on_a_thread(std::io::stdout());
    let mut guards = vec![guard];
    let file = match file {
        None => None,
        Some(path) => {
            let log = CappedLog::open(path, limit / SEGMENTS)
                .map_err(|e| format!("--log {}: {e}", path.display()))?;
            let (lines, guard) = on_a_thread(log);
            guards.push(guard);
            Some(fmt::layer().with_ansi(false).with_writer(lines))
        }
    };
    let (sinks, guard) = crate::log::to_sinks();
    guards.push(guard);
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::registry()
        .with(filter)
        // Before standard output's: the others write a span's fields without
        // its colours.
        .with(file)
        .with(sinks)
        .with(fmt::layer().with_writer(output))
        .try_init();
    Ok(guards)
}
