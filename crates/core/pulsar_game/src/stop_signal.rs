//! The signals that tell the process to stop: Ctrl+C and a terminate signal.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// Set when the process is told to stop. Told a second time, it ends at once:
/// a tick, or a write that is waited for, may never end.
pub(crate) fn watch() -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        let again = signal_hook::flag::register_conditional_shutdown(signal, 1, stop.clone());
        let first = signal_hook::flag::register(signal, stop.clone());
        if let Err(error) = again.and(first) {
            tracing::warn!(signal, "This program cannot be stopped cleanly: {error}");
        }
    }
    stop
}
