//! Taking the renderer on the UI thread.
//!
//! The renderer is locked while each frame is drawn and for the whole first build
//! of a viewport. The UI thread waits no longer than a few frames for it, so a
//! long build does not freeze the editor.

use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

/// Longer than a slow frame, short enough not to be felt as a freeze.
const UI_WAIT: Duration = Duration::from_millis(100);

/// `renderer`'s guard, or `None` when it stays busy longer than the UI may wait.
pub(crate) fn lock_for_ui<T>(renderer: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    let deadline = Instant::now() + UI_WAIT;
    loop {
        match renderer.try_lock() {
            Ok(guard) => return Some(guard),
            Err(TryLockError::Poisoned(poison)) => return Some(poison.into_inner()),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(TryLockError::WouldBlock) => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_busy_renderer_is_given_up_on_and_a_free_one_is_taken() {
        let renderer = Mutex::new(1);
        let busy = renderer.lock().unwrap();
        let start = Instant::now();
        assert!(lock_for_ui(&renderer).is_none());
        assert!(start.elapsed() >= UI_WAIT);
        drop(busy);
        assert_eq!(lock_for_ui(&renderer).map(|guard| *guard), Some(1));
    }
}
