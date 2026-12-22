//! The preparation thread and its queue.

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use editor_task_queue::{ServiceDescription, TaskContext, TaskDescription, TaskDuration, threads};
use parking_lot::{Condvar, Mutex};

use crate::{CATEGORY, Job, Jobs};

type Outcome = Result<(), String>;

/// How often [`Ticket::wait_unless`] looks whether it was cancelled.
const CANCEL_POLL: Duration = Duration::from_millis(100);

#[derive(Default)]
struct Answer {
    outcome: Mutex<Option<Outcome>>,
    ready: Condvar,
}

impl Answer {
    fn give(&self, outcome: Outcome) {
        *self.outcome.lock() = Some(outcome);
        self.ready.notify_all();
    }
}

/// A request's result, when it is ready. Dropping it does not cancel the work.
#[derive(Clone)]
pub struct Ticket(Arc<Answer>);

impl Ticket {
    fn answered(outcome: Outcome) -> Self {
        let answer = Answer::default();
        answer.give(outcome);
        Self(Arc::new(answer))
    }

    /// The result, if the work has ended.
    pub fn poll(&self) -> Option<Outcome> {
        self.0.outcome.lock().clone()
    }

    /// Block until the work has ended. Never from the UI thread or from a job.
    pub fn wait(&self) -> Outcome {
        let mut outcome = self.0.outcome.lock();
        while outcome.is_none() {
            self.0.ready.wait(&mut outcome);
        }
        outcome.clone().unwrap_or(Ok(()))
    }

    /// [`Self::wait`], given up when `cancelled` says so: `None` then. Only
    /// the wait ends. The work goes on, since others may be waiting for the
    /// same job, and its result is kept for whoever asks next.
    pub fn wait_unless(&self, cancelled: &dyn Fn() -> bool) -> Option<Outcome> {
        let mut outcome = self.0.outcome.lock();
        while outcome.is_none() {
            if cancelled() {
                return None;
            }
            self.0.ready.wait_for(&mut outcome, CANCEL_POLL);
        }
        outcome.clone()
    }
}

enum Item {
    /// Ask the preparers about an asset, then run what they declare.
    Asset {
        project: PathBuf,
        asset: PathBuf,
        preparers: Vec<(&'static str, Jobs)>,
        answer: Arc<Answer>,
    },
    Job(Job),
}

#[derive(Default)]
struct State {
    items: VecDeque<Item>,
    /// Queued or running jobs, by key.
    pending: HashMap<String, Arc<Answer>>,
    /// Jobs that failed, by key, with why.
    failed: HashMap<String, String>,
    started: bool,
}

#[derive(Default)]
struct Queue {
    state: Mutex<State>,
    waiting: Condvar,
}

static QUEUE: LazyLock<Queue> = LazyLock::new(Queue::default);

/// Queue `job`. A job whose key is already queued or running is dropped and
/// shares that one's result; one that failed answers with that failure.
pub fn request(job: Job) -> Ticket {
    let mut state = QUEUE.state.lock();
    if let Some(error) = state.failed.get(&job.key) {
        return Ticket::answered(Err(error.clone()));
    }
    if let Some(answer) = state.pending.get(&job.key) {
        return Ticket(answer.clone());
    }
    let answer = Arc::new(Answer::default());
    state.pending.insert(job.key.clone(), answer.clone());
    push(state, Item::Job(job));
    Ticket(answer)
}

pub(crate) fn request_asset(
    project: PathBuf,
    asset: PathBuf,
    preparers: Vec<(&'static str, Jobs)>,
) -> Ticket {
    let answer = Arc::new(Answer::default());
    push(
        QUEUE.state.lock(),
        Item::Asset {
            project,
            asset,
            preparers,
            answer: answer.clone(),
        },
    );
    Ticket(answer)
}

pub(crate) fn retry_failed() {
    QUEUE.state.lock().failed.clear();
}

fn push(mut state: parking_lot::MutexGuard<'_, State>, item: Item) {
    state.items.push_back(item);
    if !state.started {
        state.started = true;
        let service = ServiceDescription::new(
            "Asset preparation",
            CATEGORY,
            "asset-preparation",
            threads::ThreadRole::Service,
        )
        .owner("asset_preparation")
        // A job may run for a long time; each one is a task watched by its
        // own progress.
        .no_heartbeat();
        if let Err(error) = editor_task_queue::spawn_service(service, serve) {
            tracing::error!("asset preparation could not start its thread: {error}");
            state.started = false;
            let items = std::mem::take(&mut state.items);
            for item in items {
                let answer = match item {
                    Item::Asset { answer, .. } => Some(answer),
                    Item::Job(job) => state.pending.remove(&job.key),
                };
                if let Some(answer) = answer {
                    answer.give(Err(format!("no preparation thread: {error}")));
                }
            }
        }
    }
    drop(state);
    QUEUE.waiting.notify_one();
}

fn serve(service: &TaskContext) {
    loop {
        let item = {
            let mut state = QUEUE.state.lock();
            loop {
                if let Some(item) = state.items.pop_front() {
                    break item;
                }
                service.set_phase("Waiting for assets to prepare");
                service.set_idle(true);
                QUEUE.waiting.wait(&mut state);
            }
        };
        service.set_idle(false);
        match item {
            Item::Job(job) => {
                let _ = run(service, job);
            }
            Item::Asset {
                project,
                asset,
                preparers,
                answer,
            } => {
                service.set_phase(format!("Checking {}", asset.display()));
                answer.give(prepare(service, &project, &asset, &preparers));
            }
        }
    }
}

/// Ask each preparer about `asset` and run what it declares.
fn prepare(
    service: &TaskContext,
    project: &Path,
    asset: &Path,
    preparers: &[(&'static str, Jobs)],
) -> Outcome {
    let mut errors = Vec::new();
    for (label, jobs) in preparers {
        let declared = catch_unwind(AssertUnwindSafe(|| jobs(service, project, asset)))
            .unwrap_or_else(|_| Err("panicked".into()));
        match declared {
            Ok(jobs) => {
                for job in jobs {
                    if let Err(error) = take(service, job) {
                        errors.push(error);
                    }
                }
            }
            Err(error) => {
                let error = format!("{label}: {error}");
                tracing::error!("cannot tell what {} needs: {error}", asset.display());
                errors.push(error);
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Run a declared job now, unless it already failed or is queued behind this
/// check (then run that one, so its other waiters get this result).
fn take(service: &TaskContext, job: Job) -> Outcome {
    let queued = {
        let mut state = QUEUE.state.lock();
        if let Some(error) = state.failed.get(&job.key) {
            return Err(error.clone());
        }
        let queued = state
            .items
            .iter()
            .position(|item| matches!(item, Item::Job(other) if other.key == job.key));
        let queued = queued.and_then(|index| state.items.remove(index));
        state
            .pending
            .entry(job.key.clone())
            .or_insert_with(Default::default);
        queued
    };
    match queued {
        Some(Item::Job(queued)) => run(service, queued),
        _ => run(service, job),
    }
}

/// Run one job as its own task and answer whoever waits for it.
fn run(service: &TaskContext, job: Job) -> Outcome {
    let Job { key, title, run } = job;
    service.set_phase(title.clone());
    let description = TaskDescription::new(title.clone(), CATEGORY, TaskDuration::Long);
    // The scope records a panic on the task and lets it unwind; it must not
    // take the preparation thread with it.
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        editor_task_queue::blocking_scope(description, |task| {
            let started = std::time::Instant::now();
            task.info(format!("preparing: {title} ({key})"));
            let outcome = run(task);
            let seconds = started.elapsed().as_secs_f32();
            match &outcome {
                Ok(()) => task.info(format!("prepared in {seconds:.1} s")),
                Err(error) => task.error(format!("failed after {seconds:.1} s: {error}")),
            }
            outcome
        })
    }))
    .unwrap_or_else(|_| Err(format!("{title}: panicked")));
    let mut state = QUEUE.state.lock();
    if let Err(error) = &outcome {
        state.failed.insert(key.clone(), error.clone());
    }
    let answer = state.pending.remove(&key);
    drop(state);
    if let Some(answer) = answer {
        answer.give(outcome.clone());
    }
    outcome
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    use super::*;

    static MADE: AtomicUsize = AtomicUsize::new(0);

    fn declares_until_made(_: &TaskContext, _: &Path, asset: &Path) -> Result<Vec<Job>, String> {
        if !asset.ends_with("needs.thing") || MADE.load(Ordering::SeqCst) > 0 {
            return Ok(Vec::new());
        }
        Ok(vec![Job::new("thing", "Make a thing", |_| {
            MADE.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })])
    }

    fn ask(asset: &str) -> Ticket {
        let preparers: Vec<(&'static str, Jobs)> = vec![("test", declares_until_made)];
        request_asset(PathBuf::new(), PathBuf::from(asset), preparers)
    }

    #[test]
    fn an_asset_is_prepared_once_and_then_there_is_nothing_to_do() {
        assert_eq!(ask("other.file").wait(), Ok(()));
        assert_eq!(MADE.load(Ordering::SeqCst), 0);
        assert_eq!(ask("needs.thing").wait(), Ok(()));
        assert_eq!(ask("needs.thing").wait(), Ok(()));
        assert_eq!(MADE.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn one_key_runs_once_and_a_failure_is_kept_until_retried() {
        let (go, gate) = mpsc::channel::<()>();
        let (ran, runs) = mpsc::channel::<()>();
        let job = |ran: mpsc::Sender<()>, gate: Option<mpsc::Receiver<()>>| {
            Job::new("fails", "Fail", move |_| {
                if let Some(gate) = gate {
                    let _ = gate.recv();
                }
                let _ = ran.send(());
                Err("no".into())
            })
        };
        let first = request(job(ran.clone(), Some(gate)));
        let second = request(job(ran.clone(), None));
        go.send(()).unwrap();
        assert_eq!(first.wait(), Err("no".into()));
        assert_eq!(second.wait(), Err("no".into()));
        assert_eq!(request(job(ran.clone(), None)).wait(), Err("no".into()));
        assert_eq!(runs.try_iter().count(), 1);

        retry_failed();
        assert_eq!(request(job(ran, None)).wait(), Err("no".into()));
        assert_eq!(runs.try_iter().count(), 1);
    }

    #[test]
    fn a_cancelled_wait_ends_and_the_job_does_not() {
        // Dropped by a failing assertion too, so the job never holds up the
        // other tests' thread.
        let (go, gate) = mpsc::channel::<()>();
        let ticket = request(Job::new("gated", "Wait", move |_| {
            let _ = gate.recv();
            Ok(())
        }));
        assert_eq!(ticket.wait_unless(&|| true), None);
        assert_eq!(ticket.poll(), None);
        drop(go);
        assert_eq!(ticket.wait_unless(&|| false), Some(Ok(())));
        // An answer that is there counts, cancelled or not.
        assert_eq!(ticket.wait_unless(&|| true), Some(Ok(())));
    }

    #[test]
    fn a_panicking_job_leaves_the_thread_working() {
        let ticket = request(Job::new("panics", "Panic", |_| panic!("on purpose")));
        assert!(ticket.wait().is_err());
        assert_eq!(
            request(Job::new("after", "After", |_| Ok(()))).wait(),
            Ok(())
        );
    }
}
