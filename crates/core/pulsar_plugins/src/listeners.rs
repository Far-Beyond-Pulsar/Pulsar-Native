//! Telling whoever waits that something changed, instead of their asking on a
//! timer.

use std::sync::{Mutex, MutexGuard};

type Listener = Box<dyn Fn() + Send>;

/// Callbacks told of each change of one thing. Made for a `static`.
pub struct Listeners(Mutex<(u64, Vec<(u64, Listener)>)>);

impl Listeners {
    pub const fn new() -> Self {
        Self(Mutex::new((0, Vec::new())))
    }

    fn lock(&self) -> MutexGuard<'_, (u64, Vec<(u64, Listener)>)> {
        self.0.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    /// Call `listener` on every [`announce`](Self::announce) until the returned
    /// [`Subscription`] drops. It runs on the announcing thread with the list
    /// locked: send into a channel and return.
    #[must_use = "the listener is removed when the subscription drops"]
    pub fn subscribe(&'static self, listener: impl Fn() + Send + 'static) -> Subscription {
        let mut inner = self.lock();
        inner.0 += 1;
        let id = inner.0;
        inner.1.push((id, Box::new(listener)));
        Subscription {
            listeners: self,
            id,
        }
    }

    /// Call every listener.
    pub fn announce(&self) {
        for (_, listener) in &self.lock().1 {
            listener();
        }
    }
}

impl Default for Listeners {
    fn default() -> Self {
        Self::new()
    }
}

/// Keeps one listener of a [`Listeners`] subscribed.
pub struct Subscription {
    listeners: &'static Listeners,
    id: u64,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.listeners.lock().1.retain(|(id, _)| *id != self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_listener_is_told_until_its_subscription_drops() {
        static LISTENERS: Listeners = Listeners::new();
        static TOLD: AtomicUsize = AtomicUsize::new(0);
        let subscription = LISTENERS.subscribe(|| {
            TOLD.fetch_add(1, Ordering::Relaxed);
        });
        LISTENERS.announce();
        drop(subscription);
        LISTENERS.announce();
        assert_eq!(TOLD.load(Ordering::Relaxed), 1);
    }
}
