//! How long tasks waited for a worker, for whoever wants to show it (the
//! profiler). The queue depends on no profiler: a host says where this goes.

use std::sync::OnceLock;
use std::time::Duration;

/// A task a worker has just taken.
#[derive(Debug)]
pub struct QueueWait<'a> {
    /// The task's category ([`TaskDescription::category`](crate::TaskDescription)).
    pub category: &'a str,
    /// From when it was submitted to now.
    pub waited: Duration,
    /// Tasks still waiting for a worker.
    pub still_waiting: usize,
}

static OBSERVER: OnceLock<fn(&QueueWait<'_>)> = OnceLock::new();

/// Call `observer` as a worker takes each queued task, on that worker. The
/// first one set stays. It must be quick and must not submit tasks.
pub fn observe_queue_waits(observer: fn(&QueueWait<'_>)) {
    let _ = OBSERVER.set(observer);
}

pub(crate) fn observer() -> Option<fn(&QueueWait<'_>)> {
    OBSERVER.get().copied()
}
