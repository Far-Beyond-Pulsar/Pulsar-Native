use super::*;
use parking_lot::Mutex;
use std::future::Future;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use crate::queue::{default_worker_counts, MAX_PENDING_TASKS, MAX_WORKERS_PER_POOL};
use crate::state::MAX_FINISHED_TASKS;

const TIMEOUT: Duration = Duration::from_secs(10);

fn desc(duration: TaskDuration) -> TaskDescription {
    TaskDescription::new("job", "test", duration)
}

fn snapshot(queue: &TaskQueue, id: TaskId) -> TaskSnapshot {
    queue
        .snapshots()
        .into_iter()
        .find(|s| s.id == id)
        .expect("task record exists")
}

fn status(queue: &TaskQueue, id: TaskId) -> TaskStatus {
    snapshot(queue, id).status
}

fn wait_for(queue: &TaskQueue, id: TaskId, expected: TaskStatus) {
    let start = Instant::now();
    while status(queue, id) != expected {
        assert!(
            start.elapsed() < TIMEOUT,
            "timed out waiting for {expected:?}, last status {:?}",
            status(queue, id)
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Queue with one worker per pool, whose short worker is held busy until
/// the returned sender is signalled (or dropped).
fn queue_with_blocked_short_worker() -> (TaskQueue, TaskId, mpsc::Sender<()>) {
    let queue = TaskQueue::new();
    queue.set_worker_counts(1, 1);
    let (release, gate) = mpsc::channel::<()>();
    let blocker = queue.submit(desc(TaskDuration::Short), move |_| {
        let _ = gate.recv();
        Ok(())
    });
    wait_for(&queue, blocker, TaskStatus::Running);
    (queue, blocker, release)
}

#[test]
fn successful_task_reports_succeeded_with_full_progress() {
    let queue = TaskQueue::new();
    let id = queue.submit(desc(TaskDuration::Short), |_| Ok(()));
    wait_for(&queue, id, TaskStatus::Succeeded);
    let snap = snapshot(&queue, id);
    assert_eq!(snap.progress, Some(1.0));
    assert_eq!(snap.error, None);
    assert_eq!(snap.title, "job");
    assert_eq!(snap.category, "test");
}

#[test]
fn task_ids_are_unique_and_increasing() {
    let queue = TaskQueue::new();
    let a = queue.submit(desc(TaskDuration::Short), |_| Ok(()));
    let b = queue.submit(desc(TaskDuration::Short), |_| Ok(()));
    assert!(b.get() > a.get());
}

#[test]
fn failing_task_records_error_message() {
    let queue = TaskQueue::new();
    let id = queue.submit(desc(TaskDuration::Short), |_| Err("boom".to_string()));
    wait_for(&queue, id, TaskStatus::Failed);
    assert_eq!(snapshot(&queue, id).error.as_deref(), Some("boom"));
}

#[test]
fn panicking_task_is_failed_and_worker_survives() {
    let queue = TaskQueue::new();
    queue.set_worker_counts(1, 1);
    let bad = queue.submit(desc(TaskDuration::Short), |_| panic!("expected test panic"));
    wait_for(&queue, bad, TaskStatus::Failed);
    assert_eq!(
        snapshot(&queue, bad).error.as_deref(),
        Some("Task panicked")
    );
    assert!(log_text(&queue, bad).contains("panicked: expected test panic"));

    // The only short worker must still be alive to run the next job.
    let ok = queue.submit(desc(TaskDuration::Short), |_| Ok(()));
    wait_for(&queue, ok, TaskStatus::Succeeded);
}

#[test]
fn cancelling_queued_task_prevents_it_from_running() {
    let (queue, _blocker, release) = queue_with_blocked_short_worker();
    let ran = Arc::new(AtomicBool::new(false));
    let ran_in_task = Arc::clone(&ran);
    let id = queue.submit(desc(TaskDuration::Short), move |_| {
        ran_in_task.store(true, Ordering::SeqCst);
        Ok(())
    });
    assert_eq!(status(&queue, id), TaskStatus::Queued);

    assert!(queue.cancel(id));
    assert_eq!(status(&queue, id), TaskStatus::Cancelled);
    // Already terminal: a second cancel is rejected.
    assert!(!queue.cancel(id));

    // Let the worker drain, then prove the cancelled job never ran.
    release.send(()).unwrap();
    let marker = queue.submit(desc(TaskDuration::Short), |_| Ok(()));
    wait_for(&queue, marker, TaskStatus::Succeeded);
    assert!(!ran.load(Ordering::SeqCst));
    assert_eq!(status(&queue, id), TaskStatus::Cancelled);
}

#[test]
fn a_series_runs_one_task_at_a_time_and_holds_one_worker() {
    let queue = TaskQueue::new();
    queue.set_worker_counts(2, 2);
    let (release, held) = mpsc::channel::<()>();
    let first = queue.submit_in_series("batch", desc(TaskDuration::Long), move |_| {
        let _ = held.recv_timeout(TIMEOUT);
        Ok(())
    });
    wait_for(&queue, first, TaskStatus::Running);
    let second = queue.submit_in_series("batch", desc(TaskDuration::Long), |_| Ok(()));
    let third = queue.submit_in_series("batch", desc(TaskDuration::Long), |_| Ok(()));
    // The other worker is free for work outside the series.
    let other = queue.submit(desc(TaskDuration::Long), |_| Ok(()));
    wait_for(&queue, other, TaskStatus::Succeeded);
    assert_eq!(status(&queue, second), TaskStatus::Queued);
    assert!(queue.cancel(second));
    assert_eq!(status(&queue, second), TaskStatus::Cancelled);
    assert_eq!(status(&queue, third), TaskStatus::Queued);
    release.send(()).unwrap();
    wait_for(&queue, third, TaskStatus::Succeeded);
}

#[test]
fn cancel_of_unknown_or_finished_task_returns_false() {
    let queue = TaskQueue::new();
    assert!(!queue.cancel(TaskId(9_999_999)));
    let id = queue.submit(desc(TaskDuration::Short), |_| Ok(()));
    wait_for(&queue, id, TaskStatus::Succeeded);
    assert!(!queue.cancel(id));
    assert_eq!(status(&queue, id), TaskStatus::Succeeded);
}

#[test]
fn cooperative_cancel_of_running_task_ends_cancelled() {
    let queue = TaskQueue::new();
    let id = queue.submit(desc(TaskDuration::Short), |ctx| {
        let start = Instant::now();
        while !ctx.is_cancelled() {
            if start.elapsed() > TIMEOUT {
                return Err("never cancelled".into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        // Even a successful return must not override cancellation.
        Ok(())
    });
    wait_for(&queue, id, TaskStatus::Running);
    assert!(queue.cancel(id));
    wait_for(&queue, id, TaskStatus::Cancelled);
}

#[test]
fn mark_cancelled_from_inside_work_yields_cancelled() {
    let queue = TaskQueue::new();
    let id = queue.submit(desc(TaskDuration::Short), |ctx| {
        ctx.mark_cancelled();
        assert!(ctx.is_cancelled());
        Ok(())
    });
    wait_for(&queue, id, TaskStatus::Cancelled);
}

#[test]
fn context_exposes_its_task_id() {
    let queue = TaskQueue::new();
    let (tx, rx) = mpsc::channel();
    let id = queue.submit(desc(TaskDuration::Short), move |ctx| {
        tx.send(ctx.id()).unwrap();
        Ok(())
    });
    assert_eq!(rx.recv_timeout(TIMEOUT).unwrap(), id);
}

#[test]
fn report_progress_clamps_and_empty_detail_clears() {
    let queue = TaskQueue::new();
    let (reported, wait_reported) = mpsc::channel::<()>();
    let (release, gate) = mpsc::channel::<()>();
    let id = queue.submit(desc(TaskDuration::Short), move |ctx| {
        ctx.report_progress(2.5, "stage one");
        reported.send(()).unwrap();
        gate.recv().unwrap();
        ctx.report_progress(-1.0, "");
        reported.send(()).unwrap();
        gate.recv().unwrap();
        Ok(())
    });

    wait_reported.recv_timeout(TIMEOUT).unwrap();
    let snap = snapshot(&queue, id);
    assert_eq!(snap.progress, Some(1.0));
    assert_eq!(snap.detail.as_deref(), Some("stage one"));

    release.send(()).unwrap();
    wait_reported.recv_timeout(TIMEOUT).unwrap();
    let snap = snapshot(&queue, id);
    assert_eq!(snap.progress, Some(0.0));
    assert_eq!(snap.detail, None);

    release.send(()).unwrap();
    wait_for(&queue, id, TaskStatus::Succeeded);
}

#[test]
fn revision_increases_on_state_changes() {
    let queue = TaskQueue::new();
    let before = queue.revision();
    let id = queue.submit(desc(TaskDuration::Short), |_| Ok(()));
    wait_for(&queue, id, TaskStatus::Succeeded);
    assert!(queue.revision() > before);

    let before = queue.revision();
    assert!(queue.set_starred(id, true));
    assert!(queue.revision() > before);

    // Setting the same value is not a change.
    let before = queue.revision();
    assert!(queue.set_starred(id, true));
    assert_eq!(queue.revision(), before);
}

#[test]
fn set_starred_unknown_id_returns_false() {
    let queue = TaskQueue::new();
    assert!(!queue.set_starred(TaskId(9_876_543), true));
}

#[test]
fn starred_queued_task_runs_before_older_unstarred_ones() {
    let (queue, _blocker, release) = queue_with_blocked_short_worker();
    let order = Arc::new(Mutex::new(Vec::new()));
    let mut ids = Vec::new();
    for label in ["a", "b", "c"] {
        let order = Arc::clone(&order);
        ids.push(queue.submit(desc(TaskDuration::Short), move |_| {
            order.lock().push(label);
            Ok(())
        }));
        // Keep submission timestamps strictly ordered.
        std::thread::sleep(Duration::from_millis(3));
    }
    assert!(queue.set_starred(ids[2], true));

    release.send(()).unwrap();
    for id in &ids {
        wait_for(&queue, *id, TaskStatus::Succeeded);
    }
    assert_eq!(*order.lock(), vec!["c", "a", "b"]);
}

#[test]
fn long_jobs_do_not_wait_behind_a_blocked_short_pool() {
    let (queue, _blocker, release) = queue_with_blocked_short_worker();
    let long = queue.submit(desc(TaskDuration::Long), |_| Ok(()));
    wait_for(&queue, long, TaskStatus::Succeeded);
    release.send(()).unwrap();
}

#[test]
fn worker_counts_default_and_are_clamped() {
    let queue = TaskQueue::new();
    assert_eq!(queue.worker_counts(), default_worker_counts());
    let defaults = default_worker_counts();
    assert!(defaults.dedicated >= 2 && defaults.on_demand >= 3);
    assert_eq!(
        queue.set_worker_counts(0, 1_000),
        WorkerCounts {
            on_demand: 1,
            dedicated: MAX_WORKERS_PER_POOL
        }
    );
    assert_eq!(queue.worker_counts().dedicated, MAX_WORKERS_PER_POOL);
}

#[test]
fn snapshots_are_newest_first() {
    let (queue, blocker, release) = queue_with_blocked_short_worker();
    std::thread::sleep(Duration::from_millis(3));
    let second = queue.submit(desc(TaskDuration::Short), |_| Ok(()));
    std::thread::sleep(Duration::from_millis(3));
    let third = queue.submit(desc(TaskDuration::Short), |_| Ok(()));
    let ids: Vec<_> = queue.snapshots().iter().map(|s| s.id).collect();
    assert_eq!(ids, vec![third, second, blocker]);
    release.send(()).unwrap();
}

fn quick_thresholds() -> StallThresholds {
    StallThresholds {
        queue_wait: Duration::from_millis(40),
        never_polled: Duration::from_millis(40),
        blocked_poll: Duration::from_millis(40),
        blocked_thread: Duration::from_millis(40),
        pending_idle: Duration::from_millis(40),
        blocking_idle: Duration::from_millis(40),
    }
}

fn log_text(queue: &TaskQueue, id: TaskId) -> String {
    queue
        .log(id)
        .expect("task log")
        .read_from(0)
        .lines
        .join("\n")
}

/// Yields to the executor once, so two futures on one thread interleave.
struct YieldNow(bool);

impl Future for YieldNow {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<()> {
        if self.0 {
            return std::task::Poll::Ready(());
        }
        self.0 = true;
        cx.waker().wake_by_ref();
        std::task::Poll::Pending
    }
}

fn with_task_layer<R>(f: impl FnOnce() -> R) -> R {
    use tracing_subscriber::prelude::*;
    let subscriber = tracing_subscriber::registry().with(TaskLogLayer);
    tracing::subscriber::with_default(subscriber, f)
}

#[test]
fn async_task_runs_and_reports_polls() {
    let queue = TaskQueue::new();
    let id = queue.submit_async(desc(TaskDuration::Short), |ctx| async move {
        ctx.set_phase("waiting");
        YieldNow(false).await;
        YieldNow(false).await;
        Ok(())
    });
    wait_for(&queue, id, TaskStatus::Succeeded);
    let snap = snapshot(&queue, id);
    assert_eq!(snap.model, TaskModel::Async);
    assert!(snap.polls >= 3, "polls: {}", snap.polls);
    assert_eq!(snap.phase.as_deref(), Some("waiting"));
    assert!(snap.origin.contains("tests.rs"), "origin: {}", snap.origin);
    assert!(snap
        .worker
        .as_deref()
        .unwrap_or("")
        .starts_with("editor-task-short"));
    assert!(snap.started_at.is_some() && snap.finished_at.is_some());
}

#[test]
fn lifecycle_lines_are_logged_without_a_subscriber() {
    let queue = TaskQueue::new();
    let id = queue.submit(desc(TaskDuration::Short), |ctx| {
        ctx.info("hello from the task");
        Err("boom".into())
    });
    wait_for(&queue, id, TaskStatus::Failed);
    let text = log_text(&queue, id);
    assert!(text.contains("queued: job"), "{text}");
    assert!(text.contains("started on editor-task-short"), "{text}");
    assert!(text.contains("hello from the task"), "{text}");
    assert!(text.contains("failed: boom"), "{text}");
    assert!(snapshot(&queue, id).log_lines >= 4);
}

#[test]
fn tracing_events_are_attributed_to_the_task_being_polled() {
    with_task_layer(|| {
        let queue = TaskQueue::new();
        let a = queue.track(desc(TaskDuration::Short), async {
            tracing::info!("a-one");
            YieldNow(false).await;
            tracing::warn!("a-two");
        });
        let b = queue.track(desc(TaskDuration::Short), async {
            tracing::info!("b-one");
            YieldNow(false).await;
            tracing::error!(code = 7, "b-two");
        });
        let (ida, idb) = (a.id(), b.id());
        // One thread interleaves the two futures poll by poll.
        futures::executor::block_on(futures::future::join(a, b));

        let a_log = log_text(&queue, ida);
        let b_log = log_text(&queue, idb);
        assert!(
            a_log.contains("a-one") && a_log.contains("a-two"),
            "{a_log}"
        );
        assert!(
            b_log.contains("b-one") && b_log.contains("b-two"),
            "{b_log}"
        );
        assert!(
            !a_log.contains("b-one") && !a_log.contains("b-two"),
            "{a_log}"
        );
        assert!(
            !b_log.contains("a-one") && !b_log.contains("a-two"),
            "{b_log}"
        );
        assert!(b_log.contains("code=7"), "{b_log}");
        assert!(a_log.contains(" WARN "), "{a_log}");
    });
}

#[test]
fn events_outside_any_task_are_not_captured() {
    with_task_layer(|| {
        let queue = TaskQueue::new();
        queue.scope(TaskDescription::foreground("t", "test"), |_| ());
        let id = queue.snapshots()[0].id;
        tracing::info!("stray-marker");
        let text = log_text(&queue, id);
        assert!(!text.contains("stray-marker"), "{text}");
    });
}

#[test]
fn direct_lines_are_not_duplicated_by_the_layer() {
    with_task_layer(|| {
        let queue = TaskQueue::new();
        queue.scope(TaskDescription::foreground("t", "test"), |ctx| {
            ctx.info("once only");
        });
        let id = queue.snapshots()[0].id;
        let text = log_text(&queue, id);
        assert_eq!(text.matches("once only").count(), 1, "{text}");
    });
}

#[test]
fn scope_runs_inline_and_records_the_result() {
    let queue = TaskQueue::new();
    let thread = std::thread::current().id();
    let value = queue.scope(TaskDescription::foreground("inline", "test"), |ctx| {
        assert_eq!(std::thread::current().id(), thread);
        assert_eq!(current().map(|c| c.id()), Some(ctx.id()));
        Ok::<_, String>(7)
    });
    assert_eq!(value, Ok(7));
    assert!(current().is_none());
    let snap = &queue.snapshots()[0];
    assert_eq!(snap.status, TaskStatus::Succeeded);
    assert_eq!(snap.duration, TaskDuration::Foreground);
    assert_eq!(snap.model, TaskModel::Foreground);

    let failed = queue.scope(TaskDescription::foreground("bad", "test"), |_| {
        Err::<(), _>("nope")
    });
    assert!(failed.is_err());
    let snap = &queue.snapshots()[0];
    assert_eq!(snap.status, TaskStatus::Failed);
    assert_eq!(snap.error.as_deref(), Some("nope"));
}

#[test]
fn scope_panic_is_recorded_then_resumed() {
    let queue = TaskQueue::new();
    let result = catch_unwind(AssertUnwindSafe(|| {
        queue.scope(TaskDescription::foreground("panics", "test"), |_| -> () {
            panic!("kaboom")
        })
    }));
    assert!(result.is_err());
    let snap = queue.snapshots()[0].clone();
    assert_eq!(snap.status, TaskStatus::Failed);
    assert!(log_text(&queue, snap.id).contains("panicked: kaboom"));
    assert!(current().is_none(), "the context must be popped on unwind");
}

#[test]
fn dropped_future_is_cancelled_and_says_so() {
    let queue = TaskQueue::new();
    let never_polled = queue.track(desc(TaskDuration::Short), async {});
    let id = never_polled.id();
    drop(never_polled);
    assert_eq!(status(&queue, id), TaskStatus::Cancelled);
    assert!(log_text(&queue, id).contains("without ever being polled"));
}

#[test]
fn a_blocked_poll_is_reported_as_a_stall_and_logged() {
    let queue = TaskQueue::new();
    queue.set_stall_thresholds(quick_thresholds());
    let (release, gate) = mpsc::channel::<()>();
    let id = queue.submit_async(desc(TaskDuration::Short), move |_| async move {
        // Synchronous blocking inside async code.
        let _ = gate.recv();
        Ok(())
    });
    wait_for(&queue, id, TaskStatus::Running);
    let start = Instant::now();
    let stall = loop {
        if let Some(stall) = snapshot(&queue, id).stall {
            break stall;
        }
        assert!(start.elapsed() < TIMEOUT, "no stall reported");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(stall.kind, StallKind::BlockedPoll);
    queue.inner.watchdog_pass();
    assert!(log_text(&queue, id).contains("stalled: Inside one poll"));

    release.send(()).unwrap();
    wait_for(&queue, id, TaskStatus::Succeeded);
    assert!(snapshot(&queue, id).stall.is_none());
}

#[test]
fn queueing_finishing_and_a_stall_are_announced() {
    let queue = TaskQueue::new();
    queue.set_stall_thresholds(quick_thresholds());
    let (told, hears) = mpsc::channel();
    // Every queue announces here, so other tests are heard too.
    let _subscription = crate::subscribe_status_changes(move || {
        let _ = told.send(std::thread::current().id());
    });
    let heard_here = || {
        let here = std::thread::current().id();
        hears.try_iter().filter(|thread| *thread == here).count()
    };
    let (release, gate) = mpsc::channel::<()>();
    let id = queue.submit_async(desc(TaskDuration::Short), move |_| async move {
        let _ = gate.recv();
        Ok(())
    });
    assert!(heard_here() > 0, "queued");
    wait_for(&queue, id, TaskStatus::Running);
    let start = Instant::now();
    while snapshot(&queue, id).stall.is_none() {
        assert!(start.elapsed() < TIMEOUT, "no stall reported");
        std::thread::sleep(Duration::from_millis(5));
    }
    heard_here();
    queue.inner.watchdog_pass();
    assert!(heard_here() > 0, "a stall");
    queue.inner.watchdog_pass();
    assert!(heard_here() > 0, "its idle time moved on");
    release.send(()).unwrap();
    wait_for(&queue, id, TaskStatus::Succeeded);
    queue.clear_history();
    assert!(heard_here() > 0, "forgotten");
}

#[test]
fn a_task_waiting_with_no_activity_is_reported_pending() {
    let queue = TaskQueue::new();
    queue.set_stall_thresholds(quick_thresholds());
    let (tx, rx) = futures::channel::oneshot::channel::<()>();
    let id = queue.submit_async(desc(TaskDuration::Short), move |ctx| async move {
        ctx.set_phase("awaiting the other side");
        let _ = rx.await;
        Ok(())
    });
    let start = Instant::now();
    loop {
        let snap = snapshot(&queue, id);
        if let Some(stall) = snap.stall {
            assert_eq!(stall.kind, StallKind::Pending);
            assert!(stall.message.contains("awaiting the other side"));
            assert_eq!(snap.activity, TaskActivity::Pending);
            break;
        }
        assert!(start.elapsed() < TIMEOUT, "no pending stall");
        std::thread::sleep(Duration::from_millis(5));
    }
    tx.send(()).unwrap();
    wait_for(&queue, id, TaskStatus::Succeeded);
}

#[test]
fn a_future_nobody_polls_is_reported_as_never_polled() {
    let queue = TaskQueue::new();
    queue.set_stall_thresholds(quick_thresholds());
    let future = queue.track(desc(TaskDuration::Short), async {});
    let id = future.id();
    std::thread::sleep(Duration::from_millis(80));
    let stall = snapshot(&queue, id).stall.expect("stall");
    assert_eq!(stall.kind, StallKind::NeverPolled);
    drop(future);
}

#[test]
fn a_queued_task_behind_a_busy_pool_reports_the_queue_wait() {
    let (queue, _blocker, release) = queue_with_blocked_short_worker();
    queue.set_stall_thresholds(quick_thresholds());
    let waiting = queue.submit(desc(TaskDuration::Short), |_| Ok(()));
    std::thread::sleep(Duration::from_millis(80));
    let stall = snapshot(&queue, waiting).stall.expect("stall");
    assert_eq!(stall.kind, StallKind::QueueWait);
    assert!(
        stall.message.contains("1 task(s) are running"),
        "{}",
        stall.message
    );
    release.send(()).unwrap();
    wait_for(&queue, waiting, TaskStatus::Succeeded);
}

#[test]
fn log_cursor_reads_only_new_lines_and_counts_dropped() {
    let log = TaskLog::new();
    for i in 0..3 {
        log.push(format!("line {i}"));
    }
    let first = log.read_from(0);
    assert_eq!(first.lines.len(), 3);
    log.push("line 3".into());
    let next = log.read_from(first.next_cursor);
    assert_eq!(next.lines.len(), 1);
    assert!(next.lines[0].ends_with("line 3"));

    for i in 0..(MAX_LOG_LINES + 10) {
        log.push(format!("bulk {i}"));
    }
    let lagging = log.read_from(first.next_cursor);
    assert_eq!(lagging.lines.len(), MAX_LOG_LINES);
    assert!(lagging.dropped > 0);
}

#[test]
fn finished_history_is_bounded_and_keeps_starred_tasks() {
    let queue = TaskQueue::new();
    queue.scope(TaskDescription::foreground("keep", "test"), |_| ());
    let keep_id = queue.snapshots()[0].id;
    queue.set_starred(keep_id, true);
    for _ in 0..(MAX_FINISHED_TASKS + 20) {
        queue.scope(TaskDescription::foreground("bulk", "test"), |_| ());
    }
    let snapshots = queue.snapshots();
    assert!(snapshots.len() <= MAX_FINISHED_TASKS + 1);
    assert!(snapshots.iter().any(|s| s.id == keep_id));
}

#[test]
fn clearing_the_history_keeps_starred_and_unfinished_tasks() {
    let (queue, running, release) = queue_with_blocked_short_worker();
    queue.scope(TaskDescription::foreground("keep", "test"), |_| ());
    queue.scope(TaskDescription::foreground("forget", "test"), |_| ());
    let id_of = |title: &str| {
        let snapshots = queue.snapshots();
        snapshots.iter().find(|s| s.title == title).map(|s| s.id)
    };
    let (keep_id, forgotten) = (id_of("keep").unwrap(), id_of("forget").unwrap());
    queue.set_starred(keep_id, true);

    queue.clear_history();

    let ids: Vec<TaskId> = queue.snapshots().iter().map(|s| s.id).collect();
    assert!(ids.contains(&keep_id) && ids.contains(&running));
    assert!(!ids.contains(&forgotten));
    assert!(queue.log(forgotten).is_none());
    release.send(()).unwrap();
}

fn service(name: &str, heartbeat: Duration) -> ServiceDescription {
    ServiceDescription::new("Test service", "test", name, ThreadRole::Service)
        .owner("tests")
        .heartbeat(heartbeat)
}

#[test]
fn a_service_has_a_heartbeat_a_thread_and_stops_on_request() {
    let queue = TaskQueue::new();
    let handle = queue
        .spawn_service(
            service("test-service-beats", Duration::from_secs(5)),
            |ctx| {
                while !ctx.is_cancelled() {
                    ctx.tick(Duration::from_micros(300));
                    std::thread::sleep(Duration::from_millis(5));
                }
            },
        )
        .unwrap();
    let id = handle.id();
    let start = Instant::now();
    let snap = loop {
        let snap = snapshot(&queue, id);
        if snap.beats > 5 && snap.beat_rate_hz.is_some() {
            break snap;
        }
        assert!(start.elapsed() < TIMEOUT, "no heartbeat rate: {snap:?}");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(snap.model, TaskModel::Persistent);
    assert_eq!(snap.duration, TaskDuration::Persistent);
    assert_eq!(snap.status, TaskStatus::Running);
    assert_eq!(snap.last_tick, Some(Duration::from_micros(300)));
    assert!(snap.beat_rate_hz.unwrap() > 20.0, "{:?}", snap.beat_rate_hz);
    assert!(snap.stall.is_none());
    let thread = thread_snapshots()
        .into_iter()
        .find(|t| t.name == "test-service-beats")
        .expect("service thread is registered");
    assert_eq!(thread.role, ThreadRole::Service);
    assert_eq!(thread.task, Some(id));

    handle.request_stop();
    handle.join().unwrap();
    assert_eq!(status(&queue, id), TaskStatus::Cancelled);
}

#[test]
fn a_service_whose_heartbeat_stops_is_reported_unless_it_is_idle() {
    let queue = TaskQueue::new();
    let (release, gate) = mpsc::channel::<()>();
    let handle = queue
        .spawn_service(
            service("test-service-silent", Duration::from_millis(40)),
            move |ctx| {
                ctx.set_phase("blocked on a channel");
                let _ = gate.recv();
                ctx.set_idle(true);
                let _ = gate.recv();
            },
        )
        .unwrap();
    let id = handle.id();
    let start = Instant::now();
    let stall = loop {
        if let Some(stall) = snapshot(&queue, id).stall {
            break stall;
        }
        assert!(start.elapsed() < TIMEOUT, "no stall");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(stall.kind, StallKind::NoHeartbeat);
    assert!(stall.message.contains("blocked on a channel"));

    // Declared idle: silence is no longer a stall.
    release.send(()).unwrap();
    std::thread::sleep(Duration::from_millis(120));
    let snap = snapshot(&queue, id);
    assert!(snap.idle);
    assert!(snap.stall.is_none(), "{:?}", snap.stall);
    release.send(()).unwrap();
    handle.join().unwrap();
    assert_eq!(status(&queue, id), TaskStatus::Succeeded);
}

#[test]
fn a_panicking_service_fails_with_its_message_in_the_log() {
    let queue = TaskQueue::new();
    let handle = queue
        .spawn_service(
            service("test-service-panic", Duration::from_secs(5)),
            |_| -> () { panic!("service exploded") },
        )
        .unwrap();
    let id = handle.id();
    assert!(handle.join().is_err());
    assert_eq!(status(&queue, id), TaskStatus::Failed);
    assert!(log_text(&queue, id).contains("panicked: service exploded"));
}

#[test]
fn engine_tokio_runtime_registers_its_workers_and_parks_them() {
    let runtime = pools::build_tokio_runtime(2, None).unwrap();
    runtime.block_on(async {
        tokio::spawn(async { tokio::time::sleep(Duration::from_millis(5)).await })
            .await
            .unwrap();
    });
    let workers: Vec<_> = thread_snapshots()
        .into_iter()
        .filter(|t| t.pool.as_deref() == Some("tokio") && t.state != ThreadState::Exited)
        .collect();
    assert!(!workers.is_empty(), "no tokio workers registered");
    assert!(workers.iter().all(|t| t.role == ThreadRole::Async));
    assert!(pools::tokio_metrics().is_some());
    assert!(pools::tokio_handle().is_some());
    drop(runtime);
}

#[test]
fn global_rayon_pool_workers_are_registered_with_unknown_state() {
    use rayon::prelude::*;
    let _ = pools::install_rayon_global(Some(2));
    let sum: u64 = (0..1_000u64).into_par_iter().sum();
    assert_eq!(sum, 499_500);
    let workers: Vec<_> = thread_snapshots()
        .into_iter()
        .filter(|t| t.pool.as_deref() == Some("rayon"))
        .collect();
    assert!(!workers.is_empty(), "no rayon workers registered");
    assert!(workers.iter().all(|t| t.role == ThreadRole::Compute));
    assert!(workers
        .iter()
        .all(|t| t.state == ThreadState::Unknown || t.state == ThreadState::Exited));
}

#[test]
fn background_work_stays_off_the_pool_frames_wait_for() {
    use rayon::prelude::*;
    let (send, names) = mpsc::channel();
    pools::spawn_background(move || {
        (0..64).into_par_iter().for_each(|_| {
            let name = std::thread::current().name().map(str::to_owned);
            send.send(name).unwrap();
        });
    });
    let names: Vec<_> = names.iter().collect();
    assert_eq!(names.len(), 64);
    assert!(names
        .iter()
        .all(|name| name.as_deref().unwrap().starts_with(pools::BACKGROUND_POOL)));
    assert!(thread_snapshots().iter().any(|t| {
        t.pool.as_deref() == Some(pools::BACKGROUND_POOL) && t.role == ThreadRole::Compute
    }));
}

#[test]
fn editor_task_workers_are_registered_and_show_their_task() {
    let queue = TaskQueue::new();
    let (release, gate) = mpsc::channel::<()>();
    let id = queue.submit(desc(TaskDuration::Long), move |_| {
        let _ = gate.recv();
        Ok(())
    });
    wait_for(&queue, id, TaskStatus::Running);
    let on_worker = thread_snapshots()
        .into_iter()
        .find(|t| t.task == Some(id))
        .expect("a worker names the task it runs");
    assert_eq!(on_worker.role, ThreadRole::EditorWorker);
    assert_eq!(on_worker.pool.as_deref(), Some("editor-long"));
    assert_eq!(on_worker.state, ThreadState::Running);
    release.send(()).unwrap();
    wait_for(&queue, id, TaskStatus::Succeeded);
}

#[test]
fn a_threadless_persistent_task_beats_from_its_owners_loop_and_ends_when_dropped() {
    let queue = TaskQueue::new();
    let task = queue.persistent_task(
        TaskDescription::persistent("Driven", crate::categories::RENDER_RUNTIME),
        Some(Duration::from_millis(40)),
    );
    let id = task.context().id();
    assert_eq!(status(&queue, id), TaskStatus::Running);
    task.context()
        .set_details(vec![("Owner".into(), "test".into())]);
    task.context().tick(Duration::from_millis(1));
    let snap = snapshot(&queue, id);
    assert_eq!(snap.category, crate::categories::RENDER_RUNTIME);
    assert_eq!(
        snap.details,
        vec![("Owner".to_string(), "test".to_string())]
    );
    assert_eq!(snap.beats, 1);

    // Its owner stops beating: a stall, unless it is idle on purpose.
    let start = Instant::now();
    while snapshot(&queue, id).stall.is_none() {
        assert!(start.elapsed() < TIMEOUT, "no stall");
        std::thread::sleep(Duration::from_millis(5));
    }
    task.context().set_idle(true);
    std::thread::sleep(Duration::from_millis(80));
    assert!(snapshot(&queue, id).stall.is_none());

    drop(task);
    assert_eq!(status(&queue, id), TaskStatus::Succeeded);
}

/// A loop names its stage every pass; logging each one once flooded the engine
/// log with hundreds of thousands of identical lines.
#[test]
fn a_repeated_phase_is_logged_only_when_it_changes() {
    let queue = TaskQueue::new();
    queue.scope(TaskDescription::foreground("phases", "test"), |ctx| {
        for _ in 0..100 {
            ctx.set_phase("applying");
        }
        ctx.set_phase("waiting");
        ctx.set_phase("applying");
        let lines = crate::log_of_task(ctx.id().get())
            .expect("the task has a log")
            .read_from(0)
            .lines;
        let phases = lines.iter().filter(|line| line.contains("phase: ")).count();
        assert_eq!(phases, 3, "{lines:#?}");
    });
}

#[test]
fn cancelling_a_task_cancels_its_children_and_theirs() {
    let queue = TaskQueue::new();
    let (grandchild_ready, ready) = mpsc::channel();
    let spawner = queue.clone();
    let root = queue.submit(desc(TaskDuration::Long), move |ctx| {
        let nested = spawner.clone();
        spawner.submit_child(&ctx, desc(TaskDuration::Long), move |ctx| {
            let inner = ready_and_wait(grandchild_ready);
            nested.submit_child(&ctx, desc(TaskDuration::Long), inner);
            Ok(())
        });
        Ok(())
    });
    // The root and the child finish; only the grandchild is left at work.
    let (grandchild, watched) = ready.recv_timeout(Duration::from_secs(10)).unwrap();
    wait_for(&queue, root, TaskStatus::Succeeded);
    assert!(
        queue.cancel(root),
        "a finished parent still cancels its children"
    );
    wait_for(&queue, grandchild, TaskStatus::Cancelled);
    drop(watched);
}

/// Work that says who it is, then runs until it is cancelled.
fn ready_and_wait(
    ready: mpsc::Sender<(TaskId, mpsc::Sender<()>)>,
) -> impl FnOnce(TaskContext) -> Result<(), String> + Send + 'static {
    move |ctx| {
        let (held, released) = mpsc::channel();
        ready.send((ctx.id(), held)).map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ctx.is_cancelled() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        drop(released);
        Ok(())
    }
}

#[test]
fn a_child_of_a_cancelled_task_never_runs() {
    let queue = TaskQueue::new();
    let (made, child) = mpsc::channel();
    let (go, gate) = mpsc::channel::<()>();
    let spawner = queue.clone();
    let parent = queue.submit(desc(TaskDuration::Long), move |ctx| {
        gate.recv_timeout(Duration::from_secs(10))
            .map_err(|e| e.to_string())?;
        let id = spawner.submit_child(&ctx, desc(TaskDuration::Long), |_| {
            panic!("a child of a cancelled task ran")
        });
        made.send(id).map_err(|e| e.to_string())
    });
    wait_for(&queue, parent, TaskStatus::Running);
    assert!(queue.cancel(parent));
    go.send(()).unwrap();
    let child = child.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(status(&queue, child), TaskStatus::Cancelled);
}

#[test]
fn a_runaway_producer_cannot_grow_the_waiting_list_without_bound() {
    let (queue, _blocker, release) = queue_with_blocked_short_worker();
    let waiting: Vec<TaskId> = (0..MAX_PENDING_TASKS)
        .map(|_| queue.submit(desc(TaskDuration::Short), |_| Ok(())))
        .collect();
    let (ran, result) = mpsc::channel::<()>();
    let refused = queue.submit(desc(TaskDuration::Short), move |_| {
        let _ = ran.send(());
        Ok(())
    });
    let snap = snapshot(&queue, refused);
    assert_eq!(snap.status, TaskStatus::Failed);
    assert!(snap.error.unwrap().contains("already waiting"));
    // Whoever waits for its result is told at once.
    assert_eq!(result.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    assert_eq!(status(&queue, waiting[0]), TaskStatus::Queued);

    for id in waiting {
        queue.cancel(id);
    }
    release.send(()).unwrap();
}

#[test]
fn the_timeline_shows_what_a_task_waited_behind_and_who_submitted_it() {
    let (queue, blocker, release) = queue_with_blocked_short_worker();
    let queued = queue.submit(desc(TaskDuration::Short), |_| Ok(()));
    let submitter = queue.clone();
    let child = std::sync::Arc::new(parking_lot::Mutex::new(None));
    let found = std::sync::Arc::clone(&child);
    queue.scope(desc(TaskDuration::Short), |_| {
        *found.lock() = Some(submitter.submit(desc(TaskDuration::Short), |_| Ok(())));
    });
    let child = child.lock().unwrap();
    // How long the queued task is held behind the blocker, at least.
    let held = Duration::from_millis(50);
    std::thread::sleep(held);
    release.send(()).unwrap();
    wait_for(&queue, queued, TaskStatus::Succeeded);
    wait_for(&queue, child, TaskStatus::Succeeded);
    wait_for(&queue, blocker, TaskStatus::Succeeded);

    let rows = crate::timeline(&queue.snapshots(), crate::clock::SystemTime::now());
    let row = |id| rows.iter().find(|row| row.id == id).unwrap();
    assert!(row(queued).ran_meanwhile.contains(&blocker));
    // Not compared with the blocker's own wait: that is how long a worker took
    // to pick it up, which on a loaded machine is any length.
    assert!(row(queued).waited >= held);
    assert!(row(blocker).ran >= held);
    assert_eq!(row(queued).parent, None);
    assert!(row(child).parent.is_some());
    assert!(rows
        .windows(2)
        .all(|pair| pair[0].submitted <= pair[1].submitted));
}

#[test]
fn the_observer_hears_how_long_a_job_waited() {
    static HEARD: std::sync::Mutex<Vec<Duration>> = std::sync::Mutex::new(Vec::new());
    crate::observe_queue_waits(|wait| {
        // Other tests' jobs are taken too.
        if wait.category == "observed" {
            HEARD.lock().unwrap().push(wait.waited);
        }
    });
    let (queue, _blocker, release) = queue_with_blocked_short_worker();
    let description = TaskDescription::new("waits", "observed", TaskDuration::Short);
    let waiting = queue.submit(description, |_| Ok(()));
    std::thread::sleep(Duration::from_millis(50));
    release.send(()).unwrap();
    wait_for(&queue, waiting, TaskStatus::Succeeded);
    let heard = HEARD.lock().unwrap();
    assert_eq!(heard.len(), 1);
    assert!(heard[0] >= Duration::from_millis(50), "{:?}", heard[0]);
}
