//! Running builds on this machine.

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, OnceLock};

use std::time::{SystemTime, UNIX_EPOCH};

use nebula_proto::{
    BuildId, Event, EventKind, Graph, JobId, JobSpec, LaneKind, MachineId, Outcome,
};
use parking_lot::{Condvar, Mutex};

use crate::build::{Build, BuilderTask, JobContext, Status, Task};
use crate::builder;

/// This machine, in the events of its own builds.
const THIS_MACHINE: MachineId = MachineId(0);
/// Finished builds whose events are still answered.
const KEPT_BUILDS: usize = 32;
/// Log lines one build keeps; later ones are dropped from [`Local::events`]
/// (observers are told all of them).
const KEPT_LOG_LINES: usize = 10_000;

/// How many jobs of each kind run at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lanes {
    pub cpu: u32,
    pub gpu: u32,
}

impl Lanes {
    /// One CPU lane per hardware thread and one GPU lane.
    pub fn of_this_machine() -> Self {
        Self {
            cpu: std::thread::available_parallelism().map_or(1, |n| n.get() as u32),
            gpu: 1,
        }
    }

    fn count(self, kind: LaneKind) -> u32 {
        match kind {
            LaneKind::Cpu => self.cpu,
            LaneKind::Gpu => self.gpu,
        }
    }
}

/// Told every event of every build, in order, on the thread it happened on.
/// It must be quick and must not call back into the executor.
pub trait Observer: Send + Sync {
    fn event(&self, build: BuildId, graph: &Graph, event: &Event);

    /// `build` has ended: no more events of it follow. A build opened with
    /// [`Local::open`] gains jobs, and is not over when all it has have ended.
    fn finished(&self, _build: BuildId) {}
}

/// How a build ended: each job's [`Outcome`], by [`JobId`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub outcomes: Vec<Outcome>,
}

impl Report {
    pub fn succeeded(&self) -> bool {
        self.outcomes.iter().all(Outcome::is_success)
    }

    pub fn outcome(&self, job: JobId) -> Option<&Outcome> {
        self.outcomes.get(job.0 as usize)
    }
}

struct Record {
    graph: Arc<Graph>,
    events: Vec<Event>,
    seq: u64,
    log_lines: usize,
    report: Option<Report>,
}

#[derive(Default)]
struct State {
    /// Which lanes are taken, by kind.
    busy: HashMap<LaneKind, Vec<bool>>,
    builds: HashMap<BuildId, Record>,
    /// Finished builds, oldest first.
    finished: VecDeque<BuildId>,
}

impl State {
    /// Take the lowest free lane of `kind`, if one of `count` is free.
    fn take(&mut self, kind: LaneKind, count: u32) -> Option<u32> {
        let busy = self.busy.entry(kind).or_default();
        busy.resize(count as usize, false);
        let index = busy.iter().position(|taken| !taken)?;
        busy[index] = true;
        Some(index as u32)
    }

    fn free(&mut self, kind: LaneKind, index: u32) {
        if let Some(taken) = self
            .busy
            .get_mut(&kind)
            .and_then(|busy| busy.get_mut(index as usize))
        {
            *taken = false;
        }
    }
}

/// What the threads of one build share.
struct Shared<'o> {
    outcomes: Mutex<Vec<Option<Outcome>>>,
    /// The outputs of builder jobs that other jobs need.
    outputs: Vec<OnceLock<Arc<Vec<u8>>>>,
    needed_by_some: Vec<bool>,
    /// Jobs given back by whoever was to run them elsewhere.
    returned: Mutex<Vec<(JobId, BuilderTask<'o>)>>,
}

impl Shared<'_> {
    fn keep(&self, job: JobId, bytes: &[u8]) {
        let i = job.0 as usize;
        if self.needed_by_some[i] {
            let _ = self.outputs[i].set(Arc::new(bytes.to_vec()));
        }
    }
}

/// Runs builder jobs somewhere else ([`Local::run_split`]).
pub(crate) type Elsewhere<'a, 'b> =
    Box<dyn FnOnce(Vec<(JobId, BuilderTask<'a>)>, &Remote<'_, 'a>) + Send + 'b>;

/// How jobs that run elsewhere report into their build.
pub(crate) struct Remote<'e, 'a> {
    executor: &'e Local,
    id: BuildId,
    shared: &'e Shared<'a>,
}

#[cfg_attr(not(feature = "cluster"), expect(dead_code))]
impl<'a> Remote<'_, 'a> {
    /// Something happened to a job, when the other side said it did.
    pub(crate) fn event(&self, job: JobId, kind: EventKind, at_ns: u64) {
        let mut state = self.executor.state.lock();
        self.executor.emit_at(&mut state, self.id, job, kind, at_ns);
    }

    /// A job ended, with its output if it made one.
    pub(crate) fn finish(
        &self,
        job: JobId,
        outcome: Outcome,
        made: Option<(Vec<u8>, &mut Option<Vec<u8>>)>,
    ) {
        if let Some((bytes, output)) = made {
            self.shared.keep(job, &bytes);
            *output = Some(bytes);
        }
        let mut state = self.executor.state.lock();
        self.shared.outcomes.lock()[job.0 as usize] = Some(outcome.clone());
        self.executor
            .emit(&mut state, self.id, job, EventKind::Finished(outcome));
        drop(state);
        self.executor.changed.notify_all();
    }

    /// Give jobs back, to run in the lanes of this machine.
    pub(crate) fn give_back(&self, jobs: impl IntoIterator<Item = (JobId, BuilderTask<'a>)>) {
        // Held, so that the build's thread is waiting or has yet to look.
        let _state = self.executor.state.lock();
        self.shared.returned.lock().extend(jobs);
        self.executor.changed.notify_all();
    }
}

/// The work of one job run on the calling thread.
pub(crate) type HereWork<'a> = Box<dyn FnOnce(&JobContext<'_>) -> Result<Status, String> + 'a>;

/// A build that grows while it runs ([`Local::open`]), for work that finds its
/// own parts as it goes. Every part is a job of its own, with its state, time
/// and log.
pub struct Live<'e> {
    executor: &'e Local,
    id: BuildId,
    /// When each lane that [`Live::tell`] gave out is free again.
    told: Mutex<HashMap<MachineId, Vec<u64>>>,
}

/// Work that another program did for a build, told when it is over.
pub struct Ran<'a> {
    /// The cluster machine that did it; `None` is this one.
    pub machine: Option<&'a str>,
    pub start_ns: u64,
    pub end_ns: u64,
    pub log: Vec<String>,
    pub outcome: Outcome,
}

impl Live<'_> {
    pub fn id(&self) -> BuildId {
        self.id
    }

    /// Add a job and run it on the calling thread, once a lane of its kind is
    /// free. What `spec` needs is ignored: the caller has done it already.
    ///
    /// The work may run a build of its own (an asset's cook handler does), so
    /// where there is only one lane of the kind, the job takes none of it: the
    /// build inside would wait for it for ever.
    ///
    /// A job must not call this: it holds a lane while it waits for another.
    pub fn run(
        &self,
        mut spec: JobSpec,
        work: impl FnOnce(&JobContext<'_>) -> Result<Status, String>,
    ) -> Outcome {
        let executor = self.executor;
        let lane = spec.lane;
        spec.needs.clear();
        let (job, index) = {
            let mut state = executor.state.lock();
            let added = state
                .builds
                .get_mut(&self.id)
                .and_then(|record| Arc::make_mut(&mut record.graph).add(spec).ok());
            let Some(job) = added else {
                return Outcome::Failed("the job could not be added".to_owned());
            };
            let count = executor.lanes.count(lane);
            let index = loop {
                // One past the last lane: freeing it does nothing.
                if count == 1 {
                    break count;
                }
                match state.take(lane, count) {
                    Some(index) => break index,
                    None => executor.changed.wait(&mut state),
                }
            };
            let started = EventKind::Started {
                machine: THIS_MACHINE,
                lane,
                index,
            };
            executor.emit(&mut state, self.id, job, started);
            (job, index)
        };
        let outcome = executor.perform(self.id, job, &[], work);
        {
            let mut state = executor.state.lock();
            executor.emit(
                &mut state,
                self.id,
                job,
                EventKind::Finished(outcome.clone()),
            );
            state.free(lane, index);
        }
        executor.changed.notify_all();
        outcome
    }

    /// Add a job that another program ran, which this executor held no lane
    /// for. It is shown on the lowest lane of its machine that nothing told
    /// before overlaps, past those that jobs hold now. Tell jobs in the order
    /// they ended.
    pub fn tell(&self, mut spec: JobSpec, ran: Ran<'_>) {
        let lane = spec.lane;
        spec.needs.clear();
        let machine = ran.machine.map_or(THIS_MACHINE, crate::machines::id_of);
        let mut state = self.executor.state.lock();
        let added = state
            .builds
            .get_mut(&self.id)
            .and_then(|record| Arc::make_mut(&mut record.graph).add(spec).ok());
        let Some(job) = added else {
            return;
        };
        let held = match state.busy.get(&lane) {
            Some(busy) if machine == THIS_MACHINE => busy.clone(),
            _ => Vec::new(),
        };
        let index = {
            let mut told = self.told.lock();
            let free = told.entry(machine).or_default();
            let index = (0..)
                .find(|&at| {
                    !held.get(at).is_some_and(|held| *held)
                        && free.get(at).is_none_or(|&end| end <= ran.start_ns)
                })
                .unwrap_or_default();
            if free.len() <= index {
                free.resize(index + 1, 0);
            }
            free[index] = ran.end_ns;
            index as u32
        };
        let mut emit = |kind, at_ns| {
            self.executor.emit_at(&mut state, self.id, job, kind, at_ns);
        };
        let started = EventKind::Started {
            machine,
            lane,
            index,
        };
        emit(started, ran.start_ns);
        for line in ran.log {
            emit(EventKind::Log(line), ran.start_ns);
        }
        emit(EventKind::Finished(ran.outcome), ran.end_ns);
    }
}

impl Drop for Live<'_> {
    fn drop(&mut self) {
        let outcomes = self
            .executor
            .events(self.id, 0)
            .into_iter()
            .filter_map(|event| match event.kind {
                EventKind::Finished(outcome) => Some((event.job, outcome)),
                _ => None,
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        self.executor.end(
            self.id,
            Report {
                outcomes: outcomes.into_values().collect(),
            },
        );
    }
}

/// Runs builds on this machine.
pub struct Local {
    lanes: Lanes,
    state: Mutex<State>,
    /// Signalled when a lane is freed or a build ends.
    changed: Condvar,
    observers: Mutex<Vec<Arc<dyn Observer>>>,
}

/// The executor the whole process shares.
pub fn local() -> &'static Local {
    static LOCAL: OnceLock<Local> = OnceLock::new();
    LOCAL.get_or_init(|| Local::new(Lanes::of_this_machine()))
}

impl Local {
    /// An executor of its own, with `lanes` (at least one of each).
    pub fn new(lanes: Lanes) -> Self {
        Self {
            lanes: Lanes {
                cpu: lanes.cpu.max(1),
                gpu: lanes.gpu.max(1),
            },
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            observers: Mutex::new(Vec::new()),
        }
    }

    pub fn lanes(&self) -> Lanes {
        self.lanes
    }

    /// Tell `observer` every event from now on.
    pub fn observe(&self, observer: Arc<dyn Observer>) {
        self.observers.lock().push(observer);
    }

    /// The events of `build` numbered after `after` (0 for all of them).
    /// Empty when the build is unknown or long finished.
    pub fn events(&self, build: BuildId, after: u64) -> Vec<Event> {
        self.state
            .lock()
            .builds
            .get(&build)
            .map_or_else(Vec::new, |record| {
                let from = record.events.partition_point(|e| e.seq <= after);
                record.events[from..].to_vec()
            })
    }

    /// Run `build` and wait for it. Jobs whose needs are met start as soon as
    /// a lane of their kind is free, the longest remaining chain first. A job
    /// that fails or panics skips the jobs that need it and no others.
    ///
    /// A build with an id already running or recently run is not run again:
    /// the call waits for it and returns its report.
    pub fn run(&self, build: Build<'_>) -> Report {
        self.run_split(build, None::<Elsewhere<'_, '_>>)
    }

    /// [`Self::run`], with the builder jobs that depend on no closure given to
    /// `elsewhere`, which runs on a thread of its own. It reports each through
    /// its [`Remote`], or gives it back to be run here.
    pub(crate) fn run_split<'a, 'b>(
        &self,
        build: Build<'a>,
        elsewhere: Option<Elsewhere<'a, 'b>>,
    ) -> Report {
        let Build {
            id, graph, tasks, ..
        } = build;
        let graph = Arc::new(graph);
        if let Some(report) = self.begin(id, &graph) {
            return report;
        }
        let report = self.drive(id, &graph, tasks, elsewhere);
        self.end(id, report)
    }

    /// Run one job on the calling thread, once a lane of its kind is free. For
    /// work that cannot move to another thread.
    pub fn run_here(
        &self,
        id: BuildId,
        spec: JobSpec,
        work: impl FnOnce(&JobContext<'_>) -> Result<Status, String>,
    ) -> Outcome {
        let lane = spec.lane;
        let mut graph = Graph::new();
        let mut spec = spec;
        spec.needs.clear();
        let Ok(job) = graph.add(spec) else {
            return Outcome::Failed("the job could not be added".to_owned());
        };
        let graph = Arc::new(graph);
        if let Some(report) = self.begin(id, &graph) {
            return report.outcome(job).cloned().unwrap_or(Outcome::Skipped);
        }
        let index = {
            let mut state = self.state.lock();
            let index = loop {
                match state.take(lane, self.lanes.count(lane)) {
                    Some(index) => break index,
                    None => self.changed.wait(&mut state),
                }
            };
            let started = EventKind::Started {
                machine: THIS_MACHINE,
                lane,
                index,
            };
            self.emit(&mut state, id, job, started);
            index
        };
        let outcome = self.perform(id, job, &[], work);
        {
            let mut state = self.state.lock();
            self.emit(&mut state, id, job, EventKind::Finished(outcome.clone()));
            state.free(lane, index);
        }
        self.changed.notify_all();
        self.end(
            id,
            Report {
                outcomes: vec![outcome.clone()],
            },
        );
        outcome
    }

    /// Start a build whose jobs are not known yet: each is added when it is
    /// found, and runs on the thread that adds it. The build ends when the
    /// [`Live`] is dropped. `id` must be new.
    pub fn open(&self, id: BuildId) -> Live<'_> {
        let existing = self.begin(id, &Arc::new(Graph::new()));
        debug_assert!(existing.is_none(), "an open build needs an id of its own");
        Live {
            executor: self,
            id,
            told: Mutex::default(),
        }
    }

    /// Record a new build, or wait for the one already named `id`.
    fn begin(&self, id: BuildId, graph: &Arc<Graph>) -> Option<Report> {
        let mut state = self.state.lock();
        if state.builds.contains_key(&id) {
            loop {
                match state.builds.get(&id) {
                    Some(record) => match &record.report {
                        Some(report) => return Some(report.clone()),
                        None => self.changed.wait(&mut state),
                    },
                    // Dropped while waiting: nothing left to answer with.
                    None => {
                        return Some(Report {
                            outcomes: Vec::new(),
                        });
                    }
                }
            }
        }
        state.builds.insert(
            id,
            Record {
                graph: graph.clone(),
                events: Vec::new(),
                seq: 0,
                log_lines: 0,
                report: None,
            },
        );
        None
    }

    fn end(&self, id: BuildId, report: Report) -> Report {
        let mut state = self.state.lock();
        if let Some(record) = state.builds.get_mut(&id) {
            record.report = Some(report.clone());
        }
        state.finished.push_back(id);
        while state.finished.len() > KEPT_BUILDS {
            if let Some(old) = state.finished.pop_front() {
                state.builds.remove(&old);
            }
        }
        for observer in self.observers.lock().iter() {
            observer.finished(id);
        }
        drop(state);
        self.changed.notify_all();
        report
    }

    fn drive<'a, 'b>(
        &self,
        id: BuildId,
        graph: &Graph,
        tasks: Vec<Task<'a>>,
        elsewhere: Option<Elsewhere<'a, 'b>>,
    ) -> Report {
        let chain = graph.remaining_chain_ms();
        // Longest chain first; the order of adding breaks ties.
        let mut waiting: Vec<usize> = (0..graph.len()).collect();
        waiting.sort_by_key(|&i| std::cmp::Reverse(chain[i]));
        let mut needed_by_some = vec![false; graph.len()];
        for spec in graph.jobs() {
            for need in &spec.needs {
                needed_by_some[need.0 as usize] = true;
            }
        }
        let mut tasks: Vec<Option<Task<'a>>> = tasks.into_iter().map(Some).collect();
        // A job goes elsewhere when it and everything before it is a builder's.
        let mut away = vec![false; graph.len()];
        let mut sent = Vec::new();
        if elsewhere.is_some() {
            for (i, spec) in graph.jobs().iter().enumerate() {
                away[i] = matches!(tasks[i], Some(Task::Builder(_)))
                    && spec.needs.iter().all(|need| away[need.0 as usize]);
                if away[i]
                    && let Some(Task::Builder(task)) = tasks[i].take()
                {
                    sent.push((JobId(i as u32), *task));
                }
            }
        }
        let shared = Shared {
            outcomes: Mutex::new(vec![None; graph.len()]),
            outputs: (0..graph.len()).map(|_| OnceLock::new()).collect(),
            needed_by_some,
            returned: Mutex::new(Vec::new()),
        };
        std::thread::scope(|scope| {
            let shared = &shared;
            if let Some(elsewhere) = elsewhere
                && !sent.is_empty()
            {
                scope.spawn(move || {
                    let remote = Remote {
                        executor: self,
                        id,
                        shared,
                    };
                    elsewhere(sent, &remote);
                });
            }
            let mut state = self.state.lock();
            while !waiting.is_empty() {
                let mut changed = false;
                for (job, task) in shared.returned.lock().drain(..) {
                    let i = job.0 as usize;
                    away[i] = false;
                    tasks[i] = Some(Task::Builder(Box::new(task)));
                }
                let mut at = 0;
                while at < waiting.len() {
                    let i = waiting[at];
                    let job = JobId(i as u32);
                    let spec = &graph.jobs()[i];
                    let (ended, ready, doomed) = {
                        let outcomes = shared.outcomes.lock();
                        let of = |need: &JobId| outcomes[need.0 as usize].as_ref();
                        (
                            outcomes[i].is_some(),
                            spec.needs
                                .iter()
                                .all(|n| of(n).is_some_and(Outcome::is_success)),
                            spec.needs
                                .iter()
                                .any(|n| of(n).is_some_and(|o| !o.is_success())),
                        )
                    };
                    // Ended elsewhere.
                    if ended {
                        waiting.remove(at);
                        changed = true;
                        continue;
                    }
                    if away[i] {
                        at += 1;
                        continue;
                    }
                    if doomed {
                        waiting.remove(at);
                        changed = true;
                        shared.outcomes.lock()[i] = Some(Outcome::Skipped);
                        self.emit(&mut state, id, job, EventKind::Finished(Outcome::Skipped));
                        continue;
                    }
                    let lane = spec.lane;
                    let Some(index) = ready
                        .then(|| state.take(lane, self.lanes.count(lane)))
                        .flatten()
                    else {
                        at += 1;
                        continue;
                    };
                    waiting.remove(at);
                    changed = true;
                    let started = EventKind::Started {
                        machine: THIS_MACHINE,
                        lane,
                        index,
                    };
                    self.emit(&mut state, id, job, started);
                    let task = tasks[i].take().expect("a job starts once");
                    let needed: Vec<Arc<Vec<u8>>> = spec
                        .needs
                        .iter()
                        .filter_map(|n| shared.outputs[n.0 as usize].get().cloned())
                        .collect();
                    scope.spawn(move || {
                        let outcome = match task {
                            Task::Closure(run) => self.perform(id, job, &needed, run),
                            Task::Builder(task) => {
                                self.perform_builder(id, job, &needed, *task, shared)
                            }
                        };
                        let mut state = self.state.lock();
                        shared.outcomes.lock()[i] = Some(outcome.clone());
                        self.emit(&mut state, id, job, EventKind::Finished(outcome));
                        state.free(lane, index);
                        drop(state);
                        self.changed.notify_all();
                    });
                }
                // Nothing could start: wait for a job of this build to end, or
                // for another build to free a lane.
                if !changed && !waiting.is_empty() && shared.returned.lock().is_empty() {
                    self.changed.wait(&mut state);
                }
            }
        });
        Report {
            outcomes: shared
                .outcomes
                .into_inner()
                .into_iter()
                .map(|o| o.expect("every job ended"))
                .collect(),
        }
    }

    fn perform_builder(
        &self,
        build: BuildId,
        job: JobId,
        needed: &[Arc<Vec<u8>>],
        task: BuilderTask<'_>,
        shared: &Shared<'_>,
    ) -> Outcome {
        let BuilderTask {
            builder,
            mut input,
            store,
            resources,
            output,
        } = task;
        let mut made = None;
        let outcome = self.perform(build, job, needed, |context| {
            let input = input.bytes()?;
            let (status, bytes) = builder::run(builder, context, &resources, store, input)?;
            made = Some(bytes);
            Ok(status)
        });
        if let Some(bytes) = made {
            shared.keep(job, &bytes);
            *output = Some(bytes);
        }
        outcome
    }

    fn perform(
        &self,
        build: BuildId,
        job: JobId,
        needed: &[Arc<Vec<u8>>],
        run: impl FnOnce(&JobContext<'_>) -> Result<Status, String>,
    ) -> Outcome {
        let step = |step| self.emit(&mut self.state.lock(), build, job, EventKind::Step(step));
        let log = |line| self.emit(&mut self.state.lock(), build, job, EventKind::Log(line));
        let context = JobContext::new(&step, &log, needed);
        match catch_unwind(AssertUnwindSafe(|| run(&context))) {
            Ok(Ok(Status::Done)) => Outcome::Succeeded,
            Ok(Ok(Status::Cached)) => Outcome::Cached,
            Ok(Err(why)) => Outcome::Failed(why),
            Err(panic) => {
                let why = panic
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_owned())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_default();
                Outcome::Failed(format!("the job panicked: {why}"))
            }
        }
    }

    /// Number an event, keep it and tell the observers. The state lock is
    /// held, so observers see events in their order.
    fn emit(&self, state: &mut State, build: BuildId, job: JobId, kind: EventKind) {
        self.emit_at(state, build, job, kind, now_ns());
    }

    fn emit_at(&self, state: &mut State, build: BuildId, job: JobId, kind: EventKind, at_ns: u64) {
        let Some(record) = state.builds.get_mut(&build) else {
            return;
        };
        record.seq += 1;
        let event = Event {
            seq: record.seq,
            at_ns,
            job,
            kind,
        };
        for observer in self.observers.lock().iter() {
            observer.event(build, &record.graph, &event);
        }
        if matches!(event.kind, EventKind::Log(_)) {
            if record.log_lines == KEPT_LOG_LINES {
                return;
            }
            record.log_lines += 1;
        }
        record.events.push(event);
    }
}

pub(crate) fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use nebula_proto::{JobSpec, Step};

    use super::*;
    use crate::builder::{Builder, Resources, ResultStore, installed};
    use crate::{BuilderJob, build::Build};

    fn double(_: &JobContext<'_>, resources: &Resources, input: &[u8]) -> Result<Vec<u8>, String> {
        let times = resources.get::<usize>().ok_or("no factor")?;
        Ok(input.repeat(*times))
    }

    inventory::submit! {
        Builder {
            origin: "engine:pulsar_nebula",
            id: "test.double",
            version: 3,
            lane: LaneKind::Cpu,
            build: double,
        }
    }

    #[derive(Default)]
    struct Memory(Mutex<HashMap<String, Vec<u8>>>);

    impl ResultStore for Memory {
        fn read(&self, key: &str) -> Option<Vec<u8>> {
            self.0.lock().get(key).cloned()
        }

        fn write(&self, key: &str, output: &[u8]) -> std::io::Result<()> {
            self.0.lock().insert(key.to_owned(), output.to_vec());
            Ok(())
        }
    }

    #[test]
    fn a_job_of_an_open_build_can_run_a_build_of_its_own_on_one_lane() {
        let executor = Local::new(Lanes { cpu: 1, gpu: 1 });
        let live = executor.open(BuildId::new());
        let outcome = live.run(JobSpec::new("Outer", "test", LaneKind::Cpu), |_| {
            let mut inner = Build::new(BuildId::new());
            inner
                .job(JobSpec::new("Inner", "test", LaneKind::Cpu), |_| {
                    Ok(Status::Done)
                })
                .map_err(|e| e.to_string())?;
            match executor.run(inner).succeeded() {
                true => Ok(Status::Done),
                false => Err("the build inside failed".to_owned()),
            }
        });
        assert_eq!(outcome, Outcome::Succeeded);
    }

    #[test]
    fn work_that_overlaps_is_told_on_lanes_of_its_own() {
        let executor = Local::new(Lanes { cpu: 2, gpu: 1 });
        let live = executor.open(BuildId::new());
        let tell = |machine: Option<&str>, start_ns, end_ns| {
            let ran = Ran {
                machine,
                start_ns,
                end_ns,
                log: vec!["why".to_owned()],
                outcome: Outcome::Succeeded,
            };
            live.tell(JobSpec::new("Crate: a", "test", LaneKind::Cpu), ran);
        };
        // The job that holds the others keeps its lane to itself.
        live.run(JobSpec::new("cargo build", "test", LaneKind::Cpu), |_| {
            tell(None, 10, 20);
            tell(None, 15, 30);
            tell(None, 20, 40);
            tell(Some("agent"), 10, 40);
            Ok(Status::Done)
        });
        let events = executor.events(live.id(), 0);
        let lanes: Vec<_> = events
            .iter()
            .filter_map(|event| match event.kind {
                EventKind::Started { machine, index, .. } => {
                    Some((machine == THIS_MACHINE, index, event.at_ns))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            lanes[1..],
            [(true, 1, 10), (true, 2, 15), (true, 1, 20), (false, 0, 10)]
        );
    }

    #[test]
    fn a_builder_job_is_bytes_in_bytes_out_and_kept_by_input() {
        let store = Memory::default();
        let builder = Builder::find("test.double").unwrap();
        let run = |input: &[u8]| {
            let mut output = None;
            let mut build = Build::new(BuildId::new());
            let job = build
                .builder_job(
                    BuilderJob {
                        title: "double".into(),
                        builder,
                        input: input.to_vec().into(),
                        store: Some(&store),
                        resources: Resources::default().with(2usize),
                        output: &mut output,
                    },
                    &[],
                )
                .unwrap();
            assert!(build.check(&installed()).is_empty());
            let report = one_lane().run(build);
            (report.outcome(job).cloned(), output)
        };
        assert_eq!(
            run(b"ab"),
            (Some(Outcome::Succeeded), Some(b"abab".to_vec()))
        );
        assert_eq!(run(b"ab"), (Some(Outcome::Cached), Some(b"abab".to_vec())));
        assert_eq!(run(b"c"), (Some(Outcome::Succeeded), Some(b"cc".to_vec())));
    }

    fn job(lane: LaneKind) -> JobSpec {
        JobSpec::new("job", "test", lane)
    }

    fn one_lane() -> Local {
        Local::new(Lanes { cpu: 1, gpu: 1 })
    }

    #[test]
    fn the_longest_chain_starts_first_and_needs_are_kept() {
        let order = Mutex::new(Vec::new());
        let mut build = Build::new(BuildId::new());
        let note = |name: &'static str| {
            let order = &order;
            move |_: &JobContext<'_>| {
                order.lock().push(name);
                Ok(Status::Done)
            }
        };
        build
            .job(job(LaneKind::Cpu).expected_ms(1), note("short"))
            .unwrap();
        let long = build
            .job(job(LaneKind::Cpu).expected_ms(50), note("long"))
            .unwrap();
        build
            .job(job(LaneKind::Cpu).after(long), note("after long"))
            .unwrap();
        assert!(one_lane().run(build).succeeded());
        assert_eq!(*order.lock(), ["long", "short", "after long"]);
    }

    #[test]
    fn a_lane_holds_one_job_at_a_time_across_builds() {
        let executor = one_lane();
        let running = AtomicU32::new(0);
        let most = AtomicU32::new(0);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    let mut build = Build::new(BuildId::new());
                    for _ in 0..3 {
                        build
                            .job(job(LaneKind::Gpu), |_| {
                                most.fetch_max(
                                    running.fetch_add(1, Ordering::SeqCst) + 1,
                                    Ordering::SeqCst,
                                );
                                std::thread::yield_now();
                                running.fetch_sub(1, Ordering::SeqCst);
                                Ok(Status::Done)
                            })
                            .unwrap();
                    }
                    assert!(executor.run(build).succeeded());
                });
            }
        });
        assert_eq!(most.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_failure_or_panic_skips_only_what_needs_it() {
        let mut build = Build::new(BuildId::new());
        let failed = build
            .job(job(LaneKind::Cpu), |_| Err("no".to_owned()))
            .unwrap();
        let panicked = build.job(job(LaneKind::Cpu), |_| panic!("boom")).unwrap();
        let skipped = build
            .job(job(LaneKind::Cpu).after(failed), |_| Ok(Status::Done))
            .unwrap();
        let after_skipped = build
            .job(job(LaneKind::Cpu).after(skipped), |_| Ok(Status::Done))
            .unwrap();
        let alone = build
            .job(job(LaneKind::Cpu), |_| Ok(Status::Cached))
            .unwrap();
        let report = one_lane().run(build);
        assert!(!report.succeeded());
        assert_eq!(report.outcome(failed), Some(&Outcome::Failed("no".into())));
        assert_eq!(
            report.outcome(panicked),
            Some(&Outcome::Failed("the job panicked: boom".into()))
        );
        assert_eq!(report.outcome(skipped), Some(&Outcome::Skipped));
        assert_eq!(report.outcome(after_skipped), Some(&Outcome::Skipped));
        assert_eq!(report.outcome(alone), Some(&Outcome::Cached));
    }

    #[test]
    fn events_are_numbered_and_resume_after_a_cursor() {
        let executor = one_lane();
        let id = BuildId::new();
        let mut build = Build::new(id);
        build
            .job(job(LaneKind::Cpu), |context| {
                context.step(Step::Run);
                context.log("hello");
                Ok(Status::Done)
            })
            .unwrap();
        executor.run(build);
        let all = executor.events(id, 0);
        assert_eq!(all.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert_eq!(all[2].kind, EventKind::Log("hello".into()));
        assert_eq!(executor.events(id, 2), all[2..]);
    }

    #[test]
    fn the_same_build_id_runs_once() {
        let executor = one_lane();
        let id = BuildId::new();
        let runs = AtomicU32::new(0);
        let build = || {
            let mut build = Build::new(id);
            build
                .job(job(LaneKind::Cpu), |_| {
                    runs.fetch_add(1, Ordering::SeqCst);
                    Ok(Status::Done)
                })
                .unwrap();
            build
        };
        let first = executor.run(build());
        assert_eq!(executor.run(build()), first);
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }
}
