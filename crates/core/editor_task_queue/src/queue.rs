//! `TaskQueue`: submitting tasks, listing them and tuning the worker pools.

use crate::clock::SystemTime;
use crate::shared::TaskShared;
use parking_lot::{Condvar, Mutex};
use std::future::Future;
use std::panic::Location;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use tracing::Level;

use crate::context::TaskContext;
use crate::log::TaskLog;
use crate::shared::{now_ms, Outcome};
use crate::state::{QueueInner, QueueState, QueuedWork, Work};
use crate::track::{self, TaskOutcome, Tracked};
use crate::types::{
    StallThresholds, TaskActivity, TaskDescription, TaskDuration, TaskId, TaskModel, TaskSnapshot,
    TaskStatus,
};
use crate::workers::{ensure_worker_threads, spawn_watchdog};

/// The smallest pools: what a machine of four cores or fewer gets.
pub(crate) const MIN_ON_DEMAND_WORKERS: usize = 3;
pub(crate) const MIN_DEDICATED_WORKERS: usize = 2;
/// Submitted tasks that may wait for a worker at once. Far past what editor
/// work reaches, so only a runaway producer meets it. Saving files does not go
/// through this list ([`crate::writes`]), so no save is ever refused.
pub(crate) const MAX_PENDING_TASKS: usize = 4096;
pub(crate) const MAX_WORKERS_PER_POOL: usize = 16;

/// The pools' sizes at start, from the machine's parallelism: a long task
/// (a render pipeline build of 12 s, a voxel bundle, a build) holds its worker
/// for its whole run, and two dedicated workers made everything queued behind
/// one pipeline build wait for it. A quarter of the cores for the long pool and an
/// eighth for the short one (never fewer than the minimum, never more than
/// eight and six), so a big machine does not queue long work it could run.
pub(crate) fn default_worker_counts() -> WorkerCounts {
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    WorkerCounts {
        on_demand: (cores / 8).clamp(MIN_ON_DEMAND_WORKERS, 6),
        dedicated: (cores / 4).clamp(MIN_DEDICATED_WORKERS, 8),
    }
}
static GLOBAL: OnceLock<TaskQueue> = OnceLock::new();

/// Process-wide queue used only by the editor.
pub fn global() -> &'static TaskQueue {
    GLOBAL.get_or_init(TaskQueue::new)
}

/// Current configured concurrency for the two editor-only worker pools.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkerCounts {
    pub on_demand: usize,
    pub dedicated: usize,
}

/// Cloneable task submitter and task-list reader.
#[derive(Clone)]
pub struct TaskQueue {
    pub(crate) inner: Arc<QueueInner>,
}

impl TaskQueue {
    pub fn new() -> Self {
        let _ = now_ms();
        let counts = default_worker_counts();
        let inner = Arc::new(QueueInner {
            state: Mutex::new(QueueState {
                on_demand_workers: counts.on_demand,
                dedicated_workers: counts.dedicated,
                ..QueueState::default()
            }),
            ready: Condvar::new(),
            revision: AtomicU64::new(0),
            spawned_workers: Mutex::new((0, 0)),
            thresholds: Mutex::new(StallThresholds::default()),
        });
        ensure_worker_threads(&inner, TaskDuration::Short, counts.on_demand);
        ensure_worker_threads(&inner, TaskDuration::Long, counts.dedicated);
        spawn_watchdog(Arc::downgrade(&inner));
        Self { inner }
    }

    pub fn worker_counts(&self) -> WorkerCounts {
        let state = self.inner.state.lock();
        WorkerCounts {
            on_demand: state.on_demand_workers,
            dedicated: state.dedicated_workers,
        }
    }

    /// Change pool concurrency. Reducing a pool lets its already-running work
    /// finish, then the excess workers become idle until the count grows again.
    pub fn set_worker_counts(&self, on_demand: usize, dedicated: usize) -> WorkerCounts {
        let counts = WorkerCounts {
            on_demand: on_demand.clamp(1, MAX_WORKERS_PER_POOL),
            dedicated: dedicated.clamp(1, MAX_WORKERS_PER_POOL),
        };
        {
            let mut state = self.inner.state.lock();
            state.on_demand_workers = counts.on_demand;
            state.dedicated_workers = counts.dedicated;
        }
        ensure_worker_threads(&self.inner, TaskDuration::Short, counts.on_demand);
        ensure_worker_threads(&self.inner, TaskDuration::Long, counts.dedicated);
        self.inner.changed();
        self.inner.ready.notify_all();
        counts
    }

    /// Change how long a task may go quiet before it is reported as stalled.
    pub fn set_stall_thresholds(&self, thresholds: StallThresholds) {
        *self.inner.thresholds.lock() = thresholds;
    }

    pub fn stall_thresholds(&self) -> StallThresholds {
        *self.inner.thresholds.lock()
    }

    /// Submit editor work that blocks its worker by design (a build, an
    /// import). Prefer [`Self::submit_async`] for anything that waits.
    ///
    /// The returned task remains in the list after it completes so users can
    /// inspect its outcome and its log.
    #[track_caller]
    pub fn submit(
        &self,
        description: TaskDescription,
        work: impl FnOnce(TaskContext) -> Result<(), String> + Send + 'static,
    ) -> TaskId {
        let origin = Location::caller();
        self.enqueue(
            description,
            TaskModel::Blocking,
            origin,
            None,
            Box::new(move |ctx| Box::pin(async move { work(ctx) })),
        )
    }

    /// [`Self::submit`] for one of a batch whose tasks must not run together:
    /// at most one task of `series` runs at a time, in the order submitted.
    /// The others stay queued, so they hold no worker and cancel at once.
    #[track_caller]
    pub fn submit_in_series(
        &self,
        series: &'static str,
        description: TaskDescription,
        work: impl FnOnce(TaskContext) -> Result<(), String> + Send + 'static,
    ) -> TaskId {
        let origin = Location::caller();
        self.enqueue(
            description,
            TaskModel::Blocking,
            origin,
            Some(series),
            Box::new(move |ctx| Box::pin(async move { work(ctx) })),
        )
    }

    /// [`Self::submit`] as a child of the task `parent`: cancelling the parent,
    /// or any task above it, cancels this one too, also when the parent has
    /// already finished. A child of a cancelled task never runs.
    #[track_caller]
    pub fn submit_child(
        &self,
        parent: &TaskContext,
        description: TaskDescription,
        work: impl FnOnce(TaskContext) -> Result<(), String> + Send + 'static,
    ) -> TaskId {
        let origin = Location::caller();
        self.enqueue_under(
            Some(&parent.shared),
            description,
            TaskModel::Blocking,
            origin,
            None,
            Box::new(move |ctx| Box::pin(async move { work(ctx) })),
        )
    }

    /// Submit an async editor task. The future runs on a pool worker, inside
    /// the task's span; it must `.await` to wait and never block in a poll.
    /// It need not be `Send`: it is created and polled on one worker thread.
    #[track_caller]
    pub fn submit_async<F, Fut>(&self, description: TaskDescription, work: F) -> TaskId
    where
        F: FnOnce(TaskContext) -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), String>> + 'static,
    {
        let origin = Location::caller();
        self.enqueue(
            description,
            TaskModel::Async,
            origin,
            None,
            Box::new(move |ctx| Box::pin(work(ctx))),
        )
    }

    fn enqueue(
        &self,
        description: TaskDescription,
        model: TaskModel,
        origin: &Location<'_>,
        series: Option<&'static str>,
        work: Work,
    ) -> TaskId {
        self.enqueue_under(None, description, model, origin, series, work)
    }

    fn enqueue_under(
        &self,
        parent: Option<&Arc<TaskShared>>,
        description: TaskDescription,
        model: TaskModel,
        origin: &Location<'_>,
        series: Option<&'static str>,
        work: Work,
    ) -> TaskId {
        let duration = match description.duration {
            TaskDuration::Foreground | TaskDuration::Persistent => TaskDuration::Short,
            other => other,
        };
        let shared = self.inner.create(&description, model, true, origin);
        let id = shared.id;
        let born_cancelled = {
            // Under the lock [`Self::cancel`] holds, so a child submitted while
            // its parent is being cancelled is not missed.
            let mut state = self.inner.state.lock();
            let born_cancelled = parent.is_some_and(|parent| {
                parent.children.lock().push(Arc::clone(&shared));
                parent.cancelled.load(Ordering::Acquire)
            });
            if born_cancelled {
                shared.cancelled.store(true, Ordering::Release);
                if let Some(record) = state.records.get_mut(&id) {
                    record.snapshot.status = TaskStatus::Cancelled;
                    record.snapshot.finished_at = Some(SystemTime::now());
                }
            } else if state.pending.len() >= MAX_PENDING_TASKS {
                drop(state);
                // Recorded as failed instead of waiting: the submitter may be the
                // UI thread, and dropping `work` tells whoever awaits its result.
                self.inner.finish(
                    &shared,
                    Outcome::Failed(format!(
                        "not run: {MAX_PENDING_TASKS} tasks are already waiting"
                    )),
                );
                return id;
            } else {
                if let Some(record) = state.records.get_mut(&id) {
                    record.series = series;
                }
                state.pending.push(QueuedWork {
                    id,
                    duration,
                    series,
                    shared: Arc::clone(&shared),
                    work,
                });
            }
            born_cancelled
        };
        if born_cancelled {
            shared.set_state(TaskActivity::Finished);
            shared.emit(Level::WARN, "its parent was cancelled; it never ran");
            self.inner.status_changed();
        }
        self.inner.ready.notify_all();
        id
    }

    /// Track a future that an executor owns (see [`tracked`](crate::tracked)).
    #[track_caller]
    pub fn track<'a, T: TaskOutcome>(
        &self,
        description: TaskDescription,
        future: impl Future<Output = T> + 'a,
    ) -> Tracked<'a, T> {
        let origin = Location::caller();
        let shared = self
            .inner
            .create(&description, TaskModel::Async, false, origin);
        Tracked::new(
            TaskContext {
                inner: Arc::clone(&self.inner),
                shared,
            },
            Box::pin(future),
        )
    }

    /// Run `work` inline on the calling thread as a task (see [`scope`](crate::scope)).
    #[track_caller]
    pub fn scope<R: TaskOutcome>(
        &self,
        description: TaskDescription,
        work: impl FnOnce(&TaskContext) -> R,
    ) -> R {
        let origin = Location::caller();
        let description = TaskDescription {
            duration: TaskDuration::Foreground,
            ..description
        };
        let shared = self
            .inner
            .create(&description, TaskModel::Foreground, false, origin);
        let ctx = TaskContext {
            inner: Arc::clone(&self.inner),
            shared,
        };
        track::run_scope(&ctx, work)
    }

    /// Run `work` inline as a task on a thread that exists to do such work
    /// (see [`blocking_scope`](crate::blocking_scope)).
    #[track_caller]
    pub fn blocking_scope<R: TaskOutcome>(
        &self,
        description: TaskDescription,
        work: impl FnOnce(&TaskContext) -> R,
    ) -> R {
        let origin = Location::caller();
        let description = TaskDescription {
            duration: TaskDuration::Long,
            ..description
        };
        let shared = self
            .inner
            .create(&description, TaskModel::Blocking, false, origin);
        let ctx = TaskContext {
            inner: Arc::clone(&self.inner),
            shared,
        };
        track::run_scope(&ctx, work)
    }

    pub fn snapshots(&self) -> Vec<TaskSnapshot> {
        let thresholds = *self.inner.thresholds.lock();
        let state = self.inner.state.lock();
        let now = now_ms();
        let running = state.running_per_pool();
        let mut snapshots = state
            .records
            .values()
            .map(|record| record.view(now, &thresholds, running))
            .collect::<Vec<_>>();
        snapshots.sort_by_key(|a| std::cmp::Reverse(a.submitted_at));
        snapshots
    }

    /// The task's log buffer. Read it with [`TaskLog::read_from`]; it stays
    /// readable while the task is listed.
    pub fn log(&self, id: TaskId) -> Option<Arc<TaskLog>> {
        let state = self.inner.state.lock();
        state
            .records
            .get(&id)
            .map(|record| Arc::clone(&record.shared.log))
    }

    /// The progress (0 to 1) the task last reported.
    pub fn progress(&self, id: TaskId) -> Option<f32> {
        let state = self.inner.state.lock();
        state
            .records
            .get(&id)
            .and_then(|record| record.snapshot.progress)
    }

    pub fn revision(&self) -> u64 {
        self.inner.revision.load(Ordering::Acquire)
    }

    /// Forget the history: every finished, unstarred task and its log. Queued
    /// and running tasks stay, as do starred ones.
    pub fn clear_history(&self) {
        self.inner.clear_history();
    }

    pub fn set_starred(&self, id: TaskId, starred: bool) -> bool {
        let changed = {
            let mut state = self.inner.state.lock();
            let Some(record) = state.records.get_mut(&id) else {
                return false;
            };
            if record.snapshot.starred == starred {
                false
            } else {
                record.snapshot.starred = starred;
                true
            }
        };
        if changed {
            self.inner.changed();
            self.inner.ready.notify_all();
        }
        true
    }

    /// Cancel a queued job immediately or request cooperative cancellation
    /// from a running job. Work can check this through `TaskContext`. Tasks
    /// submitted as its children ([`Self::submit_child`]) are cancelled with
    /// it, and theirs with them. Returns whether anything was left to cancel.
    pub fn cancel(&self, id: TaskId) -> bool {
        let mut queued = Vec::new();
        let mut running = Vec::new();
        let mut dropped = Vec::new();
        {
            let mut state = self.inner.state.lock();
            let Some(record) = state.records.get(&id) else {
                return false;
            };
            let mut tree = vec![Arc::clone(&record.shared)];
            while let Some(shared) = tree.pop() {
                tree.extend(shared.children.lock().iter().cloned());
                // A finished task may still have children at work, and must
                // hand the cancellation on to children it submits later.
                let status = state
                    .records
                    .get(&shared.id)
                    .map(|record| record.snapshot.status);
                match status {
                    Some(TaskStatus::Queued) => {
                        shared.cancelled.store(true, Ordering::Release);
                        if let Some(record) = state.records.get_mut(&shared.id) {
                            record.snapshot.status = TaskStatus::Cancelled;
                            record.snapshot.finished_at = Some(SystemTime::now());
                        }
                        if let Some(ix) = state.pending.iter().position(|work| work.id == shared.id)
                        {
                            dropped.push(state.pending.swap_remove(ix));
                        }
                        queued.push(shared);
                    }
                    Some(TaskStatus::Running) => {
                        shared.cancelled.store(true, Ordering::Release);
                        running.push(shared);
                    }
                    _ => {
                        if !shared.children.lock().is_empty() {
                            shared.cancelled.store(true, Ordering::Release);
                        }
                    }
                }
            }
        }
        // Outside the lock: dropping the work may report to whoever asked for it.
        drop(dropped);
        if queued.is_empty() && running.is_empty() {
            return false;
        }
        for shared in queued {
            shared.set_state(TaskActivity::Finished);
            shared.emit(Level::WARN, "cancelled while still queued; it never ran");
        }
        for shared in running {
            shared.emit(
                Level::WARN,
                "cancellation requested; the task must observe it to stop",
            );
        }
        self.inner.status_changed();
        true
    }
}

impl Default for TaskQueue {
    fn default() -> Self {
        Self::new()
    }
}
