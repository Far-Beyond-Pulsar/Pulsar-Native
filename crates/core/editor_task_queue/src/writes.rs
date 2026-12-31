//! Writes that must reach the disk: documents, settings, copies.
//!
//! The UI thread does not wait for the disk, so a save is handed over here.
//! Two threads do them, each one at a time and in the order asked: one for
//! saves ([`write`], [`write_to`]) and one for work that can take minutes
//! ([`copy`]), so a save never waits behind a large copy. Work on one path
//! still happens in the order it was asked for: a copy starts only after the
//! saves asked for before it, and a [`write_to`] on a path that a waiting copy
//! reads or writes joins the copy's queue behind it. Whatever must see the
//! files, or must not end before they are there (quitting, a build), calls
//! [`wait`].
//!
//! A write that fails is the caller's to report: it gets the result, and keeps
//! what was not written marked as unsaved.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, OnceLock};
use std::time::{Duration, Instant};

use futures::channel::oneshot;
use parking_lot::{Condvar, Mutex};

use crate::{global, spawn_named, TaskDescription, TaskDuration, ThreadRole, ThreadSpec};

type Job = Box<dyn FnOnce() + Send>;

/// What was handed over and is not done.
struct State {
    /// Jobs not done, on both threads.
    left: usize,
    /// Saves handed to the save thread, and how many of them are done.
    saves_asked: u64,
    saves_done: u64,
    /// The paths of each job waiting on, or running on, the copy thread.
    copying: Vec<(u64, Vec<PathBuf>)>,
    next_copy: u64,
}

static STATE: Mutex<State> = Mutex::new(State {
    left: 0,
    saves_asked: 0,
    saves_done: 0,
    copying: Vec::new(),
    next_copy: 0,
});
static DONE: Condvar = Condvar::new();

fn start(name: &'static str) -> mpsc::Sender<Job> {
    let (jobs, taken) = mpsc::channel::<Job>();
    spawn_named(
        ThreadSpec::new(name, ThreadRole::Io).owner("editor"),
        move || {
            for job in taken {
                job();
            }
        },
    );
    jobs
}

fn saver() -> &'static mpsc::Sender<Job> {
    static SAVER: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    SAVER.get_or_init(|| start("Writes"))
}

fn copier() -> &'static mpsc::Sender<Job> {
    static COPIER: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    COPIER.get_or_init(|| start("Copies"))
}

/// Whether one of `a` is one of `b`, or inside it, or holds it.
fn overlap(a: &[PathBuf], b: &[PathBuf]) -> bool {
    a.iter()
        .any(|a| b.iter().any(|b| a.starts_with(b) || b.starts_with(a)))
}

/// The job of one write: `work` in a task of its own, then `done`. One that
/// panics must not leave the others waiting.
fn job<R: Send + 'static>(
    description: TaskDescription,
    work: impl FnOnce() -> R + Send + 'static,
    sent: oneshot::Sender<R>,
    done: impl FnOnce(&mut State) + Send + 'static,
) -> Job {
    Box::new(move || {
        let _ = catch_unwind(AssertUnwindSafe(move || {
            global().scope(description, |_| {
                let _ = sent.send(work());
            });
        }));
        let mut state = STATE.lock();
        done(&mut state);
        state.left -= 1;
        DONE.notify_all();
    })
}

/// Run `work` after every save asked for before it. The result comes through
/// the returned receiver, which may be dropped: the write happens all the
/// same. It is cancelled only when `work` panicked.
///
/// A write that names no path does not wait for copies: use [`write_to`] for
/// files in a project, which can be being copied.
#[track_caller]
pub fn write<R: Send + 'static>(
    title: impl Into<String>,
    work: impl FnOnce() -> R + Send + 'static,
) -> oneshot::Receiver<R> {
    write_to(Vec::new(), title, work)
}

/// [`write`] of the files or folders `paths`: after the copies asked for
/// before that read or write one of them.
#[track_caller]
pub fn write_to<R: Send + 'static>(
    paths: Vec<PathBuf>,
    title: impl Into<String>,
    work: impl FnOnce() -> R + Send + 'static,
) -> oneshot::Receiver<R> {
    let (sent, result) = oneshot::channel();
    let description = TaskDescription::new(title, "writes", TaskDuration::Short);
    // Held while sending, so the counts and the queues agree on the order.
    let mut state = STATE.lock();
    if state.copying.iter().any(|(_, busy)| overlap(busy, &paths)) {
        queue_on_copier(&mut state, paths, description, work, sent);
    } else {
        state.left += 1;
        state.saves_asked += 1;
        let job = job(description, work, sent, |state| state.saves_done += 1);
        // The thread lives as long as the process.
        saver().send(job).expect("the writer thread runs");
    }
    result
}

/// Run `work`, which may take long, on the copy thread: after the copies and
/// saves asked for before it. `paths` are all it reads or writes, so that a
/// later [`write_to`] on one of them waits for it.
#[track_caller]
pub fn copy<R: Send + 'static>(
    paths: Vec<PathBuf>,
    title: impl Into<String>,
    work: impl FnOnce() -> R + Send + 'static,
) -> oneshot::Receiver<R> {
    let (sent, result) = oneshot::channel();
    let description = TaskDescription::new(title, "writes", TaskDuration::Long);
    let mut state = STATE.lock();
    queue_on_copier(&mut state, paths, description, work, sent);
    result
}

fn queue_on_copier<R: Send + 'static>(
    state: &mut State,
    paths: Vec<PathBuf>,
    description: TaskDescription,
    work: impl FnOnce() -> R + Send + 'static,
    sent: oneshot::Sender<R>,
) {
    let id = state.next_copy;
    state.next_copy += 1;
    state.copying.push((id, paths));
    state.left += 1;
    // The save thread never waits for this one, so waiting for it is safe.
    let after = state.saves_asked;
    let run = job(description, work, sent, move |state| {
        state.copying.retain(|(copy, _)| *copy != id);
    });
    let waited: Job = Box::new(move || {
        {
            let mut state = STATE.lock();
            while state.saves_done < after {
                DONE.wait(&mut state);
            }
        }
        run();
    });
    copier().send(waited).expect("the copy thread runs");
}

/// Block until every write and copy asked for so far is done. It blocks by
/// design: for quitting, and for threads that are about to read what is being
/// written. Never call it from inside a [`write`] or a [`copy`].
pub fn wait() {
    let mut state = STATE.lock();
    while state.left > 0 {
        DONE.wait(&mut state);
    }
}

/// [`wait`], giving up after `limit`: false when something was still being
/// written. For quitting, where a write that never ends would keep the program
/// from closing.
pub fn wait_timeout(limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    let mut state = STATE.lock();
    while state.left > 0 {
        if DONE.wait_until(&mut state, deadline).timed_out() {
            return state.left == 0;
        }
    }
    true
}

/// [`wait`] for what a reader of `path` must see: the saves asked for so far,
/// and the copies that read or write it. A copy of something else is not
/// waited for.
pub fn wait_for(path: &Path) {
    wait_for_all_of(&[path.to_path_buf()], None);
}

/// [`wait_for`], giving up after `limit`: false when something that a reader of
/// `path` must see was still being written. For a thread that others wait for,
/// which a disk that does not answer must not hold for good.
pub fn wait_for_timeout(path: &Path, limit: Duration) -> bool {
    wait_for_all_of(&[path.to_path_buf()], Some(Instant::now() + limit))
}

/// Block until the saves asked for so far are done, and no copy: for a thread
/// that reads or writes what no copy touches.
pub fn wait_for_saves() {
    wait_for_all_of(&[], None);
}

/// False when it gave up at `deadline`.
fn wait_for_all_of(paths: &[PathBuf], deadline: Option<Instant>) -> bool {
    let mut state = STATE.lock();
    let saves = state.saves_asked;
    let copies = state.next_copy;
    let is_waiting = |state: &State| {
        state.saves_done < saves
            || state
                .copying
                .iter()
                .any(|(id, busy)| *id < copies && overlap(busy, paths))
    };
    while is_waiting(&state) {
        match deadline {
            None => DONE.wait(&mut state),
            Some(deadline) if DONE.wait_until(&mut state, deadline).timed_out() => {
                return !is_waiting(&state);
            }
            Some(_) => {}
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[test]
    fn a_bounded_wait_gives_up_on_a_write_that_does_not_end() {
        let (open, gate) = mpsc::channel::<()>();
        let _held = write("held", move || {
            let _ = gate.recv_timeout(Duration::from_secs(10));
        });
        assert!(!wait_timeout(Duration::from_millis(50)));
        assert!(!wait_for_timeout(
            Path::new("held/file"),
            Duration::from_millis(50)
        ));
        open.send(()).unwrap();
        assert!(wait_for_timeout(
            Path::new("held/file"),
            Duration::from_secs(10)
        ));
        assert!(wait_timeout(Duration::from_secs(10)));
    }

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

    #[test]
    fn a_save_passes_a_copy_of_something_else_and_follows_one_of_its_path() {
        use std::time::Duration;

        let landed = Arc::new(Mutex::new(Vec::new()));
        let (open, gate) = mpsc::channel::<()>();
        let record = |name: &'static str| {
            let landed = landed.clone();
            move || landed.lock().unwrap().push(name)
        };
        let copied = record("copy");
        drop(copy(
            vec!["p/from".into(), "p/to".into()],
            "copy",
            move || {
                gate.recv().unwrap();
                copied();
            },
        ));
        // Elsewhere: not held up.
        let (saved, seen) = mpsc::channel();
        let other = record("other");
        drop(write_to(vec!["p/other".into()], "other", move || {
            other();
            saved.send(()).unwrap();
        }));
        seen.recv_timeout(Duration::from_secs(20))
            .expect("the save does not wait for the copy");
        wait_for(Path::new("p/other"));
        // Inside what is being copied: after it, and in the order asked.
        drop(write_to(vec!["p/from/a".into()], "first", record("first")));
        drop(write_to(
            vec!["p/from/a".into()],
            "second",
            record("second"),
        ));
        assert_eq!(*landed.lock().unwrap(), ["other"]);
        open.send(()).unwrap();
        wait_for(Path::new("p/from/a"));
        assert_eq!(
            *landed.lock().unwrap(),
            ["other", "copy", "first", "second"]
        );
    }

    #[test]
    fn a_copy_starts_after_the_saves_asked_before_it() {
        let landed = Arc::new(Mutex::new(Vec::new()));
        let record = |name: &'static str| {
            let landed = landed.clone();
            move || {
                std::thread::sleep(std::time::Duration::from_millis(50));
                landed.lock().unwrap().push(name)
            }
        };
        drop(write("save", record("save")));
        let after = landed.clone();
        drop(copy(vec!["q".into()], "copy", move || {
            after.lock().unwrap().push("copy")
        }));
        wait();
        assert_eq!(*landed.lock().unwrap(), ["save", "copy"]);
    }
}
