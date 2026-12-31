//! The clock of the network: that of the system, or one that a test moves by
//! hand, so that a machine with too much to do changes nothing.

use std::sync::{PoisonError, RwLock};
use std::time::Duration;

// `std::time`, except in a browser, where reading it panics.
#[cfg(not(target_arch = "wasm32"))]
pub use std::time::Instant;
#[cfg(target_arch = "wasm32")]
pub use web_time::Instant;

/// What it is on the clock moved by hand, while there is one.
static BY_HAND: RwLock<Option<Instant>> = RwLock::new(None);

/// What time it is.
pub fn now() -> Instant {
    let by_hand = *BY_HAND.read().unwrap_or_else(PoisonError::into_inner);
    by_hand.unwrap_or_else(Instant::now)
}

/// The microseconds since `started`, which [`now`] gave.
pub fn micros_since(started: Instant) -> u64 {
    now().saturating_duration_since(started).as_micros() as u64
}

/// The network's clock stands still until this moves it, for the whole
/// process. Dropped, it goes on by itself. For tests: a game never has one.
/// Do not let it run ahead of the real time, or it goes back in the end.
#[must_use = "the clock goes on by itself once this is dropped"]
pub struct ByHand(());

impl ByHand {
    /// Stop the clock now.
    pub fn stop() -> Self {
        Self::set(Some(Instant::now()));
        Self(())
    }

    /// Let `time` pass.
    pub fn pass(&self, time: Duration) {
        Self::set(Some(now() + time));
    }

    fn set(at: Option<Instant>) {
        *BY_HAND.write().unwrap_or_else(PoisonError::into_inner) = at;
    }
}

impl Drop for ByHand {
    fn drop(&mut self) {
        Self::set(None);
    }
}
