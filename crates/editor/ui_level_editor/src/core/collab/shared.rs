//! What the UI side and the net thread share: small, bounded, never held
//! across work.
//!
//! * UI to net: commands through a bounded channel ([`Cmd`], at most
//!   [`CMD_BOUND`] queued); the newest local presence in a latest-value cell
//!   ([`LocalPresence`]).
//! * Net to UI: a coalesced set of flags and one-off results ([`OutBox`]), the
//!   people and presence as an immutable [`Snapshot`] replaced when it changes,
//!   and counters ([`Counters`]). A wake callback tells the UI something is
//!   waiting; it is called at most once until the UI drains.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;

use collab::{Presence, Reject};
use parking_lot::Mutex;

use super::Capture;

/// Commands queued for the net thread before the sender is told to wait
/// (the facade keeps the overflow and retries; see `LevelCollab::send`).
pub const CMD_BOUND: usize = 1024;
/// Commands the facade will hold itself when the channel is full, before it
/// gives the session up as stalled.
pub const OVERFLOW_BOUND: usize = 65_536;

pub enum Cmd {
    Record {
        before: Capture,
        after: Capture,
        undoable: bool,
    },
    /// Changes plugins made to what no node says, already in the world.
    Plugin(Vec<engine_collaboration::PluginChange>),
    Undo,
    Redo,
    /// The colour we show ourselves in changed.
    Color(u32),
    /// What the others call us.
    Name(String),
    Close,
}

#[derive(Default, Clone)]
pub struct LocalPresence {
    pub view: Option<([f32; 3], [f32; 2])>,
    pub selection: Vec<String>,
    /// `(object, field, byte offset)`.
    pub caret: Option<(String, String, usize)>,
    /// Bumped on every change, so the net thread notices without comparing.
    pub generation: u64,
}

/// Flags and results the UI takes in one swap.
#[derive(Default, Debug)]
pub struct OutBox {
    /// Something other than a move changed the scene (selection sync, rescan).
    pub structural: bool,
    /// Moves landed in the world (revision bump, no rescan).
    pub moves: bool,
    pub selections: bool,
    pub carets: bool,
    pub views: bool,
    pub rejected: Vec<Reject>,
    pub resynced: bool,
    pub connected: Option<bool>,
    pub error: Option<String>,
}

impl OutBox {
    pub fn is_empty(&self) -> bool {
        !(self.structural
            || self.moves
            || self.selections
            || self.carets
            || self.views
            || self.resynced
            || !self.rejected.is_empty()
            || self.connected.is_some()
            || self.error.is_some())
    }
}

/// The session as the UI reads it, replaced as a whole when it changes.
#[derive(Default, Clone)]
pub struct Snapshot {
    pub host: bool,
    pub live: bool,
    pub connected: bool,
    pub participant: Option<u32>,
    pub people: Vec<(u32, String, bool, u32)>,
    pub presences: Vec<(u32, Presence)>,
    pub can_undo: bool,
    pub can_redo: bool,
    pub error: Option<String>,
    pub debug: String,
}

/// Counters the net thread keeps and the status tool reads.
#[derive(Default)]
pub struct Counters {
    pub steps: AtomicU64,
    pub ops_in: AtomicU64,
    pub ops_out: AtomicU64,
    pub bytes_in: AtomicU64,
    pub bytes_out: AtomicU64,
    pub pose_frames_in: AtomicU64,
    pub pose_frames_out: AtomicU64,
    pub pose_bytes_out: AtomicU64,
    pub pose_entries_out: AtomicU64,
    pub pose_samples_in: AtomicU64,
    pub lossy_dropped: AtomicU64,
    pub interp_writes: AtomicU64,
    pub interp_active: AtomicU64,
    pub queue_depth: AtomicU64,
    pub cmd_overflow: AtomicU64,
    pub rtt_us: AtomicU64,
    pub last_step_us: AtomicU64,
    pub max_step_us: AtomicU64,
    pub lock_skips: AtomicU64,
    pub detected_edits: AtomicU64,
    pub journal_overflows: AtomicU64,
}

/// A plain copy of the counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetStats {
    pub steps: u64,
    pub ops_in: u64,
    pub ops_out: u64,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub pose_frames_in: u64,
    pub pose_frames_out: u64,
    pub pose_bytes_out: u64,
    pub pose_entries_out: u64,
    pub pose_samples_in: u64,
    pub lossy_dropped: u64,
    pub interp_writes: u64,
    pub interp_active: u64,
    pub queue_depth: u64,
    pub cmd_overflow: u64,
    /// Round trip to the host (guests), microseconds; 0 until measured.
    pub rtt_us: u64,
    pub last_step_us: u64,
    pub max_step_us: u64,
    pub lock_skips: u64,
    pub detected_edits: u64,
    pub journal_overflows: u64,
}

impl Counters {
    pub fn read(&self) -> NetStats {
        NetStats {
            steps: self.steps.load(Relaxed),
            ops_in: self.ops_in.load(Relaxed),
            ops_out: self.ops_out.load(Relaxed),
            bytes_in: self.bytes_in.load(Relaxed),
            bytes_out: self.bytes_out.load(Relaxed),
            pose_frames_in: self.pose_frames_in.load(Relaxed),
            pose_frames_out: self.pose_frames_out.load(Relaxed),
            pose_bytes_out: self.pose_bytes_out.load(Relaxed),
            pose_entries_out: self.pose_entries_out.load(Relaxed),
            pose_samples_in: self.pose_samples_in.load(Relaxed),
            lossy_dropped: self.lossy_dropped.load(Relaxed),
            interp_writes: self.interp_writes.load(Relaxed),
            interp_active: self.interp_active.load(Relaxed),
            queue_depth: self.queue_depth.load(Relaxed),
            cmd_overflow: self.cmd_overflow.load(Relaxed),
            rtt_us: self.rtt_us.load(Relaxed),
            last_step_us: self.last_step_us.load(Relaxed),
            max_step_us: self.max_step_us.load(Relaxed),
            lock_skips: self.lock_skips.load(Relaxed),
            detected_edits: self.detected_edits.load(Relaxed),
            journal_overflows: self.journal_overflows.load(Relaxed),
        }
    }
}

pub type Wake = Arc<dyn Fn() + Send + Sync>;

pub struct Shared {
    pub local: Mutex<LocalPresence>,
    pub out: Mutex<OutBox>,
    pub snap: Mutex<Arc<Snapshot>>,
    pub counters: Counters,
    wake: Mutex<Option<Wake>>,
    wake_armed: AtomicBool,
    pub stop: AtomicBool,
    unpark: Mutex<Option<std::thread::Thread>>,
}

impl Shared {
    pub fn new() -> Arc<Self> {
        Arc::new(Shared {
            local: Mutex::new(LocalPresence::default()),
            out: Mutex::new(OutBox::default()),
            snap: Mutex::new(Arc::new(Snapshot::default())),
            counters: Counters::default(),
            wake: Mutex::new(None),
            wake_armed: AtomicBool::new(true),
            stop: AtomicBool::new(false),
            unpark: Mutex::new(None),
        })
    }

    pub fn set_wake(&self, wake: Option<Wake>) {
        *self.wake.lock() = wake;
    }

    pub fn set_thread(&self, t: std::thread::Thread) {
        *self.unpark.lock() = Some(t);
    }

    /// Wake the net thread (a command was queued).
    pub fn poke(&self) {
        if let Some(t) = self.unpark.lock().as_ref() {
            t.unpark();
        }
    }

    /// Tell the UI there is something to drain. At most one wake is
    /// outstanding: the UI re-arms it by draining.
    pub fn wake_ui(&self) {
        if self.wake_armed.swap(false, Relaxed) {
            if let Some(w) = self.wake.lock().as_ref() {
                w();
            }
        }
    }

    pub fn rearm(&self) {
        self.wake_armed.store(true, Relaxed);
    }
}
