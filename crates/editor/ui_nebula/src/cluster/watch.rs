//! What is asked of the cluster, and the asking. A [`Watch`] lives on the
//! background executor: it keeps the connections, and reads job detail only
//! for what the window has open.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::time::Duration;

use pulsar_nebula::cluster::Monitor;
use pulsar_nebula::proto::wire::{BuildSummary, CheckAnswer, ClusterStatus};
use pulsar_nebula::proto::{BuildId, Event, EventKind, JobId, LaneKind, Outcome, SetInfo, Step};
use pulsar_nebula::ClusterConfig;

use crate::view::now_ns;

/// How long a request of the window waits for a leader: short, so that a
/// cluster that is gone is said soon.
const PATIENCE: Duration = Duration::from_secs(3);
/// The most unfinished builds whose jobs are placed on lanes.
const PLACED_BUILDS: usize = 64;
/// The most finished builds whose events are read in one asking, so that a
/// cluster with a long past is taken in over several.
const PAST_BUILDS: usize = 20;
/// The longest the lanes look back.
pub const HISTORY_NS: u64 = 30 * 60 * 1_000_000_000;
/// The most ended jobs of one build that are kept.
const KEPT_SPANS: usize = 5_000;
/// The most lines of a build's output that are kept.
const LOG_LINES: usize = 5_000;

/// What the window has open.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wants {
    pub cells: HashSet<String>,
    /// Machines whose lanes are shown, by cell ("" without cells) and name.
    pub machines: HashSet<(String, String)>,
    /// The build whose output is shown.
    pub log: Option<BuildId>,
}

/// A job on a lane of a machine.
#[derive(Clone, Debug, PartialEq)]
pub struct LaneJob {
    pub build: String,
    /// The job's title ([`job_name`]).
    pub title: String,
    pub kind: LaneKind,
    pub index: u32,
    pub since_ns: u64,
    /// When it had its inputs and began the work itself.
    pub run_ns: Option<u64>,
    /// When it ended; `None` while it runs.
    pub end_ns: Option<u64>,
    pub failed: bool,
    pub step: Option<Step>,
    /// Why it was not given to the cluster, when that is known.
    pub kept: Option<String>,
}

impl LaneJob {
    pub fn enter(&mut self, step: Step, at_ns: u64) {
        self.step = Some(step);
        if step == Step::Run {
            self.run_ns = Some(at_ns);
        }
    }

    pub fn end(&mut self, at_ns: u64, failed: bool) {
        self.end_ns = Some(at_ns.max(self.since_ns));
        self.failed = failed;
        self.step = None;
    }
}

/// The cluster as it was last asked.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// What the coordinators the settings name say of themselves.
    pub status: ClusterStatus,
    /// The other cells that are open, as their own coordinators say.
    pub cells: BTreeMap<String, Result<ClusterStatus, String>>,
    pub set: SetInfo,
    /// Whether the cluster would run the builders this editor has; `None`
    /// when it has none.
    pub check: Option<Result<CheckAnswer, String>>,
    /// Agents that were listed earlier and are no longer, by cell and name. A
    /// coordinator forgets an agent it loses.
    pub gone: Vec<(String, String)>,
    /// The running jobs of the open machines, by cell and machine name.
    pub jobs: HashMap<(String, String), Vec<LaneJob>>,
    /// Their jobs that ended within [`HISTORY_NS`], oldest first.
    pub past: HashMap<(String, String), Vec<LaneJob>>,
    /// This editor's jobs on this machine, oldest first.
    pub here: Vec<LaneJob>,
    /// The output of the wanted build: job titles and lines.
    pub log: Vec<(String, String)>,
}

impl Snapshot {
    /// The status that lists the agents of `cell` ("" without cells).
    pub fn cell(&self, cell: &str) -> Option<&Result<ClusterStatus, String>> {
        self.cells.get(cell)
    }

    /// The agents of `cell`, once they are known.
    pub fn agents(&self, cell: &str) -> Option<&ClusterStatus> {
        if self.own(cell) {
            Some(&self.status)
        } else {
            self.cell(cell)?.as_ref().ok()
        }
    }

    /// Whether the settings' coordinators list the agents of `cell` themselves.
    pub fn own(&self, cell: &str) -> bool {
        self.status.cells.is_empty() || self.status.cell.as_deref() == Some(cell)
    }

    /// Every status that is known: the settings' and the open cells'.
    pub fn statuses(&self) -> impl Iterator<Item = (&str, &ClusterStatus)> {
        let own = self.status.cell.as_deref().unwrap_or("");
        std::iter::once((own, &self.status)).chain(
            self.cells
                .iter()
                .filter_map(|(name, status)| Some((name.as_str(), status.as_ref().ok()?))),
        )
    }

    /// The builds of every known status, unfinished first.
    pub fn builds(&self) -> Vec<&BuildSummary> {
        let mut seen = HashSet::new();
        let mut builds: Vec<_> = self
            .statuses()
            .flat_map(|(_, status)| status.builds.iter())
            .filter(|b| seen.insert(b.build))
            .collect();
        builds.sort_by_key(|b| b.done >= b.jobs);
        builds
    }
}

/// The title of job `job` among a build's `titles`, else its number.
fn job_name(titles: &[String], job: JobId) -> String {
    match titles.get(job.0 as usize) {
        Some(title) if !title.is_empty() => title.clone(),
        _ => format!("job {}", job.0 + 1),
    }
}

/// The jobs of one build that have a lane, told from its events.
#[derive(Default)]
struct Placed {
    cell: String,
    after: u64,
    machines: Vec<String>,
    titles: Vec<String>,
    running: HashMap<JobId, (u32, LaneJob)>,
    ended: VecDeque<(u32, LaneJob)>,
    /// The build was finished when it was last read: nothing more will come.
    complete: bool,
}

/// The agents seen since the window connected, to say which have gone.
#[derive(Default)]
pub struct Seen(BTreeSet<(String, String)>);

impl Seen {
    /// Take in the agents that `cell` lists now; those of it that it no
    /// longer lists are returned.
    pub fn gone(&mut self, cell: &str, listed: &ClusterStatus) -> Vec<(String, String)> {
        let now: HashSet<&str> = listed.agents.iter().map(|a| a.name.as_str()).collect();
        self.0
            .extend(now.iter().map(|name| (cell.to_owned(), (*name).to_owned())));
        self.0
            .iter()
            .filter(|(of, name)| of == cell && !now.contains(name.as_str()))
            .cloned()
            .collect()
    }
}

impl Placed {
    /// Take in what happened in `build` since the last time.
    fn take_in(&mut self, monitor: &Monitor, build: &BuildSummary) {
        let Ok((events, after)) = monitor.events(build.build, self.after) else {
            return;
        };
        self.after = after;
        let starts = events
            .iter()
            .any(|e| matches!(e.kind, EventKind::Started { .. }));
        if starts && self.titles.is_empty() {
            let Ok(status) = monitor.build(build.build) else {
                // Read these again once the jobs have names.
                self.after = 0;
                return;
            };
            self.machines = status.machines;
            self.titles = status.titles;
        }
        for event in events {
            // A machine that joined the build later has no name yet.
            if let EventKind::Started { machine, .. } = event.kind {
                if machine.0 as usize >= self.machines.len() {
                    if let Ok(status) = monitor.build(build.build) {
                        self.machines = status.machines;
                    }
                }
            }
            self.apply(&build.label, event);
        }
        self.complete = build.done >= build.jobs;
    }

    fn apply(&mut self, label: &str, event: Event) {
        match event.kind {
            EventKind::Started {
                machine,
                lane,
                index,
            } => {
                let job = LaneJob {
                    build: label.to_owned(),
                    title: job_name(&self.titles, event.job),
                    kind: lane,
                    index,
                    since_ns: event.at_ns,
                    run_ns: None,
                    end_ns: None,
                    failed: false,
                    step: None,
                    kept: None,
                };
                // A job that starts again was given to another machine: what
                // the first did of it is not told, so it is not drawn.
                self.running.insert(event.job, (machine.0, job));
            }
            EventKind::Step(step) => {
                if let Some((_, job)) = self.running.get_mut(&event.job) {
                    job.enter(step, event.at_ns);
                }
            }
            EventKind::Finished(outcome) => {
                if let Some((machine, mut job)) = self.running.remove(&event.job) {
                    job.end(event.at_ns, matches!(outcome, Outcome::Failed(_)));
                    if self.ended.len() == KEPT_SPANS {
                        self.ended.pop_front();
                    }
                    self.ended.push_back((machine, job));
                }
            }
            EventKind::Log(_) => {}
        }
    }

    /// Forget what ended before `since_ns`.
    fn forget_before(&mut self, since_ns: u64) {
        self.ended
            .retain(|(_, job)| job.end_ns.is_some_and(|end| end >= since_ns));
    }
}

/// The output of the wanted build, as far as it has been read.
#[derive(Default)]
struct Log {
    build: Option<BuildId>,
    after: u64,
    titles: Vec<String>,
    lines: Vec<(String, String)>,
}

pub struct Watch {
    config: ClusterConfig,
    monitor: Option<Monitor>,
    /// A connection of its own for what is asked of one build: a root sends
    /// such a request on to the cell that has the build, and the connection
    /// then stays there.
    detail: Option<Monitor>,
    cells: HashMap<String, Monitor>,
    placed: HashMap<BuildId, Placed>,
    seen: Seen,
    log: Log,
}

impl Watch {
    pub fn new(mut config: ClusterConfig) -> Self {
        config.patience = PATIENCE;
        Self {
            config,
            monitor: None,
            detail: None,
            cells: HashMap::new(),
            placed: HashMap::new(),
            seen: Seen::default(),
            log: Default::default(),
        }
    }

    /// Whether this watch asks the cluster that `config` names.
    pub fn asks(&self, config: &ClusterConfig) -> bool {
        self.config.coordinators == config.coordinators
            && self.config.submit_key == config.submit_key
    }

    /// Ask for everything that is wanted. Blocks.
    pub fn poll(&mut self, wants: &Wants) -> Result<Snapshot, String> {
        let monitor = match self.monitor.take() {
            Some(monitor) => monitor,
            None => Monitor::connect(self.config.clone())?,
        };
        // A monitor that fails is dropped, and the next poll connects anew.
        let status = monitor.status()?;
        let mut snapshot = Snapshot {
            set: monitor.plugins()?,
            status,
            ..Default::default()
        };
        let builders: Vec<_> = pulsar_nebula::installed()
            .builders
            .into_iter()
            .map(|b| b.builder)
            .collect();
        if !builders.is_empty() {
            snapshot.check = Some(monitor.check_build(builders));
        }
        self.ask_cells(&monitor, wants, &mut snapshot);
        snapshot.gone = snapshot
            .statuses()
            .flat_map(|(cell, status)| self.seen.gone(cell, status))
            .collect();
        if wants.machines.is_empty() && wants.log.is_none() {
            self.placed.clear();
            self.log = Default::default();
        } else {
            let detail = match self.detail.take() {
                Some(detail) => detail,
                None => Monitor::connect(self.config.clone())?,
            };
            self.place(&detail, wants, &mut snapshot);
            self.read_log(&detail, wants.log);
            self.detail = Some(detail);
        }
        snapshot.log = self.log.lines.clone();
        self.monitor = Some(monitor);
        Ok(snapshot)
    }

    fn ask_cells(&mut self, monitor: &Monitor, wants: &Wants, snapshot: &mut Snapshot) {
        self.cells.retain(|name, _| wants.cells.contains(name));
        let cells = snapshot.status.cells.clone();
        for cell in cells {
            if !wants.cells.contains(&cell.name) || snapshot.own(&cell.name) {
                continue;
            }
            let asked = match self.cells.remove(&cell.name) {
                Some(asked) => Ok(asked),
                None => monitor.cell(cell.coordinators.clone()),
            };
            let status = asked.and_then(|asked| {
                let status = asked.status()?;
                self.cells.insert(cell.name.clone(), asked);
                Ok(status)
            });
            snapshot.cells.insert(cell.name, status);
        }
    }

    /// Follow the builds of the cells with an open machine, to know which job
    /// is or was on which lane of it. A cell is asked for its own builds, so
    /// that the jobs it borrowed from another are told too.
    fn place(&mut self, own: &Monitor, wants: &Wants, snapshot: &mut Snapshot) {
        let mut jobs: HashMap<(String, String), Vec<LaneJob>> = wants
            .machines
            .iter()
            .map(|key| (key.clone(), Vec::new()))
            .collect();
        let mut past = jobs.clone();
        let since = now_ns().saturating_sub(HISTORY_NS);
        let cells: HashSet<&str> = wants.machines.iter().map(|(c, _)| c.as_str()).collect();
        // The builds the cluster still knows.
        let mut known = HashSet::new();
        for &cell in &cells {
            let Some(status) = snapshot.agents(cell) else {
                continue;
            };
            let monitor = self.cells.get(cell).unwrap_or(own);
            let unfinished = status.builds.iter().filter(|b| b.done < b.jobs);
            let mut read: Vec<&BuildSummary> = unfinished.take(PLACED_BUILDS).collect();
            let finished = status.builds.iter().filter(|b| b.done >= b.jobs);
            read.extend(
                finished
                    .filter(|b| !self.placed.get(&b.build).is_some_and(|p| p.complete))
                    .take(PAST_BUILDS),
            );
            known.extend(status.builds.iter().map(|b| b.build));
            for build in read {
                let placed = self.placed.entry(build.build).or_default();
                placed.cell = cell.to_owned();
                placed.take_in(monitor, build);
            }
        }
        // A build the cluster forgot keeps what it did until that is too old.
        self.placed.retain(|build, placed| {
            placed.forget_before(since);
            if !known.contains(build) {
                placed.running.clear();
            }
            known.contains(build) || !placed.ended.is_empty()
        });
        for placed in self.placed.values() {
            let key = |machine: u32| {
                let name = placed.machines.get(machine as usize)?;
                Some((placed.cell.clone(), name.clone()))
            };
            for (machine, job) in placed.running.values() {
                if let Some(list) = key(*machine).and_then(|key| jobs.get_mut(&key)) {
                    list.push(job.clone());
                }
            }
            for (machine, job) in &placed.ended {
                if let Some(list) = key(*machine).and_then(|key| past.get_mut(&key)) {
                    list.push(job.clone());
                }
            }
        }
        for list in past.values_mut() {
            list.sort_by_key(|job| job.since_ns);
        }
        snapshot.jobs = jobs;
        snapshot.past = past;
    }

    fn read_log(&mut self, monitor: &Monitor, build: Option<BuildId>) {
        if self.log.build != build {
            self.log = Log {
                build,
                ..Default::default()
            };
        }
        let Some(build) = build else {
            return;
        };
        // A build the cluster has forgotten has no more to say.
        let Ok((events, after)) = monitor.events(build, self.log.after) else {
            return;
        };
        let log = &mut self.log;
        log.after = after;
        if log.titles.is_empty() && !events.is_empty() {
            if let Ok(status) = monitor.build(build) {
                log.titles = status.titles;
            }
        }
        for event in events {
            let line = match event.kind {
                EventKind::Log(line) => line,
                EventKind::Finished(Outcome::Failed(why)) => format!("failed: {why}"),
                _ => continue,
            };
            log.lines.push((job_name(&log.titles, event.job), line));
        }
        let over = log.lines.len().saturating_sub(LOG_LINES);
        log.lines.drain(..over);
    }
}

#[cfg(test)]
mod tests {
    use pulsar_nebula::proto::MachineId;

    use super::*;

    fn event(job: u32, at_ns: u64, kind: EventKind) -> Event {
        Event {
            seq: at_ns,
            at_ns,
            job: JobId(job),
            kind,
        }
    }

    #[test]
    fn an_ended_job_stays_on_its_lane_until_it_is_too_old() {
        let mut placed = Placed {
            titles: vec!["Compile: serde".to_owned()],
            ..Default::default()
        };
        let started = EventKind::Started {
            machine: MachineId(0),
            lane: LaneKind::Cpu,
            index: 1,
        };
        placed.apply("game", event(0, 10, started));
        assert_eq!(placed.running.len(), 1);
        let failed = EventKind::Finished(Outcome::Failed("no".to_owned()));
        placed.apply("game", event(0, 30, failed));
        assert!(placed.running.is_empty());
        let (machine, job) = &placed.ended[0];
        assert_eq!((*machine, job.title.as_str()), (0, "Compile: serde"));
        assert_eq!((job.since_ns, job.end_ns, job.failed), (10, Some(30), true));
        placed.forget_before(30);
        assert_eq!(placed.ended.len(), 1);
        placed.forget_before(31);
        assert!(placed.ended.is_empty());
    }

    #[test]
    fn a_job_is_named_by_its_title_and_numbered_without_one() {
        let titles = ["Lightmap: Yard".to_owned(), String::new()];
        assert_eq!(job_name(&titles, JobId(0)), "Lightmap: Yard");
        assert_eq!(job_name(&titles, JobId(1)), "job 2");
        assert_eq!(job_name(&titles, JobId(2)), "job 3");
    }
}
