//! The preparation threads and their queue.
//!
//! One job runs at a time unless the editor setting allows two, and then the
//! second starts only while the machine has memory to spare. Two jobs of one
//! key, or sharing a group ([`Job::exclusive`]), never run together.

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

/// How often a thread held back by memory looks again.
const MEMORY_POLL: Duration = Duration::from_secs(2);

/// The most jobs that ever run at once.
pub const MAX_JOBS: usize = 2;

/// Physical memory that has to be free for a second job to start. The machine
/// is watched for falling under 5 GiB free, and one large job (a plant of tens
/// of millions of triangles) can take several.
pub const SECOND_JOB_FREE_MEMORY: u64 = 12 << 30;

/// The threads' titles and names, one per job that may run at once.
const WORKERS: [(&str, &str); MAX_JOBS] = [
    ("Asset preparation", "asset-preparation"),
    ("Asset preparation 2", "asset-preparation-2"),
];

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
    queue: &'static Queue,
    answer: Arc<Answer>,
    given_up: Arc<AtomicBool>,
}

impl Ticket {
    fn new(queue: &'static Queue, answer: Arc<Answer>) -> Self {
        answer.wanted.fetch_add(1, Ordering::SeqCst);
        Self {
            queue,
            answer,
            given_up: Arc::default(),
        }
    }

    fn answered(queue: &'static Queue, outcome: Outcome) -> Self {
        let answer = Answer::default();
        answer.give(outcome);
        Self::new(queue, Arc::new(answer))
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
            self.queue.withdraw(&self.answer);
        }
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

/// Where a job asked for by key stands ([`job_state`]).
#[derive(Debug, Clone, PartialEq)]
pub enum JobState {
    /// Waiting for a preparation thread.
    Queued,
    /// Running, with the progress its task last reported (0 to 1).
    Running { progress: Option<f32> },
    /// It failed, and is not run again until [`crate::retry_failed`].
    Failed(String),
}

/// A job a thread is running.
struct Running {
    answer: Arc<Answer>,
    groups: Vec<String>,
    /// Set once its task exists.
    task: Option<TaskId>,
}

#[derive(Default)]
struct State {
    items: VecDeque<Item>,
    /// Queued or running jobs, by key.
    pending: HashMap<String, Arc<Answer>>,
    /// Jobs that failed, by key, with why.
    failed: HashMap<String, String>,
    /// The running jobs, by key.
    running: HashMap<String, Running>,
    /// Threads that hold an item.
    busy: usize,
    /// Threads started.
    workers: usize,
}

impl State {
    /// The pending answer of `key`, unless it was cancelled.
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

    /// Whether a running job forbids one of `key` in `groups` beside it.
    fn conflicts(&self, key: &str, groups: &[String]) -> bool {
        self.running.contains_key(key)
            || self
                .running
                .values()
                .any(|running| running.groups.iter().any(|group| groups.contains(group)))
    }

    fn start(&mut self, key: &str, groups: &[String], answer: Arc<Answer>) {
        self.running.insert(
            key.to_owned(),
            Running {
                answer,
                groups: groups.to_vec(),
                task: None,
            },
        );
    }
}

/// What a check got for a job it declared.
enum Claim {
    /// This thread runs it.
    Run(Job, Arc<Answer>),
    /// Another thread is running it.
    Share(Arc<Answer>),
    /// It already failed, or the check was given up.
    Done(Outcome),
}

/// The queue and what bounds it.
struct Queue {
    state: Mutex<State>,
    /// Signalled when an item is queued or a job or an item ends.
    changed: Condvar,
    /// How many jobs the settings allow at once.
    limit: Box<dyn Fn() -> usize + Send + Sync>,
    /// Physical memory free for use, in bytes, when it can be read.
    free: Box<dyn Fn() -> Option<u64> + Send + Sync>,
}

static QUEUE: LazyLock<Queue> =
    LazyLock::new(|| Queue::new(Box::new(jobs_at_once), Box::new(free_memory)));

/// The number of jobs the editor setting allows at once: one unless raised.
pub fn jobs_at_once() -> usize {
    engine_state::settings::global_config()
        .get(
            engine_state::settings::NS_EDITOR,
            pulsar_settings::editor::advanced::OWNER,
            pulsar_settings::editor::advanced::ASSET_PREPARATION_JOBS,
        )
        .ok()
        .and_then(|value| value.as_int().ok())
        .map_or(1, |jobs| jobs.clamp(1, MAX_JOBS as i64) as usize)
}

fn free_memory() -> Option<u64> {
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    Some(system.available_memory()).filter(|&bytes| bytes > 0)
}

/// Queue `job`. A job whose key is already queued or running is dropped and
/// shares that one's result; one that failed answers with that failure.
pub fn request(job: Job) -> Ticket {
    QUEUE.request(job)
}

/// Where the job of `key` stands: `None` when none is queued or running and none
/// failed (it succeeded, was cancelled or was never asked for). A job a check
/// has declared and not yet started is not seen. Cheap: a view may poll it.
pub fn job_state(key: &str) -> Option<JobState> {
    QUEUE.job_state(key)
}

pub(crate) fn request_check(subject: String, asks: Vec<Ask>) -> Ticket {
    QUEUE.request_check(subject, asks)
}

pub(crate) fn retry_failed() {
    QUEUE.state.lock().failed.clear();
}

impl Queue {
    fn new(
        limit: Box<dyn Fn() -> usize + Send + Sync>,
        free: Box<dyn Fn() -> Option<u64> + Send + Sync>,
    ) -> Self {
        Self {
            state: Mutex::default(),
            changed: Condvar::new(),
            limit,
            free,
        }
    }

    /// Whether a job may start beside another.
    fn room_for_a_second(&self) -> bool {
        (self.limit)() >= 2 && (self.free)().is_some_and(|free| free >= SECOND_JOB_FREE_MEMORY)
    }

    fn job_state(&self, key: &str) -> Option<JobState> {
        let state = self.state.lock();
        if let Some(error) = state.failed.get(key) {
            return Some(JobState::Failed(error.clone()));
        }
        if let Some(running) = state.running.get(key) {
            let task = running.task;
            drop(state);
            return Some(JobState::Running {
                progress: task.and_then(|task| editor_task_queue::global().progress(task)),
            });
        }
        state.pending_answer(key).map(|_| JobState::Queued)
    }

    fn request(&'static self, job: Job) -> Ticket {
        let mut state = self.state.lock();
        if let Some(error) = state.failed.get(&job.key) {
            return Ticket::answered(self, Err(error.clone()));
        }
        if let Some(answer) = state.pending_answer(&job.key) {
            return Ticket::new(self, answer);
        }
        let ticket = Ticket::new(self, state.new_answer(&job.key));
        self.push(state, Item::Job(job));
        ticket
    }

    fn request_check(&'static self, subject: String, asks: Vec<Ask>) -> Ticket {
        if asks.is_empty() {
            return Ticket::answered(self, Ok(()));
        }
        let answer = Arc::new(Answer::default());
        let ticket = Ticket::new(self, answer.clone());
        self.push(
            self.state.lock(),
            Item::Check {
                subject,
                asks,
                answer,
            },
        );
        ticket
    }

    /// Queue `item`, starting the threads the setting asks for.
    fn push(&'static self, mut state: parking_lot::MutexGuard<'_, State>, item: Item) {
        state.items.push_back(item);
        let wanted = (self.limit)().clamp(1, MAX_JOBS);
        while state.workers < wanted {
            let (title, name) = WORKERS[state.workers];
            let service =
                ServiceDescription::new(title, CATEGORY, name, threads::ThreadRole::Service)
                    .owner("asset_preparation")
                    // A job may run for a long time; each one is a task watched by
                    // its own progress.
                    .no_heartbeat();
            if let Err(error) =
                editor_task_queue::spawn_service(service, move |service| self.serve(service))
            {
                tracing::error!("asset preparation could not start a thread: {error}");
                if state.workers == 0 {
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
                break;
            }
            state.workers += 1;
        }
        drop(state);
        self.changed.notify_all();
    }

    /// One request fewer for `answer`; with none left, stop its work.
    fn withdraw(&self, answer: &Arc<Answer>) {
        let mut state = self.state.lock();
        if answer.wanted.fetch_sub(1, Ordering::SeqCst) != 1 || answer.outcome.lock().is_some() {
            return;
        }
        answer.cancelled.store(true, Ordering::SeqCst);
        let still_pending = state
            .pending
            .get(&answer.key)
            .is_some_and(|pending| Arc::ptr_eq(pending, answer));
        let queued = state.items.iter().position(|item| match item {
            Item::Check { answer: other, .. } => Arc::ptr_eq(other, answer),
            Item::Job(job) => still_pending && job.key == answer.key,
        });
        if let Some(index) = queued {
            state.items.remove(index);
            state.forget(answer);
            drop(state);
            answer.give(Err(CANCELLED.into()));
            return;
        }
        let task = state
            .running
            .get(&answer.key)
            .filter(|running| Arc::ptr_eq(&running.answer, answer))
            .and_then(|running| running.task);
        drop(state);
        self.changed.notify_all();
        let job = answer.job.lock().take();
        if let Some(job) = job {
            self.withdraw(&job);
        }
        if let Some(task) = task {
            editor_task_queue::global().cancel(task);
        }
    }

    /// The first queued item a free thread may take now.
    fn next(&self, state: &State) -> Option<usize> {
        if state.busy > 0 && !self.room_for_a_second() {
            return None;
        }
        state.items.iter().position(|item| match item {
            Item::Check { .. } => true,
            Item::Job(job) => !state.conflicts(&job.key, &job.groups),
        })
    }

    fn serve(&'static self, service: &TaskContext) {
        loop {
            let item = {
                let mut state = self.state.lock();
                let mut waiting = false;
                loop {
                    if let Some(item) = self.next(&state).and_then(|at| state.items.remove(at)) {
                        state.busy += 1;
                        if let Item::Job(job) = &item
                            && let Some(answer) = state.pending.get(&job.key).cloned()
                        {
                            state.start(&job.key, &job.groups, answer);
                        }
                        break item;
                    }
                    if !waiting {
                        waiting = true;
                        service.set_phase("Waiting for assets to prepare");
                        service.set_idle(true);
                    }
                    if state.items.is_empty() {
                        self.changed.wait(&mut state);
                    } else {
                        // Held back: memory may free up with nothing to say so.
                        self.changed.wait_for(&mut state, MEMORY_POLL);
                    }
                }
            };
            service.set_idle(false);
            match item {
                Item::Job(job) => {
                    let answer = self
                        .state
                        .lock()
                        .running
                        .get(&job.key)
                        .map(|running| running.answer.clone());
                    if let Some(answer) = answer {
                        let _ = self.run(service, job, answer);
                    }
                }
                Item::Check {
                    subject,
                    asks,
                    answer,
                } => {
                    service.set_phase(format!("Checking {subject}"));
                    let outcome = self.check(service, &subject, asks, &answer);
                    answer.give(outcome);
                }
            }
            self.state.lock().busy -= 1;
            self.changed.notify_all();
        }
    }

    /// Ask each preparer about `subject` and run what it declares, until the
    /// request is given up.
    fn check(
        &self,
        service: &TaskContext,
        subject: &str,
        asks: Vec<Ask>,
        request: &Arc<Answer>,
    ) -> Outcome {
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
                        if let Err(error) = self.take(service, job, request) {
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

    /// Get a declared job done for `request`: run it here, or wait for the
    /// thread already running it.
    fn take(&self, service: &TaskContext, job: Job, request: &Arc<Answer>) -> Outcome {
        let outcome = match self.claim(job, request) {
            Claim::Done(outcome) => outcome,
            Claim::Run(job, answer) => self.run(service, job, answer),
            Claim::Share(answer) => {
                let mut outcome = answer.outcome.lock();
                loop {
                    if let Some(outcome) = outcome.clone() {
                        break outcome;
                    }
                    if request.cancelled.load(Ordering::SeqCst) {
                        break Err(CANCELLED.into());
                    }
                    answer.ready.wait_for(&mut outcome, CANCEL_POLL);
                }
            }
        };
        request.job.lock().take();
        outcome
    }

    /// Wait until `job` may run here or is running elsewhere. A queued job of
    /// the same key is taken over, so its other waiters get this result.
    fn claim(&self, job: Job, request: &Arc<Answer>) -> Claim {
        let mut state = self.state.lock();
        loop {
            if request.cancelled.load(Ordering::SeqCst) {
                return Claim::Done(Err(CANCELLED.into()));
            }
            if let Some(error) = state.failed.get(&job.key) {
                return Claim::Done(Err(error.clone()));
            }
            // The request wants the job for as long as it is itself wanted.
            let wants = |answer: &Arc<Answer>| {
                answer.wanted.fetch_add(1, Ordering::SeqCst);
                *request.job.lock() = Some(answer.clone());
            };
            if let Some(running) = state.running.get(&job.key) {
                // A cancelled one is waited out, and then run again.
                if !running.answer.cancelled.load(Ordering::SeqCst) {
                    let answer = running.answer.clone();
                    wants(&answer);
                    return Claim::Share(answer);
                }
            } else if !state.conflicts(&job.key, &job.groups)
                && (state.running.is_empty() || self.room_for_a_second())
            {
                let queued = state
                    .items
                    .iter()
                    .position(|item| matches!(item, Item::Job(other) if other.key == job.key));
                let job = match queued.and_then(|at| state.items.remove(at)) {
                    Some(Item::Job(queued)) => queued,
                    _ => job,
                };
                let answer = state
                    .pending_answer(&job.key)
                    .unwrap_or_else(|| state.new_answer(&job.key));
                wants(&answer);
                state.start(&job.key, &job.groups, answer.clone());
                return Claim::Run(job, answer);
            }
            self.changed.wait_for(&mut state, CANCEL_POLL);
        }
    }

    /// Run one job as its own task and answer whoever waits for it. A
    /// cancelled job is not a failed one: it runs again when asked.
    fn run(&self, service: &TaskContext, job: Job, answer: Arc<Answer>) -> Outcome {
        let Job {
            key, title, run, ..
        } = job;
        service.set_phase(title.clone());
        let description = TaskDescription::new(title.clone(), CATEGORY, TaskDuration::Long);
        let mut stopped = false;
        // The scope records a panic on the task and lets it unwind; it must
        // not take the preparation thread with it.
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            editor_task_queue::blocking_scope(description, |task| {
                let given_up = {
                    let mut state = self.state.lock();
                    if let Some(running) = state.running.get_mut(&key) {
                        running.task = Some(task.id());
                    }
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
        let mut state = self.state.lock();
        state.running.remove(&key);
        if let (Err(error), false) = (&outcome, stopped) {
            state.failed.insert(key, error.clone());
        }
        state.forget(&answer);
        drop(state);
        answer.give(outcome.clone());
        self.changed.notify_all();
        outcome
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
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
        // Only this test retries, so the failure is still there to read.
        assert_eq!(job_state("fails"), Some(JobState::Failed("no".into())));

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

    const PLENTY: u64 = SECOND_JOB_FREE_MEMORY * 2;

    /// A queue of its own allowing `limit` jobs, reading `free` as the memory.
    fn queue(limit: usize, free: Arc<AtomicU64>) -> &'static Queue {
        Box::leak(Box::new(Queue::new(
            Box::new(move || limit),
            Box::new(move || Some(free.load(Ordering::SeqCst))),
        )))
    }

    /// Jobs that say when they start and end when told.
    struct Held {
        started: mpsc::Receiver<()>,
        go: mpsc::Sender<()>,
    }

    fn held(key: &str) -> (Job, Held) {
        let (go, gate) = mpsc::channel();
        let (start, started) = mpsc::channel();
        (waits(key, start, gate), Held { started, go })
    }

    impl Held {
        fn starts(&self) -> bool {
            self.started.recv_timeout(Duration::from_secs(10)).is_ok()
        }

        fn does_not_start(&self) -> bool {
            self.started
                .recv_timeout(Duration::from_millis(300))
                .is_err()
        }
    }

    #[test]
    fn two_jobs_run_together_with_memory_to_spare() {
        let queue = queue(2, Arc::new(AtomicU64::new(PLENTY)));
        let (first, one) = held("together-1");
        let (second, two) = held("together-2");
        let (first, second) = (queue.request(first), queue.request(second));
        assert!(one.starts() && two.starts());
        // Cancelling one leaves the other running.
        first.cancel();
        assert_eq!(first.wait(), Err(CANCELLED.into()));
        assert_eq!(second.poll(), None);
        two.go.send(()).unwrap();
        assert_eq!(second.wait(), Ok(()));
    }

    #[test]
    fn a_second_job_waits_for_memory() {
        let free = Arc::new(AtomicU64::new(SECOND_JOB_FREE_MEMORY - 1));
        let queue = queue(2, free.clone());
        let (first, one) = held("memory-1");
        let (second, two) = held("memory-2");
        let (first, second) = (queue.request(first), queue.request(second));
        assert!(one.starts() && two.does_not_start());
        free.store(PLENTY, Ordering::SeqCst);
        assert!(two.starts());
        one.go.send(()).unwrap();
        two.go.send(()).unwrap();
        assert_eq!((first.wait(), second.wait()), (Ok(()), Ok(())));
    }

    #[test]
    fn one_job_at_a_time_unless_the_setting_says_two() {
        let queue = queue(1, Arc::new(AtomicU64::new(PLENTY)));
        let (first, one) = held("single-1");
        let (second, two) = held("single-2");
        let (first, second) = (queue.request(first), queue.request(second));
        assert!(one.starts() && two.does_not_start());
        one.go.send(()).unwrap();
        assert!(two.starts());
        two.go.send(()).unwrap();
        assert_eq!((first.wait(), second.wait()), (Ok(()), Ok(())));
    }

    #[test]
    fn jobs_sharing_a_group_take_turns_and_others_pass_them() {
        let queue = queue(2, Arc::new(AtomicU64::new(PLENTY)));
        let (first, one) = held("group-1");
        let (second, two) = held("group-2");
        let (third, three) = held("group-3");
        let first = queue.request(first.exclusive("same"));
        let second = queue.request(second.exclusive("same"));
        let third = queue.request(third);
        assert!(one.starts() && three.starts() && two.does_not_start());
        one.go.send(()).unwrap();
        assert!(two.starts());
        two.go.send(()).unwrap();
        three.go.send(()).unwrap();
        assert_eq!(
            (first.wait(), second.wait(), third.wait()),
            (Ok(()), Ok(()), Ok(()))
        );
    }

    #[test]
    fn a_job_says_where_it_stands() {
        let queue = queue(1, Arc::new(AtomicU64::new(PLENTY)));
        assert_eq!(queue.job_state("state-never"), None);
        let (go, gate) = mpsc::channel::<()>();
        let (started, running) = mpsc::channel::<()>();
        let first = queue.request(Job::new("state-first", "First", move |task| {
            task.report_progress(0.25, "");
            let _ = started.send(());
            let _ = gate.recv();
            Ok(())
        }));
        let second = queue.request(Job::new("state-second", "Second", |_| Ok(())));
        running.recv().unwrap();
        assert_eq!(
            queue.job_state("state-first"),
            Some(JobState::Running {
                progress: Some(0.25)
            })
        );
        assert_eq!(queue.job_state("state-second"), Some(JobState::Queued));
        drop(go);
        assert_eq!((first.wait(), second.wait()), (Ok(()), Ok(())));
        assert_eq!(queue.job_state("state-first"), None);
    }

    #[test]
    fn two_checks_declaring_one_job_run_it_once() {
        let queue = queue(2, Arc::new(AtomicU64::new(PLENTY)));
        let (job, one) = held("declared-twice");
        let (again, two) = held("declared-twice");
        let check = |job: Job| {
            queue.request_check(
                "thing".into(),
                vec![Ask::new("test", move |_| Ok(vec![job]))],
            )
        };
        let first = check(job);
        assert!(one.starts());
        let second = check(again);
        assert!(two.does_not_start());
        one.go.send(()).unwrap();
        assert_eq!((first.wait(), second.wait()), (Ok(()), Ok(())));
        assert!(two.does_not_start());
    }
}
