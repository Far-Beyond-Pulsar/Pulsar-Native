//! [`OnDrop`]: release what a job holds however the job ends.

/// Runs its closure when dropped.
///
/// A job that raised a "busy" flag moves one of these into its work: the
/// closure then runs when the work returns, when it panics, and when the task
/// is cancelled while it is still queued, which drops the work unrun.
#[must_use = "the closure runs when this is dropped"]
pub struct OnDrop<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> OnDrop<F> {
    pub fn new(release: F) -> Self {
        Self(Some(release))
    }

    /// Drop without running the closure: the work did the releasing itself.
    pub fn disarm(mut self) {
        self.0 = None;
    }
}

impl<F: FnOnce()> Drop for OnDrop<F> {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            release();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn it_runs_when_the_work_ends_panics_or_is_dropped_unrun() {
        let released = Cell::new(0);
        let guard = || OnDrop::new(|| released.set(released.get() + 1));
        let run = guard();
        (move || drop(run))();
        let unrun = guard();
        drop(move || {
            let _guard = &unrun;
        });
        let panics = guard();
        let work = std::panic::AssertUnwindSafe(move || {
            let _guard = panics;
            panic!("the job");
        });
        assert!(std::panic::catch_unwind(work).is_err());
        assert_eq!(released.get(), 3);
    }
}
