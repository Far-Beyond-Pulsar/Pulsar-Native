//! The running program: what it is made of, and changing it while it stands
//! still.

#[cfg(target_os = "linux")]
#[path = "process/linux.rs"]
mod system;

#[cfg(windows)]
#[path = "process/windows.rs"]
mod system;

pub use system::Process;

use std::time::Duration;

/// What bringing a patch in took of the program.
#[derive(Clone, Copy, Debug)]
pub struct Pause {
    /// How long it stood still.
    pub took: Duration,
    pub threads: usize,
}

/// How often a patch is tried again when a thread is at a place that is about to
/// change.
const TRIES: u32 = 40;
const BETWEEN_TRIES: Duration = Duration::from_millis(5);
