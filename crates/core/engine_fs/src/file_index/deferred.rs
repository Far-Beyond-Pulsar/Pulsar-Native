//! Index upkeep after a VFS operation, off the UI thread.
//!
//! A write made on the UI thread must not also wait for the index (SQLite, a
//! directory listing, `canonicalize`) there. Its update is queued and applied
//! on one thread, in order. Whoever reads an index off the UI thread applies
//! what is still queued first ([`catch_up`]), so a task started after a write
//! sees it. Off the UI thread an update is applied where it is made.

use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::mpsc::Sender;
use std::sync::OnceLock;

use parking_lot::Mutex;

type Job = Box<dyn FnOnce() + Send>;

static QUEUE: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());
/// Held while queued jobs run, so they run in order.
static APPLYING: Mutex<()> = Mutex::new(());

thread_local! {
    /// Set while this thread runs queued jobs: a job reading an index does
    /// not start on the jobs queued after it.
    static DRAINING: Cell<bool> = const { Cell::new(false) };
}

/// Run `job` now, or queue it when this is the UI thread.
pub(super) fn apply(job: impl FnOnce() + Send + 'static) {
    if !editor_task_queue::on_ui_thread() {
        catch_up();
        job();
        return;
    }
    QUEUE.lock().push_back(Box::new(job));
    let _ = worker().send(());
}

/// Apply what is queued. Does nothing on the UI thread, which never waits.
pub(super) fn catch_up() {
    if editor_task_queue::on_ui_thread() || DRAINING.with(Cell::get) {
        return;
    }
    // Taken even when the queue looks empty: its last job may still be running.
    let _applying = APPLYING.lock();
    DRAINING.with(|draining| draining.set(true));
    loop {
        let job = QUEUE.lock().pop_front();
        let Some(job) = job else {
            break;
        };
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).is_err() {
            tracing::error!("A queued project file index update panicked");
        }
    }
    DRAINING.with(|draining| draining.set(false));
}

fn worker() -> &'static Sender<()> {
    static WORKER: OnceLock<Sender<()>> = OnceLock::new();
    WORKER.get_or_init(|| {
        let (wake, woken) = std::sync::mpsc::channel::<()>();
        editor_task_queue::spawn_named(
            editor_task_queue::ThreadSpec::new(
                "file-index-updates",
                editor_task_queue::ThreadRole::Io,
            )
            .owner("engine_fs"),
            move || {
                while woken.recv().is_ok() {
                    catch_up();
                }
            },
        );
        wake
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn updates_queued_on_the_ui_thread_are_applied_in_order_before_a_read() {
        let order = Arc::new(Mutex::new(Vec::new()));
        let ui_order = Arc::clone(&order);
        std::thread::spawn(move || {
            let _ui = editor_task_queue::register_current_thread(
                editor_task_queue::ThreadSpec::new("test-ui", editor_task_queue::ThreadRole::Main),
            );
            for n in 0..20 {
                let order = Arc::clone(&ui_order);
                apply(move || order.lock().push(n));
            }
        })
        .join()
        .unwrap();
        catch_up();
        assert_eq!(*order.lock(), (0..20).collect::<Vec<_>>());
    }
}
