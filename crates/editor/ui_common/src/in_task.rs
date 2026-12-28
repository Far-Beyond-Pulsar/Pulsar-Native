//! Off the UI thread, then back: the one way a view does non-UI work.
//!
//! The UI thread builds and updates views. Reading or writing files, querying
//! the file index, walking a folder, parsing, spawning a process: each runs in
//! an editor task on the pool, and its result comes back to the view on the
//! UI thread. [`InTask::in_task`] is that round trip:
//!
//! ```ignore
//! use ui_common::in_task::InTask as _;
//!
//! self.loading = Some(cx.in_task(
//!     TaskDescription::new("Read level list", "levels", TaskDuration::Short),
//!     move |ctx| {
//!         ctx.set_phase("Listing levels");
//!         list_levels(&root)
//!     },
//!     |panel, levels, cx| {
//!         panel.levels = levels;
//!         cx.notify();
//!     },
//! ));
//! ```
//!
//! The work shows in the Tasks window with its log; the view never waits.
//! Dropping the returned [`gpui::Task`] skips `apply` (the work itself still
//! finishes, since it may already be running). A blocking call made on the UI
//! thread instead is reported (`editor_task_queue::blocking_call`).
//!
//! A task can end without a result: its work panics, or it is cancelled while
//! still queued. [`InTask::in_task`] then does not call `apply`. A view that
//! holds state until the result arrives (a "Loading" flag, a task slot that
//! keeps a second read from starting) uses [`InTask::try_in_task`], which
//! calls `apply` either way.

use editor_task_queue::{TaskContext, TaskDescription};
use gpui::{Context, Task};

/// An editor task ended without a result: its work panicked, or it was
/// cancelled while still queued. Its log in the Tasks window says which.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskFailed {
    title: String,
}

impl std::fmt::Display for TaskFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "The task \"{}\" did not finish; its log in the Tasks window says why.",
            self.title
        )
    }
}

/// Run work in an editor task and apply its result to the view.
pub trait InTask<V: 'static> {
    /// Run `work` as a pooled editor task, off the UI thread, then call
    /// `apply` with its result on the UI thread, if the view still exists
    /// and the returned task was not dropped.
    /// The task's origin in the Tasks window is the caller.
    #[track_caller]
    fn in_task<R: Send + 'static>(
        &mut self,
        description: TaskDescription,
        work: impl FnOnce(&TaskContext) -> R + Send + 'static,
        apply: impl FnOnce(&mut V, R, &mut Context<V>) + 'static,
    ) -> Task<()>;

    /// [`InTask::in_task`], for a view that must also hear that there is no
    /// result, so that it does not wait for one.
    #[track_caller]
    fn try_in_task<R: Send + 'static>(
        &mut self,
        description: TaskDescription,
        work: impl FnOnce(&TaskContext) -> R + Send + 'static,
        apply: impl FnOnce(&mut V, Result<R, TaskFailed>, &mut Context<V>) + 'static,
    ) -> Task<()>;
}

impl<V: 'static> InTask<V> for Context<'_, V> {
    #[track_caller]
    fn in_task<R: Send + 'static>(
        &mut self,
        description: TaskDescription,
        work: impl FnOnce(&TaskContext) -> R + Send + 'static,
        apply: impl FnOnce(&mut V, R, &mut Context<V>) + 'static,
    ) -> Task<()> {
        self.try_in_task(description, work, |view, result, cx| {
            if let Ok(result) = result {
                apply(view, result, cx);
            }
        })
    }

    #[track_caller]
    fn try_in_task<R: Send + 'static>(
        &mut self,
        description: TaskDescription,
        work: impl FnOnce(&TaskContext) -> R + Send + 'static,
        apply: impl FnOnce(&mut V, Result<R, TaskFailed>, &mut Context<V>) + 'static,
    ) -> Task<()> {
        let title = description.title.clone();
        let (tx, rx) = smol::channel::bounded(1);
        editor_task_queue::global().submit(description, move |ctx| {
            let _ = tx.send_blocking(work(&ctx));
            Ok::<(), String>(())
        });
        self.spawn(async move |view, cx| {
            // The sender goes with the work, run or not: a closed channel is
            // a task that panicked or never ran.
            let result = rx.recv().await.map_err(|_| TaskFailed { title });
            let _ = view.update(cx, |view, cx| apply(view, result, cx));
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use editor_task_queue::{TaskDuration, TaskStatus};
    use gpui::{AppContext as _, TestAppContext};

    use super::*;

    /// What each task brought the view.
    #[derive(Default)]
    struct View {
        heard: Vec<Result<u32, TaskFailed>>,
        applied: Vec<u32>,
    }

    fn description(title: &str) -> TaskDescription {
        TaskDescription::new(title, "tests", TaskDuration::Short)
    }

    fn until(view: &gpui::Entity<View>, cx: &mut TestAppContext, heard: usize) {
        for _ in 0..1000 {
            cx.run_until_parked();
            if view.read_with(cx, |view, _| view.heard.len() >= heard) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the view was not told how its task ended");
    }

    #[gpui::test]
    fn a_task_that_panics_or_never_runs_is_reported(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let view = cx.update(|cx| cx.new(|_| View::default()));

        view.update(cx, |_, cx| {
            cx.try_in_task(
                description("in_task test: panics"),
                |_| -> u32 { panic!("the work of a test task") },
                |view: &mut View, result, _| view.heard.push(result),
            )
            .detach();
            cx.in_task(
                description("in_task test: panics unheard"),
                |_| -> u32 { panic!("the work of a test task") },
                |view: &mut View, result, _| view.applied.push(result),
            )
            .detach();
        });
        until(&view, cx, 1);

        // Hold every short worker, so the next task stays queued.
        let queue = editor_task_queue::global();
        let (started_tx, started) = mpsc::channel();
        let releases: Vec<mpsc::Sender<()>> = (0..queue.worker_counts().on_demand)
            .map(|_| {
                let (release, held) = mpsc::channel::<()>();
                let started = started_tx.clone();
                queue.submit(description("in_task test: holds a worker"), move |_| {
                    let _ = started.send(());
                    let _ = held.recv();
                    Ok(())
                });
                release
            })
            .collect();
        for _ in &releases {
            started
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("a worker never took its task");
        }
        view.update(cx, |_, cx| {
            cx.try_in_task(
                description("in_task test: cancelled while queued"),
                |_| 7,
                |view: &mut View, result, _| view.heard.push(result),
            )
            .detach();
        });
        let queued = queue
            .snapshots()
            .into_iter()
            .find(|task| task.title == "in_task test: cancelled while queued")
            .expect("the task was not listed");
        assert_eq!(queued.status, TaskStatus::Queued);
        assert!(queue.cancel(queued.id));
        drop(releases);
        until(&view, cx, 2);

        view.update(cx, |_, cx| {
            cx.try_in_task(
                description("in_task test: finishes"),
                |_| 7,
                |view: &mut View, result, _| view.heard.push(result),
            )
            .detach();
        });
        until(&view, cx, 3);

        view.read_with(cx, |view, _| {
            let failed = |title: &str| {
                Err(TaskFailed {
                    title: title.to_owned(),
                })
            };
            assert_eq!(
                view.heard,
                [
                    failed("in_task test: panics"),
                    failed("in_task test: cancelled while queued"),
                    Ok(7),
                ]
            );
            assert!(view.applied.is_empty(), "applied a result there never was");
        });
    }
}
