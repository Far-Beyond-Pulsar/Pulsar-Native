//! The preparation thread and its queue.

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use editor_task_queue::{
    ServiceDescription, TaskContext, TaskDescription, TaskDuration, TaskId, threads,
};
use parking_lot::{Condvar, Mutex};

use crate::{CATEGORY, Job};

type Outcome = Result<(), String>;

/// What a request given up before its work ended answers.
const CANCELLED: &str = "cancelled";

/// How often [`Ticket::wait_unless`] looks whether it was cancelled.
const CANCEL_POLL: Duration = Duration::from_millis(100);

/// A job's or a check's answer, and who still wants it.
#[derive(Default)]
struct Answer {
    outcome: Mutex<Option<Outcome>>,
    ready: Condvar,
    /// Requests that have not given this up.
    wanted: AtomicUsize,
    /// Given up by all of them.
    cancelled: AtomicBool,
    /// A job's key; empty for a check.
    key: String,
    /// The job a check is running.
    job: Mutex<Option<Arc<Answer>>>,
}

impl Answer {
    fn give(&self, outcome: Outcome) {
        *self.outcome.lock() = Some(outcome);
        self.ready.notify_all();
    }
}

/// A request's result, when it is ready. Dropping it does not cancel the work;
/// [`Ticket::cancel`] does, unless someone else wants it. Clones are one
/// request.
#[derive(Clone)]
pub struct Ticket {
    answer: Arc<Answer>,
    given_up: Arc<AtomicBool>,
}

impl Ticket {
    fn new(answer: Arc<Answer>) -> Self {
        answer.wanted.fetch_add(1, Ordering::SeqCst);
        Self {
            answer,
            given_up: Arc::default(),
        }
    }

    fn answered(outcome: Outcome) -> Self {
        let answer = Answer::default();
        answer.give(outcome);
        Self::new(Arc::new(answer))
    }

    /// The result, if the work has ended.
    pub fn poll(&self) -> Option<Outcome> {
        self.answer.outcome.lock().clone()
    }

    /// Block until the work has ended. Never from the UI thread or from a job.
    pub fn wait(&self) -> Outcome {
        let mut outcome = self.answer.outcome.lock();
        while outcome.is_none() {
            self.answer.ready.wait(&mut outcome);
        }
        outcome.clone().unwrap_or(Ok(()))
    }

    /// [`Self::wait`], given up when `cancelled` says so: `None` then, and
    /// the request is [cancelled](Self::cancel).
    pub fn wait_unless(&self, cancelled: &dyn Fn() -> bool) -> Option<Outcome> {
        let mut outcome = self.answer.outcome.lock();
        while outcome.is_none() {
            if cancelled() {
                drop(outcome);
                self.cancel();
                return None;
            }
            self.answer.ready.wait_for(&mut outcome, CANCEL_POLL);
        }
        outcome.clone()
    }

    /// Give up this request. Work nobody else waits for is stopped: queued, it
    /// never runs; running, its task is cancelled. A job shared with another
    /// request goes on.
    pub fn cancel(&self) {
        if !self.given_up.swap(true, Ordering::SeqCst) {
            withdraw(&self.answer);
        }
    }
}

/// One request fewer for `answer`; with none left, stop its work.
fn withdraw(answer: &Arc<Answer>) {
    let mut state = QUEUE.state.lock();
    if answer.wanted.fetch_sub(1, Ordering::SeqCst) != 1 || answer.outcome.lock().is_some() {
        return;
    }
    answer.cancelled.store(true, Ordering::SeqCst);
    let queued = state.items.iter().position(|item| match item {
        Item::Check { answer: other, .. } => Arc::ptr_eq(other, answer),
        Item::Job(job) => !answer.key.is_empty() && job.key == answer.key,
    });
    if let Some(index) = queued {
        state.items.remove(index);
        state.forget(answer);
        drop(state);
        answer.give(Err(CANCELLED.into()));
        return;
    }
    let task = state.running.get(&answer.key).copied();
    drop(state);
    let job = answer.job.lock().take();
    if let Some(job) = job {
        withdraw(&job);
    }
    if let Some(task) = task {
        editor_task_queue::global().cancel(task);
    }
}

type Declare = Box<dyn FnOnce(&TaskContext) -> Result<Vec<Job>, String> + Send>;

/// One preparer to ask about one thing.
pub(crate) struct Ask {
    label: &'static str,
    jobs: Declare,
}

impl Ask {
    pub(crate) fn new(
        label: &'static str,
        jobs: impl FnOnce(&TaskContext) -> Result<Vec<Job>, String> + Send + 'static,
    ) -> Self {
        Self {
            label,
            jobs: Box::new(jobs),
        }
    }
}

enum Item {
    /// Ask preparers about an asset or a placed component, then run what they
    /// declare.
    Check {
        subject: String,
        asks: Vec<Ask>,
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
    /// The task of each running job, by key.
    running: HashMap<String, TaskId>,
    started: bool,
}

impl State {
    /// The pending answer of `key`, made if there is none or the one there was
    /// cancelled.
    fn pending_answer(&self, key: &str) -> Option<Arc<Answer>> {
        self.pending
            .get(key)
            .filter(|answer| !answer.cancelled.load(Ordering::SeqCst))
            .cloned()
    }

    fn new_answer(&mut self, key: &str) -> Arc<Answer> {
        let answer = Arc::new(Answer {
            key: key.to_owned(),
            ..Answer::default()
        });
        self.pending.insert(key.to_owned(), answer.clone());
        answer
    }

    /// Drop `answer` from the pending jobs, if it is still the one there.
    fn forget(&mut self, answer: &Arc<Answer>) {
        if self
            .pending
            .get(&answer.key)
            .is_some_and(|pending| Arc::ptr_eq(pending, answer))
        {
            self.pending.remove(&answer.key);
        }
    }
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
    if let Some(answer) = state.pending_answer(&job.key) {
        return Ticket::new(answer);
    }
    let ticket = Ticket::new(state.new_answer(&job.key));
    push(state, Item::Job(job));
    ticket
}

pub(crate) fn request_check(subject: String, asks: Vec<Ask>) -> Ticket {
    if asks.is_empty() {
        return Ticket::answered(Ok(()));
    }
    let answer = Arc::new(Answer::default());
    let ticket = Ticket::new(answer.clone());
    push(
        QUEUE.state.lock(),
        Item::Check {
            subject,
            asks,
            answer,
        },
    );
    ticket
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
                    Item::Check { answer, .. } => Some(answer),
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
                let answer = QUEUE.state.lock().pending.get(&job.key).cloned();
                if let Some(answer) = answer {
                    let _ = run(service, job, answer);
                }
            }
            Item::Check {
                subject,
                asks,
                answer,
            } => {
                service.set_phase(format!("Checking {subject}"));
                let outcome = check(service, &subject, asks, &answer);
                answer.give(outcome);
            }
        }
    }
}

/// Ask each preparer about `subject` and run what it declares, until the
/// request is given up.
fn check(service: &TaskContext, subject: &str, asks: Vec<Ask>, request: &Arc<Answer>) -> Outcome {
    let given_up = || request.cancelled.load(Ordering::SeqCst);
    let mut errors = Vec::new();
    for Ask { label, jobs } in asks {
        if given_up() {
            return Err(CANCELLED.into());
        }
        let declared = catch_unwind(AssertUnwindSafe(|| jobs(service)))
            .unwrap_or_else(|_| Err("panicked".into()));
        match declared {
            Ok(jobs) => {
                for job in jobs {
                    if given_up() {
                        return Err(CANCELLED.into());
                    }
                    if let Err(error) = take(service, job, request) {
                        errors.push(error);
                    }
                }
            }
            Err(error) => {
                let error = format!("{label}: {error}");
                tracing::error!("cannot tell what {subject} needs: {error}");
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

/// Run a declared job now for `request`, unless it already failed or is queued
/// behind this check (then run that one, so its other waiters get this
/// result).
fn take(service: &TaskContext, job: Job, request: &Arc<Answer>) -> Outcome {
    let (queued, answer) = {
        let mut state = QUEUE.state.lock();
        if let Some(error) = state.failed.get(&job.key) {
            return Err(error.clone());
        }
        let queued = state
            .items
            .iter()
            .position(|item| matches!(item, Item::Job(other) if other.key == job.key));
        let queued = queued.and_then(|index| state.items.remove(index));
        let answer = state
            .pending_answer(&job.key)
            .unwrap_or_else(|| state.new_answer(&job.key));
        // The request wants this job for as long as it is itself wanted.
        answer.wanted.fetch_add(1, Ordering::SeqCst);
        *request.job.lock() = Some(answer.clone());
        (queued, answer)
    };
    // Given up in the meantime, before the job was there to hear of it.
    if request.cancelled.load(Ordering::SeqCst) {
        let held = request.job.lock().take();
        if let Some(held) = held {
            withdraw(&held);
        }
    }
    let job = match queued {
        Some(Item::Job(queued)) => queued,
        _ => job,
    };
    let outcome = if answer.cancelled.load(Ordering::SeqCst) {
        QUEUE.state.lock().forget(&answer);
        answer.give(Err(CANCELLED.into()));
        Err(CANCELLED.into())
    } else {
        run(service, job, answer)
    };
    request.job.lock().take();
    outcome
}

/// Run one job as its own task and answer whoever waits for it. A cancelled
/// job is not a failed one: it runs again when asked.
fn run(service: &TaskContext, job: Job, answer: Arc<Answer>) -> Outcome {
    let Job { key, title, run } = job;
    service.set_phase(title.clone());
    let description = TaskDescription::new(title.clone(), CATEGORY, TaskDuration::Long);
    let mut stopped = false;
    // The scope records a panic on the task and lets it unwind; it must not
    // take the preparation thread with it.
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        editor_task_queue::blocking_scope(description, |task| {
            let given_up = {
                let mut state = QUEUE.state.lock();
                state.running.insert(key.clone(), task.id());
                answer.cancelled.load(Ordering::SeqCst)
            };
            if given_up {
                editor_task_queue::global().cancel(task.id());
            }
            let started = std::time::Instant::now();
            task.info(format!("preparing: {title} ({key})"));
            let outcome: Outcome = if task.is_cancelled() {
                Err(CANCELLED.into())
            } else {
                run(task)
            };
            stopped = task.is_cancelled() && outcome.is_err();
            let seconds = started.elapsed().as_secs_f32();
            match &outcome {
                Ok(()) => task.info(format!("prepared in {seconds:.1} s")),
                Err(_) if stopped => task.info(format!("cancelled after {seconds:.1} s")),
                Err(error) => task.error(format!("failed after {seconds:.1} s: {error}")),
            }
            outcome
        })
    }))
    .unwrap_or_else(|_| Err(format!("{title}: panicked")));
    let outcome = if stopped {
        Err(CANCELLED.into())
    } else {
        outcome
    };
    let mut state = QUEUE.state.lock();
    state.running.remove(&key);
    if let (Err(error), false) = (&outcome, stopped) {
        state.failed.insert(key, error.clone());
    }
    state.forget(&answer);
    drop(state);
    answer.give(outcome.clone());
    outcome
}

#[cfg(test)]
mod tests {
    use std::path::Path;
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

    fn ask(asset: &'static str) -> Ticket {
        request_check(
            asset.into(),
            vec![Ask::new("test", move |task| {
                declares_until_made(task, Path::new(""), Path::new(asset))
            })],
        )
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

    /// A job that runs until its task is cancelled or `gate` closes, and says
    /// when it started.
    fn waits(key: &str, started: mpsc::Sender<()>, gate: mpsc::Receiver<()>) -> Job {
        Job::new(key, "Wait", move |task| {
            let _ = started.send(());
            // A closed gate ends it too, so a failing assertion never holds
            // up the other tests' thread.
            loop {
                if task.is_cancelled() {
                    return Err("stopped".into());
                }
                match gate.recv_timeout(Duration::from_millis(10)) {
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    _ => return Ok(()),
                }
            }
        })
    }

    #[test]
    fn a_job_every_request_gave_up_is_stopped_and_not_kept_as_failed() {
        let (go, gate) = mpsc::channel::<()>();
        let (started, starts) = mpsc::channel::<()>();
        let ticket = request(waits("given-up", started, gate));
        starts.recv().unwrap();
        assert_eq!(ticket.wait_unless(&|| true), None);
        assert_eq!(ticket.wait(), Err(CANCELLED.into()));
        // Asked for again, it runs again.
        assert_eq!(
            request(Job::new("given-up", "Again", |_| Ok(()))).wait(),
            Ok(())
        );
        drop(go);
    }

    #[test]
    fn a_job_another_request_waits_for_goes_on() {
        let (go, gate) = mpsc::channel::<()>();
        let (started, starts) = mpsc::channel::<()>();
        let first = request(waits("shared", started.clone(), gate));
        let second = request(waits("shared", started, mpsc::channel().1));
        starts.recv().unwrap();
        first.cancel();
        first.cancel();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(second.poll(), None);
        go.send(()).unwrap();
        assert_eq!(second.wait(), Ok(()));
        // An answer that is there counts, cancelled or not.
        assert_eq!(second.wait_unless(&|| true), Some(Ok(())));
    }

    #[test]
    fn a_queued_job_that_was_given_up_never_runs() {
        let (go, gate) = mpsc::channel::<()>();
        let (started, starts) = mpsc::channel::<()>();
        let (ran, runs) = mpsc::channel::<()>();
        let first = request(waits("ahead", started, gate));
        starts.recv().unwrap();
        let behind = request(Job::new("behind", "Behind", move |_| {
            let _ = ran.send(());
            Ok(())
        }));
        behind.cancel();
        assert_eq!(behind.poll(), Some(Err(CANCELLED.into())));
        go.send(()).unwrap();
        assert_eq!(first.wait(), Ok(()));
        assert_eq!(
            request(Job::new("after-behind", "After", |_| Ok(()))).wait(),
            Ok(())
        );
        assert!(runs.try_recv().is_err());
    }

    #[test]
    fn giving_up_a_check_stops_the_job_it_runs() {
        let (_go, gate) = mpsc::channel::<()>();
        let (started, starts) = mpsc::channel::<()>();
        let job = waits("of-a-check", started, gate);
        let ticket = request_check(
            "component".into(),
            vec![Ask::new("test", move |_| Ok(vec![job]))],
        );
        starts.recv().unwrap();
        ticket.cancel();
        assert_eq!(ticket.wait(), Err(CANCELLED.into()));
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
