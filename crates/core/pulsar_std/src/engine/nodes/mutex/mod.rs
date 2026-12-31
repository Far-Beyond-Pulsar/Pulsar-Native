//! Mutex Nodes
//!
//! Nodes for synchronization and safe shared state in Pulsar blueprints.
//!
//! # Node Category: Mutex
//!
//! Provides primitives for mutual exclusion and locking.

use crate::blueprint;
use parking_lot::{ArcMutexGuard, Mutex, RawMutex};
use std::sync::Arc;

/// A lock that keeps its mutex alive and unlocks it when dropped.
pub type OwnedMutexGuard<T> = ArcMutexGuard<RawMutex, T>;

/// Create a new mutex wrapping a value.
///
/// # Inputs
/// - `value`: The value to protect with a mutex
///
/// # Returns
/// An `Arc<Mutex<T>>` for shared ownership and locking.
///
/// # Mutex Create
/// Creates a new mutex-protected value.
#[blueprint(type: crate::NodeTypes::pure, category: "Mutex")]
pub fn create_mutex<T>(value: T) -> Arc<Mutex<T>>
where
    T: Send + 'static,
{
    Arc::new(Mutex::new(value))
}

/// Lock a mutex for exclusive access.
///
/// # Inputs
/// - `mutex`: The mutex to lock
///
/// # Returns
/// A guard that allows access to the value.
///
/// # Mutex Lock
/// Locks the mutex and returns a safe owned guard for access.
#[blueprint(type: crate::NodeTypes::fn_, category: "Mutex")]
pub fn lock_mutex<T>(mutex: Arc<Mutex<T>>) -> OwnedMutexGuard<T>
where
    T: Send + 'static,
{
    Mutex::lock_arc(&mutex)
}

/// Unlock a mutex (drops the guard).
///
/// # Inputs
/// - `guard`: The mutex guard to drop
///
/// # Mutex Unlock
/// Unlocks the mutex by dropping the guard.
#[blueprint(type: crate::NodeTypes::fn_, category: "Mutex")]
pub fn unlock_mutex<T>(_guard: OwnedMutexGuard<T>) {
    // Dropping the guard unlocks the mutex
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_is_held_until_unlocked_and_outlives_a_panic() {
        let mutex = create_mutex(1);
        let mut guard = lock_mutex(mutex.clone());
        *guard = 2;
        assert!(mutex.try_lock().is_none());
        unlock_mutex(guard);
        assert_eq!(*mutex.lock(), 2);

        let held = mutex.clone();
        let panicked = std::thread::spawn(move || {
            let _guard = lock_mutex(held);
            panic!("while locked");
        });
        assert!(panicked.join().is_err());
        assert_eq!(*lock_mutex(mutex), 2);
    }
}
