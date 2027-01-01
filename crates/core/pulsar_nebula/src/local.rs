//! Running builds on this machine.

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use nebula_proto::{BuildId, Event, EventKind, Graph, JobId, LaneKind, MachineId, Outcome};
use parking_lot::{Condvar, Mutex};

use crate::build::{Build, JobContext, Status, Work};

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
        let Build { id, graph, work } = build;
        let graph = Arc::new(graph);
        {
            let mut state = self.state.lock();
            if state.builds.contains_key(&id) {
                loop {
                    match state.builds.get(&id) {
                        Some(record) => match &record.report {
                            Some(report) => return report.clone(),
                            None => self.changed.wait(&mut state),
                        },
                        // Dropped while waiting: nothing left to answer with.
                        None => {
                            return Report {
                                outcomes: Vec::new(),
                            };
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
        }
        let report = self.drive(id, &graph, work);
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
        drop(state);
        self.changed.notify_all();
        report
    }

    fn drive(&self, id: BuildId, graph: &Graph, work: Vec<Work<'_>>) -> Report {
        let chain = graph.remaining_chain_ms();
        // Longest chain first; the order of adding breaks ties.
        let mut waiting: Vec<usize> = (0..graph.len()).collect();
        waiting.sort_by_key(|&i| std::cmp::Reverse(chain[i]));
        let mut work: Vec<Option<Work<'_>>> = work.into_iter().map(Some).collect();
        let outcomes: Mutex<Vec<Option<Outcome>>> = Mutex::new(vec![None; graph.len()]);
        std::thread::scope(|scope| {
            let outcomes = &outcomes;
            let mut state = self.state.lock();
            while !waiting.is_empty() {
                let mut changed = false;
                let mut at = 0;
                while at < waiting.len() {
                    let i = waiting[at];
                    let job = JobId(i as u32);
                    let spec = &graph.jobs()[i];
                    let (ready, doomed) = {
                        let outcomes = outcomes.lock();
                        let of = |need: &JobId| outcomes[need.0 as usize].as_ref();
                        (
                            spec.needs
                                .iter()
                                .all(|n| of(n).is_some_and(Outcome::is_success)),
                            spec.needs
                                .iter()
                                .any(|n| of(n).is_some_and(|o| !o.is_success())),
                        )
                    };
                    if doomed {
                        waiting.remove(at);
                        changed = true;
                        outcomes.lock()[i] = Some(Outcome::Skipped);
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
                    let run = work[i].take().expect("a job starts once");
                    scope.spawn(move || {
                        let outcome = self.perform(id, job, run);
                        let mut state = self.state.lock();
                        outcomes.lock()[i] = Some(outcome.clone());
                        self.emit(&mut state, id, job, EventKind::Finished(outcome));
                        state.free(lane, index);
                        drop(state);
                        self.changed.notify_all();
                    });
                }
                // Nothing could start: wait for a job of this build to end, or
                // for another build to free a lane.
                if !changed && !waiting.is_empty() {
                    self.changed.wait(&mut state);
                }
            }
        });
        Report {
            outcomes: outcomes
                .into_inner()
                .into_iter()
                .map(|o| o.expect("every job ended"))
                .collect(),
        }
    }

    fn perform(&self, build: BuildId, job: JobId, run: Work<'_>) -> Outcome {
        let step = |step| self.emit(&mut self.state.lock(), build, job, EventKind::Step(step));
        let log = |line| self.emit(&mut self.state.lock(), build, job, EventKind::Log(line));
        let context = JobContext {
            step: &step,
            log: &log,
        };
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
        let Some(record) = state.builds.get_mut(&build) else {
            return;
        };
        record.seq += 1;
        let event = Event {
            seq: record.seq,
            at_ns: now_ns(),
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

fn now_ns() -> u64 {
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
                        input: input.to_vec(),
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
