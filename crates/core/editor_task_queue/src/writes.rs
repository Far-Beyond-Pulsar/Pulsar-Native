//! Writes that must reach the disk: documents, settings.
//!
//! The UI thread does not wait for the disk, so a save is handed over here.
//! One thread does them, one at a time and in the order they were asked for,
//! so an older save never lands on a newer one. Whatever must see the files,
//! or must not end before they are there (quitting, a build), calls [`wait`].
//!
//! A write that fails is the caller's to report: it gets the result, and keeps
//! what was not written marked as unsaved.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{mpsc, OnceLock};

use futures::channel::oneshot;
use parking_lot::{Condvar, Mutex};

use crate::{global, spawn_named, TaskDescription, TaskDuration, ThreadRole, ThreadSpec};

type Job = Box<dyn FnOnce() + Send>;

/// How many writes were handed over and are not done.
static LEFT: Mutex<usize> = Mutex::new(0);
static DONE: Condvar = Condvar::new();

fn writer() -> &'static mpsc::Sender<Job> {
    static WRITER: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    WRITER.get_or_init(|| {
        let (jobs, taken) = mpsc::channel::<Job>();
        spawn_named(
            ThreadSpec::new("Writes", ThreadRole::Io).owner("editor"),
            move || {
                for job in taken {
                    // One that panics must not leave the others waiting.
                    let _ = catch_unwind(AssertUnwindSafe(job));
                    let mut left = LEFT.lock();
                    *left -= 1;
                    DONE.notify_all();
                }
            },
        );
        jobs
    })
}

/// Run `work` after every write asked for before it. The result comes through
/// the returned receiver, which may be dropped: the write happens all the
/// same. It is cancelled only when `work` panicked.
#[track_caller]
pub fn write<R: Send + 'static>(
    title: impl Into<String>,
    work: impl FnOnce() -> R + Send + 'static,
) -> oneshot::Receiver<R> {
    let (sent, result) = oneshot::channel();
    let description = TaskDescription::new(title, "writes", TaskDuration::Short);
    *LEFT.lock() += 1;
    let job: Job = Box::new(move || {
        global().scope(description, |_| {
            let _ = sent.send(work());
        });
    });
    // The writer lives as long as the process.
    writer().send(job).expect("the writer thread runs");
    result
}

/// Block until every write asked for so far is done. It blocks by design: for
/// quitting, and for threads that are about to read what is being written.
/// Never call it from inside a [`write`].
pub fn wait() {
    let mut left = LEFT.lock();
    while *left > 0 {
        DONE.wait(&mut left);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[test]
    fn writes_land_in_order_and_waiting_waits_for_them() {
        let landed = Arc::new(Mutex::new(Vec::new()));
        let (open, gate) = mpsc::channel::<()>();
        let record = |n: u32| {
            let landed = landed.clone();
            move || landed.lock().unwrap().push(n)
        };
        let first = record(1);
        drop(write("first", move || {
            gate.recv().unwrap();
            first();
        }));
        // One that panics is skipped, and the rest are still done.
        let mut broken: oneshot::Receiver<()> =
            write("broken", || panic!("a write that fails badly"));
        drop(write("second", record(2)));
        assert!(
            landed.lock().unwrap().is_empty(),
            "none overtakes the first"
        );
        open.send(()).unwrap();
        wait();
        assert_eq!(*landed.lock().unwrap(), [1, 2]);
        assert!(broken.try_recv().is_err());
    }
}
