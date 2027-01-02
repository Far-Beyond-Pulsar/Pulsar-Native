//! Asking the cluster, and keeping what it told. A [`Watch`] lives on the
//! background executor: it keeps the connections and, with limits, what was
//! seen, as a cluster soon forgets a finished build.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use pulsar_nebula::cluster::Monitor;
use pulsar_nebula::proto::wire::{BuildSummary, ClusterStatus, CompileNote, JobState, LaneRun};
use pulsar_nebula::proto::{BuildId, Event, EventKind, LaneKind, Outcome, Step};
use pulsar_nebula::ClusterConfig;
use ui_common::chrome::Severity;

use super::here::{self, here};
use super::model::{
    Build, Compile, Data, Facts, Happened, Job, Output, Place, RunKey, ThisMachine, Told,
};
use crate::view::now_ns;

/// How long a request of the window waits for a leader: short, so that a
/// cluster that is gone is said soon.
const PATIENCE: Duration = Duration::from_secs(3);
/// The most lane runs, builds and compiles that are kept.
const MAX_JOBS: usize = 20_000;
const MAX_BUILDS: usize = 20_000;
const MAX_COMPILES: usize = 5_000;
const MAX_HAPPENED: usize = 500;
/// The most askings for lane runs in one pass.
const PAGES: usize = 10;
/// The most lines kept of a build's output.
const MAX_OUTPUT: usize = 3_000;
/// The most of a failed run's reason and lines that is kept.
const MAX_WHY: usize = 4_000;
const MAX_LINES: usize = 40;
const MAX_LINE: usize = 400;
/// How often a failed run's reason is asked for, and how many at once.
const TRIES: u8 = 3;
const ASKED_AT_ONCE: usize = 8;
/// How long an asking that failed waits before it is made again.
const NOTES_AGAIN: (Duration, Duration) = (Duration::from_secs(2), Duration::from_secs(60));

const FORGOTTEN: &str = "The cluster no longer remembers this compile (it keeps the latest 128 \
                         finished builds), so what it wrote is gone.";
const NO_REASON: &str = "The cluster gave no reason.";
const NO_ANSWER: &str = "The cluster did not answer when asked why.";
const GIVEN_UP: &str = "The agent gave it up before it ran, while taking in its inputs, or was \
                        lost then. The cluster does not record why.";
const LOST: &str = "The agent was lost, or gave it up, while it ran. The cluster does not record \
                    why.";
/// How an agent says in the log of a job why it gives the job up.
const GIVING_UP: &str = "giving the job up: ";
/// What a cluster answers of a build it has forgotten.
const UNKNOWN: &str = "unknown build";

/// What the window has open.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wants {
    /// The cells whose agents are shown.
    pub cells: HashSet<String>,
    /// The build whose output is shown.
    pub output: Option<BuildId>,
}

/// A failed run whose reason is to be asked for.
struct Ask {
    key: RunKey,
    tries: u8,
}

/// What was seen of the cluster so far.
#[derive(Default)]
struct Seen {
    status: Option<ClusterStatus>,
    builds: BTreeMap<BuildId, Build>,
    build_order: VecDeque<BuildId>,
    runs: HashMap<RunKey, Job>,
    run_order: VecDeque<RunKey>,
    compiles: VecDeque<Compile>,
    /// The crate and times of each, as one can be told twice.
    compile_keys: HashSet<(String, u64, u64, String)>,
    asks: VecDeque<Ask>,
    /// The builds that had a run on a lane.
    ran: HashSet<BuildId>,
    /// Finished compiles of which no run was seen, to ask whether the cache
    /// answered them.
    unsure: VecDeque<BuildId>,
    agents: BTreeSet<String>,
    gone: BTreeSet<String>,
    happened: VecDeque<Happened>,
    colors: HashMap<String, usize>,
}

impl Seen {
    fn say(&mut self, severity: Severity, text: String) {
        self.happened.push_back(Happened {
            at_ns: now_ns(),
            severity,
            text,
        });
        while self.happened.len() > MAX_HAPPENED {
            self.happened.pop_front();
        }
    }

    /// Take in a status of the settings' cluster, and say who came and went.
    fn take(&mut self, status: ClusterStatus) {
        // Oldest first, so that the oldest are dropped first.
        for summary in status.builds.iter().rev() {
            self.build(summary);
        }
        let first = self.status.is_none();
        let listed: BTreeSet<String> = status.agents.iter().map(|a| a.name.clone()).collect();
        for name in &listed {
            let back = self.gone.remove(name);
            if (self.agents.insert(name.clone()) || back) && !first {
                self.say(Severity::Info, format!("Agent {name} joined."));
            }
        }
        let gone: Vec<String> = self.agents.difference(&listed).cloned().collect();
        for name in gone {
            if self.gone.insert(name.clone()) {
                self.say(
                    Severity::Error,
                    format!("Agent {name} is no longer listed."),
                );
            }
        }
        let leader = self.status.as_ref().map(|s| &s.leader);
        if leader.is_some_and(|leader| *leader != status.leader) {
            let said = match &status.leader {
                Some(leader) => format!("{leader} leads now (term {}).", status.term),
                None => "No coordinator leads.".to_owned(),
            };
            self.say(Severity::Warning, said);
        }
        self.status = Some(status);
    }

    /// Take in a build as a status lists it.
    fn build(&mut self, summary: &BuildSummary) {
        let id = summary.build;
        let known = self.builds.get(&id);
        let was_done = known.is_some_and(|b| b.summary.done == b.summary.jobs);
        if summary.done == summary.jobs
            && !was_done
            && summary.failed == 0
            && summary.label.starts_with("rustc ")
        {
            self.unsure.push_back(id);
        }
        if let Some(known) = self.builds.get_mut(&id) {
            known.summary.clone_from(summary);
            return;
        }
        let build = Build {
            summary: summary.clone(),
            seen_ns: now_ns(),
            cached: false,
        };
        self.builds.insert(id, build);
        self.build_order.push_back(id);
        while self.build_order.len() > MAX_BUILDS {
            if let Some(old) = self.build_order.pop_front() {
                self.builds.remove(&old);
            }
        }
    }

    /// Take in one run of the lane history, new or changed.
    fn run(&mut self, run: LaneRun) {
        let key = RunKey {
            build: run.build,
            job: run.job.0,
            machine: run.machine,
            gpu: run.lane == LaneKind::Gpu,
            index: run.index,
            start_ns: run.start_ns,
        };
        let failed = run.succeeded == Some(false);
        let known = self.runs.get(&key);
        if failed && !known.is_some_and(|j| j.failed) {
            self.asks.push_back(Ask {
                key: key.clone(),
                tries: 0,
            });
        }
        self.ran.insert(run.build);
        if let Some(build) = self.builds.get_mut(&run.build) {
            // Its run came after the build was taken to need none.
            build.cached = false;
        }
        let title = if run.title.is_empty() {
            format!("job {}", run.job.0 + 1)
        } else {
            run.title
        };
        let job = Job {
            build: Some(run.build),
            job: run.job.0,
            label: run.label,
            machine: key.machine.clone(),
            gpu: key.gpu,
            index: run.index,
            run_ns: run.run_ns,
            failed,
            told: known.and_then(|j| j.told.clone()),
            ..Job::new(Place::Cluster, &title, run.start_ns, run.end_ns)
        };
        if self.runs.insert(key.clone(), job).is_none() {
            self.run_order.push_back(key);
            while self.run_order.len() > MAX_JOBS {
                if let Some(old) = self.run_order.pop_front() {
                    self.runs.remove(&old);
                    self.ran.remove(&old.build);
                }
            }
        }
    }

    fn compile(&mut self, note: CompileNote) {
        let compile = Compile::new(note);
        if !self.compile_keys.insert(compile.told_apart()) {
            return;
        }
        self.compiles.push_back(compile);
        while self.compiles.len() > MAX_COMPILES {
            if let Some(old) = self.compiles.pop_front() {
                self.compile_keys.remove(&old.told_apart());
            }
        }
    }

    /// Finished compiles that no run was seen of, at most `at_most`.
    fn unsure(&mut self, at_most: usize) -> Vec<BuildId> {
        let mut out = Vec::new();
        while out.len() < at_most {
            let Some(build) = self.unsure.pop_front() else {
                break;
            };
            if !self.ran.contains(&build) {
                out.push(build);
            }
        }
        out
    }
}

/// What the events of one job say of the run of it that started at `start_ns`.
/// A job runs more than once when an agent is lost or gives it up.
#[derive(Default)]
struct Reading {
    lines: VecDeque<String>,
    why: Option<String>,
    /// The part of its work the run had come to.
    step: Option<Step>,
    /// The run asked for was seen to start.
    mine: bool,
    /// A later run of the job was seen to start: this one ended with no result.
    again: bool,
}

fn cut(text: &str, at: usize) -> String {
    text.chars().take(at).collect()
}

impl Reading {
    /// Take in the next event of the job. `true` once no more can be said of
    /// the run.
    fn take(&mut self, event: Event, start_ns: u64) -> bool {
        match event.kind {
            EventKind::Started { .. } => {
                if self.mine && event.at_ns != start_ns {
                    self.again = true;
                    return true;
                }
                // What came before was of an earlier run.
                *self = Self {
                    mine: event.at_ns == start_ns,
                    ..Self::default()
                };
            }
            EventKind::Step(step) => self.step = Some(step),
            EventKind::Log(text) => {
                self.lines.push_back(cut(&text, MAX_LINE));
                if self.lines.len() > MAX_LINES {
                    self.lines.pop_front();
                }
            }
            EventKind::Finished(Outcome::Failed(why)) => {
                self.why = Some(cut(&why, MAX_WHY));
                return self.mine;
            }
            EventKind::Finished(_) => return self.mine,
        }
        false
    }

    fn told(mut self) -> Told {
        if self.why.is_none() {
            let said = self.lines.iter().rposition(|l| l.starts_with(GIVING_UP));
            if let Some(line) = said.and_then(|at| self.lines.remove(at)) {
                let why = &line[GIVING_UP.len()..];
                self.why = Some(format!("The agent gave it up: {why}"));
            }
        }
        let missing = self.why.is_none().then_some(match (self.again, self.step) {
            (false, _) => NO_REASON,
            (true, Some(Step::Run | Step::Upload)) => LOST,
            (true, _) => GIVEN_UP,
        });
        Told {
            why: self.why,
            lines: self.lines.into(),
            missing,
        }
    }
}

/// What `events`, all of one build, say of why a run failed.
fn why_failed(events: Vec<Event>, job: u32, start_ns: u64) -> Told {
    let mut reading = Reading::default();
    for event in events {
        if event.job.0 == job && reading.take(event, start_ns) {
            break;
        }
    }
    reading.told()
}

/// The output of the wanted build, as far as it has been read.
#[derive(Default)]
struct Reader {
    output: Output,
    after: u64,
    titles: Vec<String>,
}

impl Reader {
    fn read(&mut self, monitor: &Monitor, build: Option<BuildId>) {
        if self.output.build != build {
            *self = Self {
                output: Output {
                    build,
                    ..Default::default()
                },
                ..Default::default()
            };
        }
        let Some(build) = build else {
            return;
        };
        if self.titles.is_empty() {
            match monitor.build(build) {
                Ok(status) => self.titles = status.titles,
                Err(why) => {
                    // What was read before stays.
                    self.output.error = self.output.lines.is_none().then(|| {
                        if why == UNKNOWN {
                            FORGOTTEN_BUILD.to_owned()
                        } else {
                            why
                        }
                    });
                    return;
                }
            }
        }
        let Ok((events, after)) = monitor.events(build, self.after) else {
            return;
        };
        self.after = after;
        self.output.error = None;
        let lines = self.output.lines.get_or_insert_default();
        for event in events {
            let text = match event.kind {
                EventKind::Log(text) => text,
                EventKind::Finished(Outcome::Failed(why)) => why,
                _ => continue,
            };
            let job = event.job.0 as usize;
            let title = self.titles.get(job).filter(|title| !title.is_empty());
            let title = title.cloned().unwrap_or_else(|| format!("job {}", job + 1));
            lines.push((title, text));
        }
        let over = lines.len().saturating_sub(MAX_OUTPUT);
        lines.drain(..over);
    }
}

const FORGOTTEN_BUILD: &str = "The cluster no longer remembers this build (it keeps the latest \
                               128 finished ones), so what it wrote is gone.";

/// Where the next asking for the lane runs of a cell begins.
#[derive(Default)]
struct History {
    after: u64,
    term: u64,
}

pub struct Watch {
    config: Option<ClusterConfig>,
    monitor: Option<Monitor>,
    /// A connection of its own for what is asked of one build: a root sends
    /// such a request on to the cell that has the build, and the connection
    /// then stays there.
    detail: Option<Monitor>,
    cells: HashMap<String, Monitor>,
    /// By cell; "" is the settings' own cluster.
    history: HashMap<String, History>,
    /// Where the next asking for the compiles begins, when it is, and how long
    /// to wait if it fails.
    notes: (u64, Instant, Duration),
    seen: Seen,
    reader: Reader,
    system: sysinfo::System,
    /// What the last asking gave, of what is not kept in `seen`.
    last: Data,
}

impl Watch {
    pub fn new() -> Self {
        Self {
            config: None,
            monitor: None,
            detail: None,
            cells: HashMap::new(),
            history: HashMap::new(),
            notes: (0, Instant::now(), NOTES_AGAIN.0),
            seen: Seen::default(),
            reader: Reader::default(),
            system: sysinfo::System::new(),
            last: Data::default(),
        }
    }

    /// Ask for everything that is wanted, and say what is known then. Blocks.
    pub fn poll(&mut self, wants: &Wants) -> Data {
        // The settings may have changed since the last asking.
        let config = pulsar_nebula::cluster_config();
        let known = self.config.as_ref().zip(config.as_ref());
        let same = known
            .is_some_and(|(a, b)| a.coordinators == b.coordinators && a.submit_key == b.submit_key);
        if !same {
            let system = std::mem::take(&mut self.system);
            *self = Self {
                config,
                system,
                ..Self::new()
            };
        }
        self.last.lost = self.ask(wants).err();
        self.data()
    }

    fn ask(&mut self, wants: &Wants) -> Result<(), String> {
        let Some(mut config) = self.config.clone() else {
            return Err("no cluster is configured".to_owned());
        };
        config.patience = PATIENCE;
        let monitor = match self.monitor.take() {
            Some(monitor) => monitor,
            None => Monitor::connect(config.clone())?,
        };
        // A monitor that fails is dropped, and the next poll connects anew.
        let status = monitor.status()?;
        if self.last.set.number != status.set || self.seen.status.is_none() {
            self.last.set = monitor.plugins()?;
        }
        let builders: Vec<_> = pulsar_nebula::installed()
            .builders
            .into_iter()
            .map(|b| b.builder)
            .collect();
        self.last.check = (!builders.is_empty()).then(|| monitor.check_build(builders));
        self.last.agents.clone_from(&status.agents);
        let cells = status.cells.clone();
        let own_cell = status.cell.clone();
        let term = status.term;
        self.seen.take(status);
        let mut caught_up = self.ask_history("", &monitor, term);

        self.last.silent.clear();
        self.cells.retain(|name, _| wants.cells.contains(name));
        for cell in cells {
            if !wants.cells.contains(&cell.name) || own_cell.as_ref() == Some(&cell.name) {
                continue;
            }
            let asked = match self.cells.remove(&cell.name) {
                Some(asked) => Ok(asked),
                None => monitor.cell(cell.coordinators.clone()),
            };
            let status = asked.and_then(|asked| Ok((asked.status()?, asked)));
            match status {
                Ok((status, asked)) => {
                    for summary in status.builds.iter().rev() {
                        self.seen.build(summary);
                    }
                    self.last
                        .agents
                        .extend(status.agents.into_iter().map(|mut agent| {
                            agent.name = in_cell(&cell.name, &agent.name);
                            agent
                        }));
                    caught_up &= self.ask_history(&cell.name, &asked, status.term);
                    self.cells.insert(cell.name, asked);
                }
                Err(why) => self.last.silent.push((cell.name, why)),
            }
        }
        self.ask_notes(&monitor);
        self.monitor = Some(monitor);

        let detail = match self.detail.take() {
            Some(detail) => detail,
            None => Monitor::connect(config)?,
        };
        self.ask_why(&detail);
        // Only once every run the cluster told of is here.
        if caught_up {
            self.ask_cached(&detail);
        }
        self.reader.read(&detail, wants.output);
        self.detail = Some(detail);
        Ok(())
    }

    /// Ask what ran on the lanes of a cell. `true` when there is no more.
    fn ask_history(&mut self, cell: &str, monitor: &Monitor, term: u64) -> bool {
        let history = self.history.entry(cell.to_owned()).or_default();
        // A new leader numbers the history from its own start.
        if history.term != term {
            *history = History { after: 0, term };
        }
        for _ in 0..PAGES {
            let Ok((runs, next)) = monitor.history(history.after) else {
                return false;
            };
            history.after = next;
            if runs.is_empty() {
                return true;
            }
            for mut run in runs {
                if !cell.is_empty() {
                    run.machine = in_cell(cell, &run.machine);
                }
                self.seen.run(run);
            }
        }
        false
    }

    /// Ask for the compiles that ran on no agent. A cluster that does not know
    /// them closes the connection, so it is asked less and less.
    fn ask_notes(&mut self, monitor: &Monitor) {
        let (after, when, wait) = self.notes;
        if Instant::now() < when {
            return;
        }
        self.notes = match monitor.notes(after) {
            Ok((notes, next)) => {
                for note in notes {
                    self.seen.compile(note);
                }
                (next, when, NOTES_AGAIN.0)
            }
            Err(_) => {
                let next = (wait * 2).min(NOTES_AGAIN.1);
                (after, Instant::now() + wait, next)
            }
        };
    }

    /// Ask for the reasons of the runs that just failed, at once: a cluster
    /// soon forgets a finished build.
    fn ask_why(&mut self, monitor: &Monitor) {
        let count = self.seen.asks.len().min(ASKED_AT_ONCE);
        let asks: Vec<Ask> = self.seen.asks.drain(..count).collect();
        if asks.is_empty() {
            return;
        }
        let builds: Vec<BuildId> = asks.iter().map(|ask| ask.key.build).collect();
        for (ask, events) in asks.into_iter().zip(monitor.told(&builds)) {
            let told = match events {
                Ok(events) => why_failed(events, ask.key.job, ask.key.start_ns),
                Err(why) if why == UNKNOWN => Told {
                    missing: Some(FORGOTTEN),
                    ..Default::default()
                },
                Err(_) if ask.tries + 1 < TRIES => {
                    self.seen.asks.push_back(Ask {
                        tries: ask.tries + 1,
                        ..ask
                    });
                    continue;
                }
                Err(_) => Told {
                    missing: Some(NO_ANSWER),
                    ..Default::default()
                },
            };
            if let Some(job) = self.seen.runs.get_mut(&ask.key) {
                job.told = Some(told);
            }
        }
    }

    /// A compile that finished with no run on a lane was answered by the cache,
    /// or its run is not in the history: ask which, while the cluster
    /// remembers it.
    fn ask_cached(&mut self, monitor: &Monitor) {
        let builds = self.seen.unsure(ASKED_AT_ONCE * 4);
        if builds.is_empty() {
            return;
        }
        let cached = |job: &JobState| {
            matches!(
                job,
                JobState::Done {
                    outcome: Outcome::Cached,
                    ..
                }
            )
        };
        for status in monitor.builds(&builds).into_iter().flatten() {
            if !status.jobs.is_empty() && status.jobs.iter().all(cached) {
                if let Some(build) = self.seen.builds.get_mut(&status.build) {
                    build.cached = true;
                }
            }
        }
    }

    /// What is known now, with what this editor knows of its own builds.
    fn data(&mut self) -> Data {
        let now = now_ns();
        let seen = &self.seen;
        let mut runs: Vec<Job> = seen.runs.values().cloned().collect();
        runs.sort_by_key(|job| job.start_ns);
        here::rename(&here().named(), &mut runs);
        let mut mine = here::merge(here().units(), &mut runs, now);
        if let Some(cargo) = here().compiling() {
            here::take_in_running(&cargo, &mut runs, now);
        }
        mine.sort_by_key(|job| job.start_ns);
        self.system.refresh_cpu_usage();
        let cores = self.system.cpus().iter();
        let lanes = pulsar_nebula::local().lanes();
        let data = Data::new(
            Facts {
                data: Data {
                    answered: here().answered(),
                    status: seen.status.clone(),
                    gone: seen.gone.iter().cloned().collect(),
                    builds: seen
                        .build_order
                        .iter()
                        .filter_map(|id| seen.builds.get(id).cloned())
                        .collect(),
                    compiles: seen.compiles.iter().cloned().collect(),
                    happened: seen.happened.iter().cloned().collect(),
                    colors: seen.colors.clone(),
                    output: self.reader.output.clone(),
                    ..self.last.clone()
                },
                runs,
                here: mine,
                machine: ThisMachine {
                    cores: cores.map(|c| c.cpu_usage().round() as u8).collect(),
                    cpu_lanes: lanes.cpu,
                    gpu_lanes: lanes.gpu,
                },
            },
            now,
        );
        self.seen.colors.clone_from(&data.colors);
        data
    }
}

/// What an agent of another cell than the settings' is called.
fn in_cell(cell: &str, agent: &str) -> String {
    format!("{cell} / {agent}")
}

#[cfg(test)]
mod tests {
    use pulsar_nebula::proto::{JobId, MachineId};

    use super::*;

    fn event(at_ns: u64, kind: EventKind) -> Event {
        Event {
            seq: at_ns,
            at_ns,
            job: JobId(0),
            kind,
        }
    }

    fn started(at_ns: u64) -> Event {
        let kind = EventKind::Started {
            machine: MachineId(0),
            lane: LaneKind::Cpu,
            index: 0,
        };
        event(at_ns, kind)
    }

    #[test]
    fn a_run_given_up_is_told_apart_from_the_one_that_followed() {
        let events = || {
            vec![
                started(10),
                event(11, EventKind::Step(Step::Fetch)),
                started(20),
                event(21, EventKind::Step(Step::Fetch)),
                event(
                    22,
                    EventKind::Log("giving the job up: nobody holds it".into()),
                ),
                started(30),
                event(31, EventKind::Step(Step::Run)),
                event(32, EventKind::Log("rustc exited with 1".into())),
                event(
                    33,
                    EventKind::Finished(Outcome::Failed("no such linker".into())),
                ),
            ]
        };
        let first = why_failed(events(), 0, 10);
        assert_eq!((first.why, first.missing), (None, Some(GIVEN_UP)));
        let second = why_failed(events(), 0, 20);
        let gave_up = "The agent gave it up: nobody holds it";
        assert_eq!(second.why.as_deref(), Some(gave_up));
        assert!(second.lines.is_empty());
        let third = why_failed(events(), 0, 30);
        assert_eq!(third.why.as_deref(), Some("no such linker"));
        assert_eq!(third.lines, ["rustc exited with 1"]);
    }

    fn run(build: BuildId, end_ns: Option<u64>, succeeded: Option<bool>) -> LaneRun {
        LaneRun {
            machine: "windows-1".to_owned(),
            lane: LaneKind::Cpu,
            index: 3,
            build,
            job: JobId(0),
            label: "rustc syn".to_owned(),
            title: "rustc syn".to_owned(),
            start_ns: 10,
            run_ns: Some(20),
            end_ns,
            succeeded,
        }
    }

    #[test]
    fn a_run_told_again_when_it_ends_is_one_and_its_failure_is_asked_about_once() {
        let build = BuildId::new();
        let mut seen = Seen::default();
        seen.run(run(build, None, None));
        assert!(seen.asks.is_empty());
        seen.run(run(build, Some(30), Some(false)));
        seen.run(run(build, Some(30), Some(false)));
        assert_eq!((seen.runs.len(), seen.asks.len()), (1, 1));
        let job = seen.runs.values().next().unwrap();
        assert_eq!(
            (job.run_ns, job.end_ns, job.failed),
            (Some(20), Some(30), true)
        );
    }

    #[test]
    fn only_a_compile_with_no_run_is_asked_about_the_cache() {
        let summary = |done| BuildSummary {
            build: BuildId::new(),
            label: "rustc ui".into(),
            set: 0,
            jobs: 1,
            done,
            failed: 0,
        };
        let (ran, not) = (summary(0), summary(1));
        let mut seen = Seen::default();
        seen.build(&ran);
        seen.build(&not);
        seen.run(run(ran.build, Some(2), Some(true)));
        seen.build(&BuildSummary { done: 1, ..ran });
        assert_eq!(seen.unsure(8), [not.build]);
        assert!(seen.unsure(8).is_empty(), "asked once");
    }

    #[test]
    fn who_comes_and_goes_is_said_after_the_first_answer() {
        let status = |names: &[&str]| ClusterStatus {
            agents: names
                .iter()
                .map(|n| super::super::model::tests::agent(n))
                .collect(),
            ..Default::default()
        };
        let mut seen = Seen::default();
        seen.take(status(&["a", "b"]));
        assert!(seen.happened.is_empty());
        seen.take(status(&["a", "c"]));
        seen.take(status(&["a", "c"]));
        let said: Vec<_> = seen.happened.iter().map(|h| h.text.as_str()).collect();
        assert_eq!(said, ["Agent c joined.", "Agent b is no longer listed."]);
        assert!(seen.gone.contains("b"));
        seen.take(status(&["a", "b", "c"]));
        assert!(seen.gone.is_empty());
    }
}
