//! What is asked of the cluster, and the asking. A [`Watch`] lives on the
//! background executor: it keeps the connections, and reads job detail only
//! for what the window has open.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Duration;

use pulsar_nebula::cluster::Monitor;
use pulsar_nebula::proto::wire::{BuildSummary, CheckAnswer, ClusterStatus, LaneRun};
use pulsar_nebula::proto::{BuildId, EventKind, JobId, LaneKind, Outcome, SetInfo, Step};
use pulsar_nebula::ClusterConfig;

use crate::view::now_ns;

/// How long a request of the window waits for a leader: short, so that a
/// cluster that is gone is said soon.
const PATIENCE: Duration = Duration::from_secs(3);
/// How long the lanes remember a job that ended.
pub const HISTORY_NS: u64 = 30 * 60 * 1_000_000_000;
/// The most answers about the lanes that one asking waits for. The rest is
/// asked for the next time.
const ANSWERS: usize = 8;
/// The most lines kept of a build's output.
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
    /// The part of a build it is, as the colours tell it ([`stage_of`]).
    pub stage: String,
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

/// The part of a build that a job is, by its kind ("cook.texture"; "" when it
/// is not known) and its title.
pub fn stage_of(kind: &str, title: &str) -> String {
    let (kind, _) = kind.split_once('.').unwrap_or((kind, ""));
    let (named, _) = title.split_once(": ").unwrap_or(("", title));
    match (kind, named) {
        (_, "Link") => "Linking",
        ("cook" | "bake", _) | (_, "Cook" | "Level" | "Asset") => "Cooking",
        _ if title.starts_with("Cook ") => "Cooking",
        ("pack", _) | (_, "Pack") => "Packing",
        (_, "Build script" | "Run build script" | "Build script check") => "Build scripts",
        (_, "Scripts" | "Class") => "Scripts",
        ("rust" | "cargo" | "crate", _) => "Compiling",
        (_, "Crate" | "Proc macro" | "Compile") => "Compiling",
        _ if title.starts_with("rustc ") || title.starts_with("cargo ") => "Compiling",
        (_, "") => "Other",
        (_, named) => named,
    }
    .to_owned()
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
    /// How busy each core of this machine is, 0 to 100.
    pub here_cores: Vec<u8>,
    /// How many of this editor's jobs ended, and how many of those the cache
    /// answered.
    pub here_ended: (usize, usize),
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

/// What a cell told of its lanes, by what names one run of a job.
#[derive(Default)]
struct Runs {
    after: u64,
    told: HashMap<(BuildId, JobId, String, u64), LaneRun>,
}

impl Runs {
    /// Ask for what is new.
    fn ask(&mut self, monitor: &Monitor) {
        for _ in 0..ANSWERS {
            let Ok((runs, next)) = monitor.history(self.after) else {
                return;
            };
            if runs.is_empty() {
                return;
            }
            self.after = next;
            self.take_in(runs);
        }
    }

    fn take_in(&mut self, runs: Vec<LaneRun>) {
        for run in runs {
            let key = (run.build, run.job, run.machine.clone(), run.start_ns);
            self.told.insert(key, run);
        }
    }

    /// Forget what ended before `since_ns`.
    fn forget_before(&mut self, since_ns: u64) {
        self.told
            .retain(|_, run| run.end_ns.is_none_or(|end| end >= since_ns));
    }
}

/// A run as the lanes draw it.
fn lane_job(run: &LaneRun) -> LaneJob {
    LaneJob {
        stage: stage_of("", &run.title),
        build: run.label.clone(),
        title: if run.title.is_empty() {
            job_name(&[], run.job)
        } else {
            run.title.clone()
        },
        kind: run.lane,
        index: run.index,
        since_ns: run.start_ns,
        run_ns: run.run_ns,
        end_ns: run.end_ns,
        failed: run.succeeded == Some(false),
        step: None,
        kept: None,
    }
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
    /// By cell; "" without cells.
    runs: HashMap<String, Runs>,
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
            runs: HashMap::new(),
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
            self.runs.clear();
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

    /// Ask the cells with an open machine which job is or was on which lane.
    fn place(&mut self, own: &Monitor, wants: &Wants, snapshot: &mut Snapshot) {
        let mut jobs: HashMap<(String, String), Vec<LaneJob>> = wants
            .machines
            .iter()
            .map(|key| (key.clone(), Vec::new()))
            .collect();
        let mut past = jobs.clone();
        let since = now_ns().saturating_sub(HISTORY_NS);
        let cells: HashSet<&str> = wants.machines.iter().map(|(c, _)| c.as_str()).collect();
        self.runs.retain(|cell, _| cells.contains(cell.as_str()));
        for &cell in &cells {
            if snapshot.agents(cell).is_none() {
                continue;
            }
            let runs = self.runs.entry(cell.to_owned()).or_default();
            runs.ask(self.cells.get(cell).unwrap_or(own));
            runs.forget_before(since);
            for run in runs.told.values() {
                let of = match run.end_ns {
                    Some(_) => &mut past,
                    None => &mut jobs,
                };
                if let Some(list) = of.get_mut(&(cell.to_owned(), run.machine.clone())) {
                    list.push(lane_job(run));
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
    use super::*;

    #[test]
    fn a_run_told_again_when_it_ends_is_one_and_is_forgotten_when_old() {
        let build = BuildId::new();
        let run = |end_ns, succeeded| LaneRun {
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
        };
        let mut runs = Runs::default();
        runs.take_in(vec![run(None, None)]);
        assert!(!lane_job(&runs.told.values().next().unwrap().clone()).failed);
        runs.take_in(vec![run(Some(30), Some(false))]);
        assert_eq!(runs.told.len(), 1);
        let job = lane_job(runs.told.values().next().unwrap());
        assert_eq!((job.since_ns, job.end_ns, job.failed), (10, Some(30), true));
        assert_eq!(job.run_ns, Some(20), "when it had its inputs");
        runs.forget_before(30);
        assert_eq!(runs.told.len(), 1);
        runs.forget_before(31);
        assert!(runs.told.is_empty());
    }

    #[test]
    fn a_job_is_a_part_of_its_build_by_its_kind_or_its_title() {
        for (kind, title, stage) in [
            ("cook.texture", "Texture: wall.png", "Cooking"),
            ("pack.content", "Pack the content", "Packing"),
            ("cargo.build", "cargo build", "Compiling"),
            ("", "rustc syn", "Compiling"),
            ("cargo.unit", "Link: my_game", "Linking"),
            ("cargo.unit", "Build script: ring", "Build scripts"),
            (
                "compile.script",
                "Run build script: ring 0.17",
                "Build scripts",
            ),
            ("compile.crate", "Proc macro: serde_derive", "Compiling"),
            ("package.class", "Class: Player", "Scripts"),
            ("package.level", "Level: default", "Cooking"),
            ("ui.cook_widget", "Cook ui/HUD.widget", "Cooking"),
            ("cargo.unit", "Crate: serde", "Compiling"),
            ("", "Lightmap: Courtyard", "Lightmap"),
            ("", "something", "Other"),
        ] {
            assert_eq!(stage_of(kind, title), stage, "{kind} {title}");
        }
    }

    #[test]
    fn a_job_is_named_by_its_title_and_numbered_without_one() {
        let titles = ["Lightmap: Yard".to_owned(), String::new()];
        assert_eq!(job_name(&titles, JobId(0)), "Lightmap: Yard");
        assert_eq!(job_name(&titles, JobId(1)), "job 2");
        assert_eq!(job_name(&titles, JobId(2)), "job 3");
    }
}
