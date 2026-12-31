//! Borrowing the process's profiler to see what some frames were doing,
//! without taking a recording's data.
//!
//! The profiler's events go to whoever drains them, once. A recording (the
//! flamegraph's recorder, or a viewer attached from outside) owns them while it
//! runs, so a [`ScopeTap`] opens only while nothing records, and gives way to a
//! recording that starts after it: the recorder says so with
//! [`recording_started`]. A viewer attaching from outside while a tap is open
//! cannot be told apart, and the two then share the events.

use std::sync::atomic::{AtomicU64, Ordering};

static RECORDINGS: AtomicU64 = AtomicU64::new(0);

/// A recording of this process is about to take the profiler's events.
pub fn recording_started() {
    RECORDINGS.fetch_add(1, Ordering::AcqRel);
}

/// The profiler, recording for one caller. Profiling is off again once it is
/// dropped, unless a recording took over.
pub struct ScopeTap {
    recordings: u64,
    records: Vec<profiling::Record>,
}

impl ScopeTap {
    /// `None` while something else records.
    pub fn open() -> Option<Self> {
        let recordings = RECORDINGS.load(Ordering::Acquire);
        if profiling::is_profiling_enabled() {
            return None;
        }
        profiling::enable_profiling();
        let mut tap = Self {
            recordings,
            records: Vec::new(),
        };
        // What an earlier consumer left behind is not this one's.
        tap.drain(&mut Vec::new());
        Some(tap)
    }

    fn is_ours(&self) -> bool {
        RECORDINGS.load(Ordering::Acquire) == self.recordings
    }

    /// Move the scopes finished since the last call into `out`; `false`, and
    /// nothing moved, once a recording has taken over.
    pub fn drain(&mut self, out: &mut Vec<profiling::ProfileEvent>) -> bool {
        if !self.is_ours() {
            return false;
        }
        profiling::init_profiler().drain_pending(out);
        // Frame marks and such, which nothing here reads: left queued they
        // would pile up.
        profiling::drain_records(&mut self.records);
        self.records.clear();
        true
    }
}

impl Drop for ScopeTap {
    fn drop(&mut self) {
        if self.is_ours() {
            profiling::disable_profiling();
            self.drain(&mut Vec::new());
        }
    }
}
