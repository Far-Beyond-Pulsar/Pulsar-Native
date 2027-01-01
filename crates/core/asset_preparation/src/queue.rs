//! The preparation threads and their queue.
//!
//! **Lanes.** Two threads take work. With the editor setting at one job, the
//! first takes anything and the second only small work ([`Job::quick`]), and
//! only while the first is busy with something that is not small and the
//! machine has memory to spare: a small cook does not wait behind a bake. With
//! the setting at two, both take anything, the second job again only with
//! memory to spare. Two jobs of one key, or sharing a group
//! ([`Job::exclusive`]), never run together.
//!
//! **Order.** What a person asked for ([`Ticket::asked`]) first, then what is
//! expected to cost least ([`Job::input_bytes`]; unknown is the most), then
//! first come first served. Anything overtaken [`MAX_PASSES`] times goes next,
//! so nothing waits for ever.
//!
//! **One run per key.** A request for a key that is queued, running or declared
//! by a check shares that answer.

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

/// The most times later work overtakes an item before it goes next.
pub const MAX_PASSES: u32 = 8;

/// The threads' titles and names: the main lane, and the second.
const WORKERS: [(&str, &str); MAX_JOBS] = [
    ("Asset preparation", "asset-preparation"),
    ("Asset preparation 2", "asset-preparation-2"),
];

/// The lane that takes only small work while the setting allows one job.
const SECOND: usize = 1;

/// A job's or a check's answer, and who still wants it.
#[derive(Default)]
struct Answer {
    outcome: Mutex<Option<Outcome>>,
    ready: Condvar,
    /// Requests that have not given this up.
    wanted: AtomicUsize,
    /// Given up by all of them.
    cancelled: AtomicBool,
    /// A person asked for it: it goes before what was not.
    asked: AtomicBool,
    /// A job's key; empty for a check.
    key: String,
    /// The jobs a check has declared and not yet seen end.
    jobs: Mutex<Vec<Arc<Answer>>>,
}

impl Answer {
    fn give(&self, outcome: Outcome) {
        *self.outcome.lock() = Some(outcome);
        self.ready.notify_all();
    }

    /// Drop `job` from the jobs this check holds; whether it was still there.
    fn release(&self, job: &Arc<Answer>) -> bool {
        let mut jobs = self.jobs.lock();
        let at = jobs.iter().position(|held| Arc::ptr_eq(held, job));
        at.map(|at| jobs.swap_remove(at)).is_some()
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

    /// Say that a person asked for this and waits for it: queued work of it
    /// goes before work nobody asked for.
    pub fn asked(self) -> Self {
        self.answer.asked.store(true, Ordering::SeqCst);
        for job in self.answer.jobs.lock().iter() {
            job.asked.store(true, Ordering::SeqCst);
        }
        self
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

    /// Whether a request other than this one still wants the work: after [`Self::cancel`], whether it goes on.
    pub fn still_wanted(&self) -> bool {
        let own = usize::from(!self.given_up.load(Ordering::SeqCst));
        self.answer.wanted.load(Ordering::SeqCst) > own
    }
}

type Declare = Box<dyn FnOnce(&TaskContext) -> Result<Vec<Job>, String> + Send>;

/// One preparer to ask about one thing.
pub(crate) struct Ask {
    label: &'static str,
    jobs: Declare,
    /// Asking loads the asset, so it is not small work.
    loads: bool,
}

impl Ask {
    pub(crate) fn new(
        label: &'static str,
        jobs: impl FnOnce(&TaskContext) -> Result<Vec<Job>, String> + Send + 'static,
    ) -> Self {
        Self {
            label,
            jobs: Box::new(jobs),
            loads: false,
        }
    }

    pub(crate) fn loading(mut self, loads: bool) -> Self {
        self.loads = loads;
        self
    }
}

/// Preparers to ask about an asset or a placed component, then what they
/// declare to run. It can go back into the queue between two steps.
struct Check {
    subject: String,
    asks: VecDeque<Ask>,
    /// Declared and not yet run, each with its shared answer.
    declared: VecDeque<(Job, Arc<Answer>)>,
    errors: Vec<String>,
    answer: Arc<Answer>,
}

impl Check {
    /// Whether the next step is small work; `None` when there is none.
    fn next_is_quick(&self) -> Option<bool> {
        match self.declared.front() {
            Some((job, _)) => Some(job.quick()),
            None => self.asks.front().map(|ask| !ask.loads),
        }
    }
}

enum Item {
    Check(Check),
    Job(Job),
}

impl Item {
    fn quick(&self) -> bool {
        match self {
            Item::Check(check) => check.next_is_quick().unwrap_or(true),
            Item::Job(job) => job.quick(),
        }
    }

    /// What it is expected to cost, by the bytes it reads.
    fn cost(&self) -> u64 {
        let of = |job: &Job| job.input.unwrap_or(u64::MAX);
        match self {
            Item::Check(check) => match check.declared.front() {
                Some((job, _)) => of(job),
                None if check.asks.front().is_some_and(|ask| ask.loads) => u64::MAX,
                // Finding out costs next to nothing.
                None => 0,
            },
            Item::Job(job) => of(job),
        }
    }
}

struct Queued {
    /// Order of arrival, kept when an item goes back.
    seq: u64,
    /// Times later work was taken ahead of this.
    passed: u32,
    item: Item,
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
    items: VecDeque<Queued>,
    /// Queued, declared or running jobs, by key.
    pending: HashMap<String, Arc<Answer>>,
    /// Jobs that failed, by key, with why.
    failed: HashMap<String, String>,
    /// The running jobs, by key.
    running: HashMap<String, Running>,
    /// Which lanes hold an item.
    busy: [bool; MAX_JOBS],
    /// Which lanes are on work that is not small.
    long: [bool; MAX_JOBS],
    /// Threads started.
    workers: usize,
    seq: u64,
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

    fn is_pending(&self, answer: &Arc<Answer>) -> bool {
        self.pending
            .get(&answer.key)
            .is_some_and(|pending| Arc::ptr_eq(pending, answer))
    }

    /// Drop `answer` from the pending jobs, if it is still the one there.
    fn forget(&mut self, answer: &Arc<Answer>) {
        if self.is_pending(answer) {
            self.pending.remove(&answer.key);
        }
    }

    /// Whether a job of `key` waits in the queue as an item of its own.
    fn has_job_item(&self, key: &str) -> bool {
        self.items
            .iter()
            .any(|queued| matches!(&queued.item, Item::Job(job) if job.key == key))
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

    fn push_item(&mut self, item: Item) {
        self.seq += 1;
        let seq = self.seq;
        self.items.push_back(Queued {
            seq,
            passed: 0,
            item,
        });
    }

    /// Where the item `answer` waits for is, if it has one of its own.
    fn item_of(&self, answer: &Arc<Answer>) -> Option<usize> {
        let still_pending = self.is_pending(answer);
        self.items.iter().position(|queued| match &queued.item {
            Item::Check(check) => Arc::ptr_eq(&check.answer, answer),
            Item::Job(job) => still_pending && job.key == answer.key,
        })
    }

    /// Whether the item's request was asked for by a person.
    fn asked(&self, item: &Item) -> bool {
        let asked = |answer: &Arc<Answer>| answer.asked.load(Ordering::SeqCst);
        match item {
            Item::Check(check) => {
                asked(&check.answer) || check.declared.front().is_some_and(|(_, a)| asked(a))
            }
            Item::Job(job) => self.pending.get(&job.key).is_some_and(asked),
        }
    }
}

/// What a check got for a job it declared.
enum Claim {
    /// This thread runs it.
    Run(Job),
    /// Another thread is running it.
    Share,
    /// It already ended.
    Done(Outcome),
    /// The check was given up; the job is handed back.
    GivenUp(Job),
}

/// The queue and what bounds it.
struct Queue {
    state: Mutex<State>,
    /// Signalled when an item is queued or taken, or a job or an item ends.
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
/// failed (it succeeded, was cancelled or was never asked for). Cheap: a view
/// may poll it.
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

    fn memory_to_spare(&self) -> bool {
        (self.free)().is_some_and(|free| free >= SECOND_JOB_FREE_MEMORY)
    }

    /// Whether `lane` may start work (`quick`: small) while the other lane is
    /// or is not `other_busy`.
    fn may_start(&self, state: &State, lane: usize, quick: bool, other_busy: bool) -> bool {
        let two = (self.limit)() >= 2;
        if !other_busy {
            // With one job allowed, the second lane only works beside the first.
            return two || lane != SECOND;
        }
        let beside = two
            || if lane == SECOND {
                quick && state.long[0]
            } else {
                !state.long[SECOND]
            };
        beside && self.memory_to_spare()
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
            let ticket = Ticket::new(self, answer);
            // Only declared by a check so far: queued on its own too, so this
            // request does not wait for that check's turn. One of them runs it.
            if !state.running.contains_key(&job.key) && !state.has_job_item(&job.key) {
                self.push(state, Item::Job(job));
            }
            return ticket;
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
        let check = Check {
            subject,
            asks: asks.into(),
            declared: VecDeque::new(),
            errors: Vec::new(),
            answer,
        };
        self.push(self.state.lock(), Item::Check(check));
        ticket
    }

    /// Queue `item`, starting the threads.
    fn push(&'static self, mut state: parking_lot::MutexGuard<'_, State>, item: Item) {
        state.push_item(item);
        while state.workers < MAX_JOBS {
            let lane = state.workers;
            let (title, name) = WORKERS[lane];
            let service =
                ServiceDescription::new(title, CATEGORY, name, threads::ThreadRole::Service)
                    .owner("asset_preparation")
                    // A job may run for a long time; each one is a task watched by
                    // its own progress.
                    .no_heartbeat();
            if let Err(error) =
                editor_task_queue::spawn_service(service, move |service| self.serve(service, lane))
            {
                tracing::error!("asset preparation could not start a thread: {error}");
                if lane == 0 {
                    let why = format!("no preparation thread: {error}");
                    for queued in std::mem::take(&mut state.items) {
                        let answers: Vec<Arc<Answer>> = match queued.item {
                            Item::Check(check) => std::iter::once(check.answer)
                                .chain(check.declared.into_iter().map(|(_, answer)| answer))
                                .collect(),
                            Item::Job(job) => state.pending.remove(&job.key).into_iter().collect(),
                        };
                        for answer in answers {
                            answer.give(Err(why.clone()));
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
        let mut tasks = Vec::new();
        self.withdraw_locked(&mut self.state.lock(), answer, &mut tasks);
        self.changed.notify_all();
        for task in tasks {
            editor_task_queue::global().cancel(task);
        }
    }

    fn withdraw_locked(&self, state: &mut State, answer: &Arc<Answer>, tasks: &mut Vec<TaskId>) {
        if answer.wanted.fetch_sub(1, Ordering::SeqCst) != 1 || answer.outcome.lock().is_some() {
            return;
        }
        answer.cancelled.store(true, Ordering::SeqCst);
        if let Some(queued) = state.item_of(answer).and_then(|at| state.items.remove(at)) {
            state.forget(answer);
            answer.give(Err(CANCELLED.into()));
            if let Item::Check(check) = queued.item {
                self.release(state, check, tasks);
            }
        } else if let Some(running) = state
            .running
            .get(&answer.key)
            .filter(|running| Arc::ptr_eq(&running.answer, answer))
        {
            tasks.extend(running.task);
        } else if !answer.key.is_empty() {
            // Only declared by a check, which was given up.
            state.forget(answer);
            answer.give(Err(CANCELLED.into()));
        } else {
            // A check a thread is working on: give up what it holds.
            let held = std::mem::take(&mut *answer.jobs.lock());
            for job in held {
                self.withdraw_locked(state, &job, tasks);
            }
        }
    }

    /// Give up a check's hold on the jobs it declared and did not run. A job
    /// someone else still wants is queued on its own.
    fn release(&self, state: &mut State, mut check: Check, tasks: &mut Vec<TaskId>) {
        for (job, held) in check.declared.drain(..) {
            if check.answer.release(&held) {
                self.withdraw_locked(state, &held, tasks);
            }
            if held.outcome.lock().is_none()
                && state.is_pending(&held)
                && !state.running.contains_key(&job.key)
                && !state.has_job_item(&job.key)
            {
                state.push_item(Item::Job(job));
            }
        }
    }

    /// The queued item `lane` should take now: an overdue one first, then what
    /// a person asked for, then the cheapest, then the oldest.
    fn next(&self, state: &State, lane: usize) -> Option<usize> {
        let other_busy = state.busy[1 - lane];
        // Asked once per kind of work, not once per item: it reads memory.
        let may = [false, true].map(|quick| self.may_start(state, lane, quick, other_busy));
        state
            .items
            .iter()
            .enumerate()
            .filter(|(_, queued)| may[usize::from(queued.item.quick())])
            .filter(|(_, queued)| match &queued.item {
                Item::Check(_) => true,
                Item::Job(job) => !state.conflicts(&job.key, &job.groups),
            })
            .min_by_key(|(_, queued)| {
                if queued.passed >= MAX_PASSES {
                    (false, false, 0, queued.seq)
                } else {
                    let unasked = !state.asked(&queued.item);
                    (true, unasked, queued.item.cost(), queued.seq)
                }
            })
            .map(|(at, _)| at)
    }

    /// Take the item at `at` for `lane`.
    fn take_item(&self, state: &mut State, lane: usize, at: usize) -> Option<Queued> {
        let queued = state.items.remove(at)?;
        // Small work on the second lane holds nobody up.
        if lane != SECOND || (self.limit)() >= 2 {
            for other in &mut state.items {
                if other.seq < queued.seq {
                    other.passed += 1;
                }
            }
        }
        state.busy[lane] = true;
        state.long[lane] = !queued.item.quick();
        if let Item::Job(job) = &queued.item
            && let Some(answer) = state.pending.get(&job.key).cloned()
        {
            state.start(&job.key, &job.groups, answer);
        }
        Some(queued)
    }

    fn serve(&'static self, service: &TaskContext, lane: usize) {
        loop {
            let queued = {
                let mut state = self.state.lock();
                let mut waiting = false;
                loop {
                    if let Some(at) = self.next(&state, lane)
                        && let Some(queued) = self.take_item(&mut state, lane, at)
                    {
                        break queued;
                    }
                    if !waiting {
                        waiting = true;
                        service.set_phase(if lane == SECOND && (self.limit)() < 2 {
                            "Waiting for small jobs beside a long one"
                        } else {
                            "Waiting for assets to prepare"
                        });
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
            // The other lane may now work beside this one.
            self.changed.notify_all();
            service.set_idle(false);
            let Queued { seq, passed, item } = queued;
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
                Item::Check(check) => {
                    service.set_phase(format!("Checking {}", check.subject));
                    self.check(service, lane, seq, passed, check);
                }
            }
            self.state.lock().busy[lane] = false;
            self.changed.notify_all();
        }
    }

    /// Ask each preparer about the check's subject and run what it declares,
    /// until the request is given up. The second lane, while it is for small
    /// work only, puts the check back before a step that is not small.
    fn check(&self, service: &TaskContext, lane: usize, seq: u64, passed: u32, mut check: Check) {
        let request = check.answer.clone();
        let given_up = || request.cancelled.load(Ordering::SeqCst);
        loop {
            if given_up() {
                break;
            }
            let Some(quick) = check.next_is_quick() else {
                break;
            };
            {
                let mut state = self.state.lock();
                if !quick && lane == SECOND && (self.limit)() < 2 {
                    state.items.push_back(Queued {
                        seq,
                        passed,
                        item: Item::Check(check),
                    });
                    drop(state);
                    self.changed.notify_all();
                    return;
                }
                state.long[lane] = !quick;
            }
            self.changed.notify_all();
            if let Some((job, held)) = check.declared.pop_front() {
                match self.take(service, lane, job, &held, &request) {
                    Ok(outcome) => {
                        request.release(&held);
                        check.errors.extend(outcome.err());
                    }
                    Err(job) => check.declared.push_front((job, held)),
                }
            } else if let Some(Ask { label, jobs, .. }) = check.asks.pop_front() {
                let declared = catch_unwind(AssertUnwindSafe(|| jobs(service)))
                    .unwrap_or_else(|_| Err("panicked".into()));
                match declared {
                    Ok(jobs) => self.declare(&mut check, jobs),
                    Err(error) => {
                        let error = format!("{label}: {error}");
                        tracing::error!("cannot tell what {} needs: {error}", check.subject);
                        check.errors.push(error);
                    }
                }
            }
        }
        if given_up() {
            request.give(Err(CANCELLED.into()));
            let mut tasks = Vec::new();
            self.release(&mut self.state.lock(), check, &mut tasks);
            for task in tasks {
                editor_task_queue::global().cancel(task);
            }
        } else if check.errors.is_empty() {
            request.give(Ok(()));
        } else {
            request.give(Err(check.errors.join("; ")));
        }
    }

    /// Note what a check declared, so that a request for the same key shares
    /// it from now on.
    fn declare(&self, check: &mut Check, jobs: Vec<Job>) {
        let mut state = self.state.lock();
        for job in jobs {
            let failed = state.failed.get(&job.key).cloned();
            let held = match failed {
                Some(error) => {
                    let answer = Answer::default();
                    answer.give(Err(error));
                    Arc::new(answer)
                }
                None => state
                    .pending_answer(&job.key)
                    .unwrap_or_else(|| state.new_answer(&job.key)),
            };
            held.wanted.fetch_add(1, Ordering::SeqCst);
            if check.answer.asked.load(Ordering::SeqCst) {
                held.asked.store(true, Ordering::SeqCst);
            }
            check.answer.jobs.lock().push(held.clone());
            check.declared.push_back((job, held));
        }
    }

    /// Get a declared job done: run it here, or wait for the thread already
    /// running it. `Err` hands it back when the check was given up first.
    fn take(
        &self,
        service: &TaskContext,
        lane: usize,
        job: Job,
        held: &Arc<Answer>,
        request: &Arc<Answer>,
    ) -> Result<Outcome, Job> {
        match self.claim(lane, job, held, request) {
            Claim::Done(outcome) => Ok(outcome),
            Claim::GivenUp(job) => Err(job),
            Claim::Run(job) => Ok(self.run(service, job, held.clone())),
            Claim::Share => {
                let mut outcome = held.outcome.lock();
                loop {
                    if let Some(outcome) = outcome.clone() {
                        break Ok(outcome);
                    }
                    if request.cancelled.load(Ordering::SeqCst) {
                        break Ok(Err(CANCELLED.into()));
                    }
                    held.ready.wait_for(&mut outcome, CANCEL_POLL);
                }
            }
        }
    }

    /// Wait until `job` may run here, is running elsewhere or has ended. A
    /// queued job of the same key is taken over.
    fn claim(&self, lane: usize, job: Job, held: &Arc<Answer>, request: &Arc<Answer>) -> Claim {
        let mut state = self.state.lock();
        loop {
            if request.cancelled.load(Ordering::SeqCst) {
                return Claim::GivenUp(job);
            }
            if let Some(outcome) = held.outcome.lock().clone() {
                return Claim::Done(outcome);
            }
            if let Some(error) = state.failed.get(&job.key) {
                return Claim::Done(Err(error.clone()));
            }
            if let Some(running) = state.running.get(&job.key) {
                if Arc::ptr_eq(&running.answer, held) {
                    return Claim::Share;
                }
                // A cancelled one is waited out, and then run again.
            } else if !state.conflicts(&job.key, &job.groups)
                && self.may_start(&state, lane, job.quick(), !state.running.is_empty())
            {
                let at = state.items.iter().position(
                    |queued| matches!(&queued.item, Item::Job(other) if other.key == job.key),
                );
                let job = match at.and_then(|at| state.items.remove(at)) {
                    Some(Queued {
                        item: Item::Job(queued),
                        ..
                    }) => queued,
                    _ => job,
                };
                state.start(&job.key, &job.groups, held.clone());
                return Claim::Run(job);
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
        // A copy queued meanwhile shares this answer: it has nothing to do.
        if state.is_pending(&answer) {
            state
                .items
                .retain(|queued| !matches!(&queued.item, Item::Job(job) if job.key == key));
        }
        if let (Err(error), false) = (&outcome, stopped) {
            state.failed.insert(key, error.clone());
        }
        state.forget(&answer);
        // Under the lock: nobody sees the job gone without its answer.
        answer.give(outcome.clone());
        drop(state);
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
        assert!(first.still_wanted() && second.still_wanted());
        first.cancel();
        first.cancel();
        assert!(first.still_wanted(), "the second request holds it");
        assert!(!second.still_wanted(), "no one but the second itself");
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

    /// A job that notes its name in `order` when it runs.
    fn notes(name: &'static str, order: &mpsc::Sender<&'static str>) -> Job {
        let order = order.clone();
        Job::new(name, name, move |_| {
            let _ = order.send(name);
            Ok(())
        })
    }

    #[test]
    fn what_was_asked_for_goes_first_then_the_cheapest() {
        // No memory to spare: one lane only.
        let queue = queue(1, Arc::new(AtomicU64::new(0)));
        let (gate, one) = held("order-gate");
        let gate = queue.request(gate);
        assert!(one.starts());
        let (order, ran) = mpsc::channel();
        let tickets = [
            queue.request(notes("order-unknown", &order)),
            queue.request(notes("order-big", &order).input_bytes(100 << 20)),
            queue.request(notes("order-small", &order).input_bytes(1 << 20)),
            queue.request(notes("order-asked", &order)).asked(),
        ];
        one.go.send(()).unwrap();
        assert_eq!(gate.wait(), Ok(()));
        for ticket in tickets {
            assert_eq!(ticket.wait(), Ok(()));
        }
        assert_eq!(
            ran.try_iter().collect::<Vec<_>>(),
            ["order-asked", "order-small", "order-big", "order-unknown"]
        );
    }

    #[test]
    fn a_large_job_is_overtaken_only_so_often() {
        let queue = queue(1, Arc::new(AtomicU64::new(0)));
        let (gate, one) = held("starve-gate");
        let gate = queue.request(gate);
        assert!(one.starts());
        let (order, ran) = mpsc::channel();
        let mut tickets = vec![queue.request(notes("starve-large", &order))];
        for name in [
            "s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11",
        ] {
            tickets.push(queue.request(notes(name, &order).input_bytes(1)));
        }
        one.go.send(()).unwrap();
        assert_eq!(gate.wait(), Ok(()));
        for ticket in tickets {
            assert_eq!(ticket.wait(), Ok(()));
        }
        let at = ran.try_iter().position(|name| name == "starve-large");
        assert_eq!(at, Some(MAX_PASSES as usize));
    }

    #[test]
    fn small_work_runs_beside_a_long_job_and_long_work_waits() {
        let queue = queue(1, Arc::new(AtomicU64::new(PLENTY)));
        let (bake, one) = held("lane-bake");
        let (next_bake, two) = held("lane-next-bake");
        let bake = queue.request(bake);
        assert!(one.starts());
        let next_bake = queue.request(next_bake);
        let (order, ran) = mpsc::channel();
        // A small cook found by a check, and one asked for directly.
        let cook = notes("lane-cook", &order).input_bytes(1 << 20);
        let checked = queue.request_check(
            "plant".into(),
            vec![Ask::new("test", move |_| Ok(vec![cook]))],
        );
        assert_eq!(checked.wait(), Ok(()));
        let direct = queue.request(notes("lane-direct", &order).input_bytes(1));
        assert_eq!(direct.wait(), Ok(()));
        assert_eq!(ran.try_iter().count(), 2);
        assert_eq!(bake.poll(), None);
        assert!(two.does_not_start());
        one.go.send(()).unwrap();
        assert!(two.starts());
        two.go.send(()).unwrap();
        assert_eq!((bake.wait(), next_bake.wait()), (Ok(()), Ok(())));
    }

    #[test]
    fn small_work_waits_for_memory_and_for_a_check_that_loads() {
        let free = Arc::new(AtomicU64::new(SECOND_JOB_FREE_MEMORY - 1));
        let queue = queue(1, free.clone());
        let (bake, one) = held("lane-memory-bake");
        let bake = queue.request(bake);
        assert!(one.starts());
        let (order, ran) = mpsc::channel();
        let small = queue.request(notes("lane-memory-small", &order).input_bytes(1));
        assert!(ran.recv_timeout(Duration::from_millis(300)).is_err());
        free.store(PLENTY, Ordering::SeqCst);
        assert_eq!(small.wait(), Ok(()));
        let _ = ran.try_iter().count();
        let loads = order.clone();
        let loading = queue.request_check(
            "mesh".into(),
            vec![
                Ask::new("test", move |_| {
                    let _ = loads.send("asked a loading preparer");
                    Ok(Vec::new())
                })
                .loading(true),
            ],
        );
        assert!(ran.recv_timeout(Duration::from_millis(300)).is_err());
        one.go.send(()).unwrap();
        assert_eq!((bake.wait(), loading.wait()), (Ok(()), Ok(())));
    }

    #[test]
    fn a_load_joins_a_job_a_check_has_declared_and_not_started() {
        let queue = queue(2, Arc::new(AtomicU64::new(PLENTY)));
        let (first, one) = held("join-first");
        let first = queue.request(first.exclusive("join-device"));
        assert!(one.starts());
        let (order, ran) = mpsc::channel();
        let bake = || notes("join-bake", &order).exclusive("join-device");
        let declared = bake();
        let check = queue.request_check(
            "mesh".into(),
            vec![Ask::new("test", move |_| Ok(vec![declared]))],
        );
        let load = queue.request(bake());
        let again = queue.request(bake());
        one.go.send(()).unwrap();
        assert_eq!(
            (first.wait(), check.wait(), load.wait(), again.wait()),
            (Ok(()), Ok(()), Ok(()), Ok(()))
        );
        assert_eq!(ran.try_iter().count(), 1);
    }

    #[test]
    fn everyone_waiting_hears_of_a_failed_first_run() {
        let queue = queue(2, Arc::new(AtomicU64::new(PLENTY)));
        let (go, gate) = mpsc::channel::<()>();
        let (ran, runs) = mpsc::channel::<()>();
        let job = |ran: mpsc::Sender<()>, gate: Option<mpsc::Receiver<()>>| {
            Job::new("join-fails", "Fail", move |_| {
                let _ = ran.send(());
                if let Some(gate) = gate {
                    let _ = gate.recv();
                }
                Err("broken".into())
            })
        };
        let first = queue.request(job(ran.clone(), Some(gate)));
        runs.recv().unwrap();
        let second = queue.request(job(ran.clone(), None));
        let declared = job(ran.clone(), None);
        let check = queue.request_check(
            "mesh".into(),
            vec![Ask::new("test", move |_| Ok(vec![declared]))],
        );
        go.send(()).unwrap();
        assert_eq!(first.wait(), Err("broken".into()));
        assert_eq!(second.wait(), Err("broken".into()));
        assert_eq!(check.wait(), Err("broken".into()));
        assert_eq!(runs.try_iter().count(), 0);
        // Tried again once failures are cleared.
        queue.state.lock().failed.clear();
        assert_eq!(queue.request(job(ran, None)).wait(), Err("broken".into()));
        assert_eq!(runs.try_iter().count(), 1);
    }

    #[test]
    fn a_job_outlives_the_check_that_declared_it_when_another_wants_it() {
        let queue = queue(2, Arc::new(AtomicU64::new(PLENTY)));
        let (first, one) = held("outlive-first");
        let first = queue.request(first.exclusive("outlive-device"));
        assert!(one.starts());
        let (order, ran) = mpsc::channel();
        let bake = || notes("outlive-bake", &order).exclusive("outlive-device");
        let declared = bake();
        let check = queue.request_check(
            "mesh".into(),
            vec![Ask::new("test", move |_| Ok(vec![declared]))],
        );
        let load = queue.request(bake());
        check.cancel();
        assert_eq!(check.wait(), Err(CANCELLED.into()));
        one.go.send(()).unwrap();
        assert_eq!((first.wait(), load.wait()), (Ok(()), Ok(())));
        assert_eq!(ran.try_iter().count(), 1);
    }
}
