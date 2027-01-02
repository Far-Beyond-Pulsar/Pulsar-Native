//! What the cluster and `nebula-rustc` told, and what follows from it. Only
//! what they said is kept; nothing here is made up. `nebula-web`, the page a
//! coordinator serves, draws the same conclusions in its `data.js`: keep the
//! two the same.

use std::collections::{BTreeMap, HashMap, HashSet};

use pulsar_nebula::proto::wire::{
    AgentStatus, BuildSummary, CheckAnswer, ClusterStatus, CompileNote, RefusedPlugin,
};
use pulsar_nebula::proto::{BuildId, SetInfo, Step};
use ui_common::chrome::Severity;

use super::time::dur;
use crate::view::style::{short_unit_of, unit_of};

pub const SECOND: u64 = 1_000_000_000;
/// A pause between compiles longer than this starts a new build.
pub const PAUSE: u64 = 60 * SECOND;
/// The cluster's clock and this machine's may differ by this much.
const SLACK: u64 = 5 * SECOND;
/// What compiles that cargo asked for are called when nobody says for which
/// build: each is a build of its own to the cluster.
pub const RUST: &str = "Rust compiles";

/// What became of a run that did not do its job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    /// The agent gave it up or was lost, and the cluster ran the job again.
    Again,
    /// It failed on the cluster and was then compiled on this machine.
    Redone,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Cluster,
    /// This machine.
    Here,
    /// No agent ran it: the cluster's cache had its output.
    Cache,
}

/// Names one run of a job: the cluster tells of it again when it changes.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RunKey {
    pub build: BuildId,
    pub job: u32,
    pub machine: String,
    pub gpu: bool,
    pub index: u32,
    pub start_ns: u64,
}

/// What the cluster said of a failed run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Told {
    pub why: Option<String>,
    /// The lines it wrote.
    pub lines: Vec<String>,
    /// Why there is no reason to show.
    pub missing: Option<&'static str>,
}

/// Why a compile was not given to the cluster, or not taken from it: a short
/// word and the whole reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    pub code: String,
    pub why: String,
}

/// What this editor calls a job that it asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    pub build: String,
    pub title: String,
}

/// One job on one lane.
#[derive(Clone, Debug)]
pub struct Job {
    pub place: Place,
    pub build: Option<BuildId>,
    pub job: u32,
    /// The build's label and the job's title, as the cluster was told them.
    pub label: String,
    pub title: String,
    pub named: Option<Named>,
    pub machine: String,
    pub gpu: bool,
    pub index: u32,
    pub start_ns: u64,
    /// When its inputs were in and the work began.
    pub run_ns: Option<u64>,
    /// `None` while it runs.
    pub end_ns: Option<u64>,
    pub failed: bool,
    pub told: Option<Told>,
    pub kept: Option<Kept>,
    /// It came here after it failed on the cluster.
    pub redo: bool,
    /// Its times were told, not guessed.
    pub timed: bool,
    pub fate: Option<Fate>,
    /// The key of the [`Trouble`] it is part of.
    pub trouble: Option<String>,
    /// What it is doing, while it runs, if this editor was told.
    pub step: Option<Step>,
}

impl Job {
    /// A job on this machine or an agent, with nothing else known of it.
    pub fn new(place: Place, title: &str, start_ns: u64, end_ns: Option<u64>) -> Self {
        Self {
            place,
            build: None,
            job: 0,
            label: title.to_owned(),
            title: title.to_owned(),
            named: None,
            machine: String::new(),
            gpu: false,
            index: 0,
            start_ns,
            run_ns: None,
            end_ns,
            failed: false,
            told: None,
            kept: None,
            redo: false,
            timed: true,
            fate: None,
            trouble: None,
            step: None,
        }
    }

    /// The build it is part of, as the colours tell it.
    pub fn part(&self) -> &str {
        if let Some(named) = &self.named {
            return &named.build;
        }
        let label = if self.label.is_empty() {
            &self.title
        } else {
            &self.label
        };
        if self.place != Place::Cluster || label.starts_with("rustc ") {
            RUST
        } else {
            label
        }
    }

    pub fn called(&self) -> &str {
        self.named.as_ref().map_or(&self.title, |n| &n.title)
    }

    /// The crate or asset it makes.
    pub fn unit(&self) -> &str {
        short_unit_of(self.called())
    }

    pub fn end(&self, now: u64) -> u64 {
        self.end_ns.unwrap_or(now).max(self.start_ns)
    }

    pub fn took(&self, now: u64) -> u64 {
        self.end(now) - self.start_ns
    }

    pub fn on_cluster(&self) -> bool {
        self.place == Place::Cluster
    }
}

/// One compile as `nebula-rustc` told of it.
#[derive(Clone, Debug)]
pub struct Compile {
    pub name: String,
    /// It ran on this machine in the end.
    pub here: bool,
    pub code: String,
    pub why: String,
    pub exit: Option<i32>,
    pub start_ns: u64,
    pub end_ns: u64,
}

impl Compile {
    pub fn new(note: CompileNote) -> Self {
        Self {
            // A build script's trial compile has no crate name.
            name: if note.name == "?" {
                format!("{} (trial)", note.package)
            } else {
                note.name
            },
            here: note.place == "pc",
            code: note.code,
            why: note.why,
            exit: note.exit,
            start_ns: note.start_ms * 1_000_000,
            end_ns: note.end_ms.max(note.start_ms) * 1_000_000,
        }
    }

    /// Its name, times and code, as one can be told twice. A compile that was
    /// sent again has a note of its own, which can end in the same millisecond.
    pub fn told_apart(&self) -> (String, u64, u64, String) {
        let code = self.code.clone();
        (self.name.clone(), self.start_ns, self.end_ns, code)
    }

    /// Why the first try failed and the builds of all that did, when
    /// `nebula-rustc` sent it to the cluster again and it then compiled.
    fn sent_again(&self) -> Option<(&str, Vec<BuildId>)> {
        let said = (self.code == "retried").then_some(self.why.as_str())?;
        let (why, builds) = said.rsplit_once("\nFailed builds: ")?;
        let builds: Result<Vec<_>, _> = builds
            .split(' ')
            .map(|id| id.parse().map(BuildId))
            .collect();
        Some((why, builds.ok()?))
    }

    fn key(&self) -> String {
        format!("{}/{}", self.name, self.start_ns)
    }

    /// The cluster's result was not used because something failed there.
    fn failed_there(&self) -> bool {
        matches!(
            self.code.as_str(),
            "failed-there" | "compile-error" | "cluster"
        )
    }

    /// It failed on this machine. A build script that tries out the compiler
    /// takes a failure as its answer.
    fn broke(&self) -> bool {
        self.exit.is_some_and(|exit| exit > 0) && self.code != "probe"
    }

    /// What is known of it beside its times, put on the job that it is.
    fn tell(&self, job: &mut Job) {
        job.kept = Some(Kept {
            code: self.code.clone(),
            why: if self.why.is_empty() {
                self.code.clone()
            } else {
                self.why.clone()
            },
        });
        job.redo = self.failed_there();
        job.trouble = job.redo.then(|| self.key());
        if self.broke() {
            job.failed = true;
            job.fate = Some(Fate::Failed);
        }
    }
}

/// A build, kept after the cluster forgets it.
#[derive(Clone, Debug)]
pub struct Build {
    pub summary: BuildSummary,
    pub seen_ns: u64,
    /// The cache answered it: no agent ran it.
    pub cached: bool,
}

/// A compile that went wrong on the cluster: the runs it was tried in, and what
/// `nebula-rustc` said of it.
#[derive(Clone, Debug)]
pub struct Trouble {
    pub key: String,
    pub unit: String,
    pub line: Option<Compile>,
    /// Places in [`Data::jobs`].
    pub runs: Vec<usize>,
    /// The run that followed the ones given up.
    pub last: Option<usize>,
    /// The builds of the tries that failed, when `nebula-rustc` sent it again.
    pub sent: Vec<BuildId>,
    pub fate: Fate,
    pub at_ns: u64,
}

/// A run of compiles with no long pause between them.
#[derive(Clone, Debug, Default)]
pub struct Session {
    pub start_ns: u64,
    pub end_ns: u64,
    /// Places in [`Data::jobs`].
    pub jobs: Vec<usize>,
    /// How many ended on the cluster, ran here and came from the cache.
    pub cluster: usize,
    pub here: usize,
    pub cached: usize,
    pub running: Vec<usize>,
}

/// Something the cluster itself did, for the log.
#[derive(Clone, Debug)]
pub struct Happened {
    pub at_ns: u64,
    pub severity: Severity,
    pub text: String,
}

/// The output of one build.
#[derive(Clone, Debug, Default)]
pub struct Output {
    pub build: Option<BuildId>,
    /// Job titles and lines; `None` until the first answer.
    pub lines: Option<Vec<(String, String)>>,
    pub error: Option<String>,
}

/// One lane of a machine, and what it ran.
#[derive(Clone, Debug)]
pub struct Lane {
    /// The number on its square, or "GPU".
    pub tag: String,
    /// Which agent and lane it is, in words.
    pub place: String,
    /// What its number says.
    pub said: String,
    /// How busy the core of that number is, or the graphics card; `None` when
    /// it is not told.
    pub load: Option<u8>,
    /// Places in [`Data::jobs`], in order of start.
    pub jobs: Vec<usize>,
}

/// The lanes of one machine, under one head.
#[derive(Clone, Debug)]
pub struct Machine {
    pub key: String,
    pub name: String,
    pub note: String,
    /// Places in [`Data::agents`]; none for this machine and the cache.
    pub agents: Vec<usize>,
    pub lanes: Vec<Lane>,
}

/// Agents that are shown as one machine.
#[derive(Clone, Debug)]
pub struct Group {
    /// Names the machine in counts.
    pub short: String,
    /// Heads its panel.
    pub name: String,
    /// Places in [`Data::agents`].
    pub agents: Vec<usize>,
}

/// This machine, as the editor itself knows it.
#[derive(Clone, Debug, Default)]
pub struct ThisMachine {
    /// How busy each core is, 0 to 100.
    pub cores: Vec<u8>,
    pub cpu_lanes: u32,
    pub gpu_lanes: u32,
}

/// The cluster as it was last asked, with what was seen before.
#[derive(Clone, Debug, Default)]
pub struct Data {
    /// How many jobs of this editor ended, and how many of those the cache
    /// answered.
    pub answered: (usize, usize),
    /// What the coordinators the settings name say of themselves.
    pub status: Option<ClusterStatus>,
    /// The agents of every known cell. One of another cell than the settings'
    /// is called by its cell too.
    pub agents: Vec<AgentStatus>,
    pub groups: Vec<Group>,
    pub set: SetInfo,
    /// Whether the cluster would run the builders this editor has; `None`
    /// when it has none.
    pub check: Option<Result<CheckAnswer, String>>,
    /// Why the cluster did not answer the last time.
    pub lost: Option<String>,
    /// Cells that were opened and do not answer, and why.
    pub silent: Vec<(String, String)>,
    /// Agents that were listed earlier and are no longer.
    pub gone: Vec<String>,
    /// Oldest first.
    pub builds: Vec<Build>,
    /// Every known job, here, on the cluster and from its cache, in order of
    /// start.
    pub jobs: Vec<Job>,
    pub compiles: Vec<Compile>,
    /// Newest first.
    pub troubles: Vec<Trouble>,
    /// Oldest first.
    pub sessions: Vec<Session>,
    pub machines: Vec<Machine>,
    pub happened: Vec<Happened>,
    /// The colour of each build, as a place in the series.
    pub colors: HashMap<String, usize>,
    pub output: Output,
}

/// The jobs an agent can run at once.
pub fn lanes_of(agent: &AgentStatus) -> u32 {
    agent.cpu_lanes + agent.gpus.len() as u32
}

/// The name agents that were started together share: "windows" of "windows-3".
fn stem(name: &str) -> Option<&str> {
    let (stem, number) = name.rsplit_once(['-', '_'])?;
    let numbered = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
    (numbered && !stem.is_empty()).then_some(stem)
}

/// Numbered agents on alike machines are one machine, as several agents on one
/// PC are. What PC an agent is on is not told.
pub fn together(agents: &[AgentStatus]) -> Vec<Group> {
    let number = |name: &str| -> u64 {
        let digits = name.rsplit(['-', '_']).next().unwrap_or_default();
        digits.parse().unwrap_or(0)
    };
    let mut order: Vec<usize> = (0..agents.len()).collect();
    order.sort_by_key(|at| {
        let name = &agents[*at].name;
        (stem(name).unwrap_or(name), number(name))
    });
    let of = |a: &AgentStatus| {
        let cores = a.load.core_percent.len();
        let size = (a.memory_bytes, a.load.disk_total_bytes, cores);
        stem(&a.name).map(|s| (s.to_owned(), a.os.clone(), a.arch.clone(), size))
    };
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for at in order {
        let group = of(&agents[at]).and_then(|key| {
            groups
                .iter_mut()
                .find(|group| of(&agents[group[0]]).as_ref() == Some(&key))
        });
        match group {
            Some(group) => group.push(at),
            None => groups.push(vec![at]),
        }
    }
    groups
        .into_iter()
        .map(|members| {
            let first = &agents[members[0]].name;
            let (short, name) = match members.len() {
                1 => (first.clone(), first.clone()),
                n => {
                    let stem = stem(first).unwrap_or(first);
                    (stem.to_owned(), format!("{stem} · {n} agents"))
                }
            };
            Group {
                short,
                name,
                agents: members,
            }
        })
        .collect()
}

/// An agent tells of every card of its machine, also of those it gives no lane.
fn gpu_load(agent: &AgentStatus, at: usize) -> Option<u8> {
    let name = &agent.gpus.get(at)?.name;
    let nth = agent.gpus[..at].iter().filter(|g| g.name == *name).count();
    let mut same = agent.load.gpus.iter().filter(|g| g.name == *name);
    same.nth(nth)?.busy_percent
}

/// The lanes that overlap asks for: each interval in turn on the first lane
/// that is free for all of it.
#[derive(Default)]
struct Packed(Vec<BTreeMap<u64, u64>>);

impl Packed {
    fn take(&mut self, lane: usize, start: u64, end: u64) {
        while self.0.len() <= lane {
            self.0.push(BTreeMap::new());
        }
        let known = self.0[lane].entry(start).or_default();
        *known = end.max(*known);
    }

    fn place(&mut self, start: u64, end: u64) -> u32 {
        let free = |taken: &BTreeMap<u64, u64>| {
            let before = taken.range(..end.max(start + 1)).next_back();
            before.is_none_or(|(_, until)| *until <= start)
        };
        let lane = self.0.iter().position(free).unwrap_or(self.0.len());
        self.take(lane, start, end);
        lane as u32
    }
}

/// Put what `nebula-rustc` told of compiles on this machine with `here`, the
/// jobs this editor ran itself: on the job when the editor knows it too, else
/// as one more.
fn kept_here(mut here: Vec<Job>, compiles: &[Compile], now: u64) -> Vec<Job> {
    let mut known: HashMap<String, Vec<usize>> = HashMap::new();
    let mut lanes = Packed::default();
    for (at, job) in here.iter().enumerate() {
        known.entry(subject(&job.title)).or_default().push(at);
        if !job.gpu {
            lanes.take(job.index as usize, job.start_ns, job.end(now));
        }
    }
    let mut more = Vec::new();
    for compile in compiles.iter().filter(|c| c.here) {
        let title = format!("rustc {}", compile.name);
        let mut job = Job::new(Place::Here, &title, compile.start_ns, Some(compile.end_ns));
        let same = known.get(&subject(&title)).into_iter().flatten();
        let same = same.copied().find(|at| overlap(&here[*at], &job, now));
        if let Some(at) = same {
            compile.tell(&mut here[at]);
        } else {
            compile.tell(&mut job);
            more.push(job);
        }
    }
    more.sort_by_key(|job| job.start_ns);
    for mut job in more {
        job.index = lanes.place(job.start_ns, job.end(now));
        here.push(job);
    }
    for job in &mut here {
        "This machine".clone_into(&mut job.machine);
        if job.failed {
            job.fate = Some(Fate::Failed);
        }
    }
    here
}

/// Whether two jobs ran at the same time for more than half of the shorter.
pub fn overlap(a: &Job, b: &Job, now: u64) -> bool {
    let end = |job: &Job| job.end(now).max(job.start_ns + 1);
    let shared = end(a)
        .min(end(b))
        .saturating_sub(a.start_ns.max(b.start_ns));
    shared * 2 > (end(a) - a.start_ns).min(end(b) - b.start_ns)
}

/// The crate or asset a title names, without its kind, version and spelling:
/// the cluster says "rustc ab_glyph" of what a build calls "Crate: ab-glyph
/// 0.2.1". Every build script is one to the cluster ("rustc
/// build_script_build"), whatever its package.
pub fn subject(title: &str) -> String {
    if title.starts_with("Build script: ") || title.starts_with("rustc build_script_") {
        return "build script".to_owned();
    }
    let name = unit_of(title).split(' ').next().unwrap_or_default();
    name.replace('-', "_")
}

/// Compiles the cluster's cache answered, which no agent ran: laid out in lanes
/// by overlap, at the times `nebula-rustc` told, or else when first seen.
fn from_cache(builds: &[Build], compiles: &[Compile]) -> Vec<Job> {
    let mut told: HashMap<&str, Vec<&Compile>> = HashMap::new();
    for compile in compiles.iter().filter(|c| !c.here && c.code.is_empty()) {
        told.entry(&compile.name).or_default().push(compile);
    }
    let mut jobs: Vec<Job> = builds
        .iter()
        .filter(|b| b.cached)
        .map(|b| {
            let of = told.get(unit_of(&b.summary.label)).into_iter().flatten();
            let line = of
                .into_iter()
                .find(|c| c.end_ns.abs_diff(b.seen_ns) < 2 * SLACK);
            let (start, end) = line
                .map_or((b.seen_ns.saturating_sub(SECOND / 2), b.seen_ns), |c| {
                    (c.start_ns, c.end_ns)
                });
            Job {
                build: Some(b.summary.build),
                machine: "From cache".to_owned(),
                timed: line.is_some(),
                ..Job::new(Place::Cache, &b.summary.label, start, Some(end))
            }
        })
        .collect();
    jobs.sort_by_key(|job| job.start_ns);
    let mut lanes = Packed::default();
    for job in &mut jobs {
        job.index = lanes.place(job.start_ns, job.end(0));
    }
    jobs
}

/// Runs of compiles with no long pause between them, oldest first. `jobs` are
/// in order of start.
fn sessions(jobs: &[Job], now: u64) -> Vec<Session> {
    let mut out: Vec<Session> = Vec::new();
    for (at, job) in jobs.iter().enumerate() {
        if out
            .last()
            .is_none_or(|last| job.start_ns > last.end_ns + PAUSE)
        {
            out.push(Session {
                start_ns: job.start_ns,
                end_ns: job.start_ns,
                ..Default::default()
            });
        }
        let Some(session) = out.last_mut() else {
            continue;
        };
        session.jobs.push(at);
        session.end_ns = session.end_ns.max(job.end(now));
        match job.place {
            Place::Cache => session.cached += 1,
            _ if job.end_ns.is_none() => session.running.push(at),
            Place::Here => session.here += 1,
            Place::Cluster => session.cluster += 1,
        }
    }
    out
}

/// How many lanes were busy in each of `n` parts of the time from `from` to
/// `to`.
pub fn busy<'a>(
    jobs: impl Iterator<Item = &'a Job>,
    from: u64,
    to: u64,
    n: usize,
    now: u64,
) -> Vec<f32> {
    let mut out = vec![0.0_f32; n];
    let wide = to.saturating_sub(from) as f64 / n.max(1) as f64;
    if wide <= 0.0 {
        return out;
    }
    for job in jobs {
        let (start, end) = (job.start_ns.max(from), job.end(now).min(to));
        if end <= start {
            continue;
        }
        let (a, b) = ((start - from) as f64, (end - from) as f64);
        let first = (a / wide) as usize;
        for (i, part) in out.iter_mut().enumerate().skip(first) {
            let (left, right) = (i as f64 * wide, (i + 1) as f64 * wide);
            if left >= b {
                break;
            }
            *part += ((b.min(right) - a.max(left)) / wide).max(0.0) as f32;
        }
    }
    out
}

/// The compiles that went wrong on the cluster. Also marks each run with its
/// fate. `jobs` are in order of start.
fn judge(jobs: &mut [Job], compiles: &[Compile]) -> Vec<Trouble> {
    let mut troubles: HashMap<String, Trouble> = HashMap::new();
    let mut told: HashMap<&str, Vec<&Compile>> = HashMap::new();
    let mut sent: HashMap<BuildId, String> = HashMap::new();
    for compile in compiles {
        let Some((why, builds)) = compile.sent_again() else {
            continue;
        };
        let key = format!("sent/{}", compile.key());
        sent.extend(builds.iter().map(|build| (*build, key.clone())));
        let trouble = Trouble {
            key: key.clone(),
            unit: compile.name.clone(),
            line: Some(Compile {
                why: why.to_owned(),
                ..compile.clone()
            }),
            runs: Vec::new(),
            last: None,
            sent: builds,
            fate: Fate::Again,
            at_ns: compile.end_ns,
        };
        troubles.insert(key, trouble);
    }
    for compile in compiles.iter().filter(|c| c.failed_there()) {
        told.entry(&compile.name).or_default().push(compile);
        let good = compile.here && compile.exit.is_none_or(|exit| exit <= 0);
        troubles.entry(compile.key()).or_insert_with(|| Trouble {
            key: compile.key(),
            unit: compile.name.clone(),
            line: Some(compile.clone()),
            runs: Vec::new(),
            last: None,
            sent: Vec::new(),
            fate: if good { Fate::Redone } else { Fate::Failed },
            at_ns: compile.end_ns,
        });
    }
    let mut tries: HashMap<(BuildId, u32), Vec<usize>> = HashMap::new();
    for (at, job) in jobs.iter_mut().enumerate() {
        let Some(build) = job.build.filter(|_| job.on_cluster()) else {
            continue;
        };
        // Every run of a build that was sent again is of a try that failed.
        if let Some(trouble) = sent.get(&build).and_then(|key| troubles.get_mut(key)) {
            trouble.runs.push(at);
            job.fate = Some(trouble.fate);
            job.trouble = Some(trouble.key.clone());
        } else {
            tries.entry((build, job.job)).or_default().push(at);
        }
    }
    // A job runs again when its agent gives it up or is lost. The run that
    // ended so is no failed compile.
    for ((build, number), runs) in tries {
        let Some((&last, before)) = runs.split_last() else {
            continue;
        };
        let given: Vec<usize> = before
            .iter()
            .copied()
            .filter(|at| jobs[*at].failed)
            .collect();
        let Some(&newest) = given.last() else {
            continue;
        };
        let key = format!("again/{build}/{number}");
        for &at in &given {
            jobs[at].fate = Some(Fate::Again);
            jobs[at].trouble = Some(key.clone());
        }
        let trouble = Trouble {
            key: key.clone(),
            unit: jobs[last].unit().to_owned(),
            line: None,
            at_ns: jobs[newest].end(0),
            runs: given,
            last: Some(last),
            sent: Vec::new(),
            fate: Fate::Again,
        };
        troubles.insert(key, trouble);
    }
    for (at, job) in jobs.iter_mut().enumerate() {
        let Some(end) = job
            .end_ns
            .filter(|_| job.on_cluster() && job.fate.is_none())
        else {
            continue;
        };
        // The shortest compile around the run is the one that sent it.
        let line = told
            .get(unit_of(&job.title))
            .into_iter()
            .flatten()
            .filter(|c| c.start_ns <= job.start_ns + SLACK && end <= c.end_ns + SLACK)
            .min_by_key(|c| c.end_ns - c.start_ns);
        if line.is_none() && !job.failed {
            continue;
        }
        let key = line.map_or_else(
            || {
                let build = job.build.unwrap_or_default();
                format!("{build}/{}/{}", job.job, job.start_ns)
            },
            |line| line.key(),
        );
        let trouble = troubles.entry(key.clone()).or_insert_with(|| Trouble {
            key: key.clone(),
            unit: job.unit().to_owned(),
            line: None,
            runs: Vec::new(),
            last: None,
            sent: Vec::new(),
            fate: Fate::Failed,
            at_ns: end,
        });
        trouble.runs.push(at);
        job.fate = Some(trouble.fate);
        job.trouble = Some(key);
    }
    let mut troubles: Vec<Trouble> = troubles.into_values().collect();
    troubles.sort_by(|a, b| b.at_ns.cmp(&a.at_ns).then_with(|| a.key.cmp(&b.key)));
    troubles
}

/// How `nebula-rustc` begins what it says of a compile that an agent failed.
fn past_remote(why: &str) -> &str {
    why.strip_prefix("the remote compile exited with ")
        .and_then(|rest| rest.split_once(": "))
        .map_or(why, |(_, said)| said)
}

/// The exit code that `why` tells of.
pub fn exit_of(why: &str) -> Option<&str> {
    let (_, rest) = why.split_once("exited with ")?;
    let end = rest
        .find(|c: char| c != '-' && !c.is_ascii_digit())
        .unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

/// What rustc said. An older `nebula-rustc` gives it in the JSON that rustc
/// wrote it in, as far as it came.
pub fn readable(why: &str) -> String {
    let json = past_remote(why);
    if !json.starts_with("{\"") {
        return why.to_owned();
    }
    let field = |name: &str| -> Option<String> {
        let (_, rest) = json.split_once(&format!("\"{name}\":\""))?;
        let mut escaped = false;
        let end = rest.find(|c: char| {
            let end = c == '"' && !escaped;
            escaped = c == '\\' && !escaped;
            end
        })?;
        serde_json::from_str(&format!("\"{}\"", &rest[..end])).ok()
    };
    let text = field("rendered").or_else(|| {
        let code = field("code").filter(|code| code.starts_with('E'));
        let code = code.map(|code| format!("[{code}]")).unwrap_or_default();
        Some(format!("error{code}: {}", field("message")?))
    });
    let Some(text) = text else {
        return why.to_owned();
    };
    let head = &why[..why.len() - json.len()];
    format!("{head}{}", without_colors(&text))
}

/// `text` without the codes that colour it in a terminal.
fn without_colors(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("\u{1b}[") {
        out.push_str(before);
        rest = after.split_once('m').map_or("", |(_, rest)| rest);
    }
    out.push_str(rest);
    out
}

/// Why a compile was kept, by the short word for it.
pub fn reason_of(code: &str) -> &str {
    match code {
        "" => "No reason given",
        "this-machine" => "Must run on this machine",
        "small" => "Too small to be worth sending",
        "query" => "Only a question to the compiler",
        "arguments" => "Arguments the cluster cannot take",
        "not-rustc" => "Not a compile",
        "no-cluster" => "The cluster could not be reached",
        "cluster" => "The cluster failed the request",
        "failed-there" => "Failed on an agent, so built here",
        "compile-error" => "Error in the code",
        "io" => "A file could not be read or written",
        "probe" => "A build script's test of the compiler",
        other => other,
    }
}

/// Everything that [`Data::new`] draws its conclusions from.
#[derive(Default)]
pub struct Facts {
    pub data: Data,
    /// The jobs the cluster told of.
    pub runs: Vec<Job>,
    /// The jobs this editor ran itself.
    pub here: Vec<Job>,
    pub machine: ThisMachine,
}

impl Data {
    pub fn new(facts: Facts, now: u64) -> Self {
        let Facts {
            mut data,
            runs,
            here,
            machine,
        } = facts;
        let own = !here.is_empty();
        let mut jobs = runs;
        jobs.extend(kept_here(here, &data.compiles, now));
        jobs.extend(from_cache(&data.builds, &data.compiles));
        jobs.sort_by_key(|job| job.start_ns);
        data.troubles = judge(&mut jobs, &data.compiles);
        data.sessions = sessions(&jobs, now);
        for job in &jobs {
            if !data.colors.contains_key(job.part()) {
                let next = data.colors.len();
                data.colors.insert(job.part().to_owned(), next);
            }
        }
        data.groups = together(&data.agents);
        data.jobs = jobs;
        data.lay_out(own.then_some(&machine));
        data
    }

    /// The panels of lanes. `own` is this machine when the editor ran jobs on
    /// it, which then have lanes of their own; else what ran here is laid out by
    /// overlap.
    fn lay_out(&mut self, own: Option<&ThisMachine>) {
        let mut on: HashMap<(&str, bool, u32), Vec<usize>> = HashMap::new();
        let (mut here, mut cached) = (Vec::new(), Vec::new());
        for (at, job) in self.jobs.iter().enumerate() {
            let lanes: &mut Vec<Vec<usize>> = match job.place {
                Place::Cluster => {
                    let key = (job.machine.as_str(), job.gpu, job.index);
                    on.entry(key).or_default().push(at);
                    continue;
                }
                // The lanes of its graphics cards are counted on from its CPU's.
                Place::Here => &mut here,
                Place::Cache => &mut cached,
            };
            let first = own.filter(|_| job.gpu).map_or(0, |own| own.cpu_lanes);
            let lane = (first + job.index) as usize;
            if lanes.len() <= lane {
                lanes.resize_with(lane + 1, Vec::new);
            }
            lanes[lane].push(at);
        }
        let mut machines = Vec::new();
        if let Some(own) = own {
            let slots = (own.cpu_lanes + own.gpu_lanes) as usize;
            here.resize_with(slots.max(here.len()), Vec::new);
            let running = here
                .iter()
                .flatten()
                .filter(|at| self.jobs[**at].end_ns.is_none());
            let mut note = format!("{}/{slots} lanes busy", running.count());
            if own.gpu_lanes > 0 {
                note.push_str(&format!(" · {}", gpu_lanes(own.gpu_lanes as usize)));
            }
            note.push_str(&cpu_note(&own.cores));
            let lanes = here.into_iter().enumerate().map(|(i, jobs)| {
                let gpu = i as u32 >= own.cpu_lanes && (i as u32) < own.cpu_lanes + own.gpu_lanes;
                let (tag, kind, load) = if gpu {
                    let n = i as u32 - own.cpu_lanes;
                    (gpu_tag(n as usize, own.gpu_lanes as usize), "GPU", None)
                } else {
                    (format!("{i:02}"), "CPU", own.cores.get(i).copied())
                };
                Lane {
                    place: if gpu {
                        format!("This machine · {kind} lane")
                    } else {
                        format!("This machine · {kind} lane {tag}")
                    },
                    said: said_of(&tag, gpu, load),
                    tag,
                    load,
                    jobs,
                }
            });
            machines.push(Machine {
                key: "here".to_owned(),
                name: "This machine".to_owned(),
                note,
                agents: Vec::new(),
                lanes: lanes.collect(),
            });
        } else if !self.compiles.is_empty() {
            here.resize_with(here.len().max(1), Vec::new);
            machines.push(laid_out(
                "here",
                "This machine",
                "compiles kept here, shown when they end",
                "Lanes here are laid out by overlap. Which core ran a compile is not reported.",
                here,
            ));
        }
        if !cached.is_empty() {
            let count: usize = cached.iter().map(Vec::len).sum();
            machines.push(laid_out(
                "cache",
                "From cache",
                &format!("{count} compiles the cluster had done before"),
                "The cluster had done these compiles before, so no agent ran them. Lanes here \
                 are laid out by overlap.",
                cached,
            ));
        }
        for group in &self.groups {
            let members = || group.agents.iter().map(|at| &self.agents[*at]);
            let gpus: usize = members().map(|a| a.gpus.len()).sum();
            let first = &self.agents[group.agents[0]];
            let mut lanes = Vec::new();
            for gpu in [false, true] {
                let mut number = 0;
                for agent in members() {
                    let count = if gpu {
                        agent.gpus.len() as u32
                    } else {
                        agent.cpu_lanes
                    };
                    for index in 0..count {
                        let tag = if gpu {
                            gpu_tag(number, gpus)
                        } else {
                            format!("{number:02}")
                        };
                        // Each agent tells the load of the whole machine.
                        let load = if gpu {
                            gpu_load(agent, index as usize)
                        } else {
                            first.load.core_percent.get(number).copied()
                        };
                        let key = (agent.name.as_str(), gpu, index);
                        lanes.push(Lane {
                            place: format!("{} · {}", agent.name, lane_called(gpu, number, gpus)),
                            said: said_of(&tag, gpu, load),
                            tag,
                            load,
                            jobs: on.remove(&key).unwrap_or_default(),
                        });
                        number += 1;
                    }
                }
            }
            let running: u32 = members().map(|a| a.running).sum();
            let slots: u32 = members().map(lanes_of).sum();
            let mut note = format!("{running}/{slots} lanes busy");
            if gpus > 0 {
                note.push_str(&format!(" · {}", gpu_lanes(gpus)));
            }
            note.push_str(&cpu_note(&first.load.core_percent));
            let used = first.memory_bytes.saturating_sub(first.free_memory_bytes);
            note.push_str(&format!(
                " · RAM {} / {} · net ↓ {}/s",
                super::time::bytes(used),
                super::time::bytes(first.memory_bytes),
                super::time::bytes(first.load.net_receive_rate),
            ));
            machines.push(Machine {
                key: format!("agent/{}", group.name),
                name: group.name.clone(),
                note,
                agents: group.agents.clone(),
                lanes,
            });
        }
        self.machines = machines;
    }

    /// The name of the machine that ran `job`, as counts give it.
    pub fn machine_of<'a>(&'a self, job: &'a Job) -> &'a str {
        let group = self.groups.iter().find(|g| {
            g.agents
                .iter()
                .any(|at| self.agents[*at].name == job.machine)
        });
        group.map_or(&job.machine, |g| &g.short)
    }

    /// A job's lane, named as the number on its square.
    pub fn lane_name(&self, job: &Job) -> String {
        let mut number = job.index as usize;
        let mut gpus = 0;
        for group in &self.groups {
            let members = || group.agents.iter().map(|at| &self.agents[*at]);
            if members().any(|a| a.name == job.machine) {
                gpus = members().map(|a| a.gpus.len()).sum();
                number += members()
                    .take_while(|a| a.name != job.machine)
                    .map(|a| {
                        if job.gpu {
                            a.gpus.len()
                        } else {
                            a.cpu_lanes as usize
                        }
                    })
                    .sum::<usize>();
                break;
            }
        }
        lane_called(job.gpu, number, gpus)
    }

    /// The lanes that run, and all there are, of the live agents.
    pub fn use_of_lanes(&self) -> (u32, u32) {
        let live = || self.agents.iter().filter(|a| a.alive);
        (live().map(|a| a.running).sum(), live().map(lanes_of).sum())
    }

    pub fn trouble(&self, key: &str) -> Option<&Trouble> {
        self.troubles.iter().find(|t| t.key == key)
    }

    /// It was a try of a compile that `nebula-rustc` then sent again.
    fn was_sent_again(&self, job: &Job) -> bool {
        let trouble = job.trouble.as_ref().and_then(|key| self.trouble(key));
        trouble.is_some_and(|trouble| !trouble.sent.is_empty())
    }

    pub fn on_cluster(&self) -> impl Iterator<Item = &Job> {
        self.jobs.iter().filter(|job| job.on_cluster())
    }

    pub fn kept_here(&self) -> impl Iterator<Item = &Job> {
        self.jobs.iter().filter(|job| job.place == Place::Here)
    }

    /// What became of a compile that went wrong, in a sentence.
    pub fn verdict(&self, trouble: &Trouble) -> String {
        match trouble.sent.len() {
            0 => {}
            1 => {
                return "A try of it failed on the cluster and was sent again. It compiled after \
                        that."
                    .to_owned()
            }
            n => {
                return format!(
                    "{n} tries of it failed on the cluster and were sent again. It compiled after \
                     that."
                )
            }
        }
        if trouble.fate == Fate::Again {
            let last = trouble.last.and_then(|at| self.jobs.get(at));
            let then = match last {
                Some(job) if job.end_ns.is_none() => "It is running again.",
                Some(job) if job.failed => "The run after that failed.",
                _ => "It compiled after that.",
            };
            return match trouble.runs.len() {
                1 => format!("A run of it was given up and run again. {then}"),
                n => format!("{n} runs of it were given up and run again. {then}"),
            };
        }
        if trouble.fate == Fate::Redone {
            return "Failed on the cluster, then compiled on this machine.".to_owned();
        }
        match &trouble.line {
            Some(line) if line.here => format!(
                "Failed on the cluster, and compiling it on this machine failed too (exit {}).",
                line.exit.unwrap_or_default()
            ),
            Some(_) => "Failed on the cluster, and the build was given the error.".to_owned(),
            None if !self.compiles.is_empty() => {
                "Failed. Whether it was compiled elsewhere is told once nebula-rustc is done with \
                 it."
                .to_owned()
            }
            None => "Failed. Whether it was compiled elsewhere is not known: nebula-rustc told \
                     nothing (no report, and a cluster that keeps no notes)."
                .to_owned(),
        }
    }

    /// The shortest way to say why a compile went wrong.
    pub fn gist(&self, trouble: &Trouble) -> String {
        let line = trouble.line.as_ref().filter(|line| !line.why.is_empty());
        let why = match line {
            Some(line) => readable(&line.why),
            None => trouble
                .runs
                .first()
                .map(|at| reason_for(&self.jobs[*at]))
                .unwrap_or_default(),
        };
        let first = why.lines().find(|line| !line.trim().is_empty());
        past_remote(first.unwrap_or_default()).to_owned()
    }

    /// What is wrong, worst first.
    pub fn alerts(&self) -> Vec<(Severity, String)> {
        use Severity::{Error, Info, Warning};
        let mut out: Vec<(Severity, String)> = Vec::new();
        if let Some(why) = &self.lost {
            out.push((
                Error,
                format!(
                    "No contact with the cluster: {why}. Either too few coordinators are left to \
                     choose a leader, or their addresses cannot be reached."
                ),
            ));
        }
        let Some(status) = &self.status else {
            return out;
        };
        let coordinators = &status.coordinators;
        let alive = coordinators.iter().filter(|c| c.alive).count();
        let needed = coordinators.len() / 2 + 1;
        for c in coordinators.iter().filter(|c| !c.alive) {
            out.push((
                Error,
                format!("Coordinator {} ({}) does not answer.", c.id, c.addr),
            ));
        }
        if !coordinators.is_empty() && alive < needed {
            out.push((
                Error,
                format!(
                    "Quorum is lost: {alive} of {} coordinators are alive and {needed} are needed.",
                    coordinators.len()
                ),
            ));
        } else if alive == needed && alive < coordinators.len() {
            out.push((
                Warning,
                "One more coordinator failing loses the quorum.".to_owned(),
            ));
        }
        for cell in status.cells.iter().filter(|c| !c.alive) {
            out.push((Error, format!("Cell {} is down.", cell.name)));
        }
        for (cell, why) in &self.silent {
            out.push((Error, format!("Cell {cell} does not answer: {why}")));
        }
        for agent in &self.agents {
            if !agent.alive {
                out.push((Error, format!("Agent {} is lost.", agent.name)));
            }
            if let Some(why) = &agent.sync_error {
                out.push((
                    Warning,
                    format!("Agent {} did not sync the plugin set: {why}", agent.name),
                ));
            }
            out.extend(agent.refused.iter().map(|r| left_out(&agent.name, r)));
        }
        for name in &self.gone {
            out.push((
                Error,
                format!("Agent {name} is lost: the cluster no longer lists it."),
            ));
        }
        let count = |fate| self.troubles.iter().filter(|t| t.fate == fate).count();
        match count(Fate::Redone) {
            0 => {}
            1 => out.push((
                Warning,
                "1 compile failed on the cluster and was then compiled on this machine. The Log \
                 says why."
                    .to_owned(),
            )),
            n => out.push((
                Warning,
                format!(
                    "{n} compiles failed on the cluster and were then compiled on this machine. \
                     The Log says why."
                ),
            )),
        }
        match count(Fate::Again) {
            0 => {}
            1 => out.push((
                Warning,
                "1 job was run again after failing or being given up. The Log says why.".to_owned(),
            )),
            n => out.push((
                Warning,
                format!(
                    "{n} jobs were run again after failing or being given up. The Log says why."
                ),
            )),
        }
        let failed = self.troubles.iter().filter(|t| t.fate == Fate::Failed);
        for trouble in failed.take(100) {
            let on = trouble
                .runs
                .first()
                .map(|at| format!(" on {}", self.jobs[*at].machine));
            out.push((
                Error,
                format!(
                    "{} failed{}: {}",
                    trouble.unit,
                    on.unwrap_or_default(),
                    self.gist(trouble)
                ),
            ));
        }
        // A failed build whose runs are not in the lane history, and that was
        // not sent again.
        let sent = self.troubles.iter().flat_map(|t| t.sent.iter().copied());
        let runs = self.jobs.iter().filter_map(|j| j.build);
        let seen: HashSet<BuildId> = runs.chain(sent).collect();
        for build in &self.builds {
            let b = &build.summary;
            if b.failed > 0 && !seen.contains(&b.build) {
                out.push((
                    Error,
                    format!(
                        "{}: {} of {} jobs failed. Why is no longer known: the run is not in the \
                         lane history.",
                        b.label, b.failed, b.jobs
                    ),
                ));
            }
        }
        out.extend(self.no_agent_for(std::env::consts::OS, std::env::consts::ARCH));
        out.sort_by_key(|(severity, _)| match severity {
            Error => 0,
            Warning => 1,
            Info | Severity::Success => 2,
        });
        out
    }

    /// Rust code compiles only on an agent with the platform of the machine
    /// that asks, so say when no live agent has it. A cluster of cells lists
    /// its agents one cell at a time, so nothing is known of it.
    fn no_agent_for(&self, os: &str, arch: &str) -> Option<(Severity, String)> {
        let live = || self.agents.iter().filter(|a| a.alive);
        let of_cells = self.status.as_ref().is_some_and(|s| !s.cells.is_empty());
        let none = live().next().is_some() && !live().any(|a| a.os == os && a.arch == arch);
        (!of_cells && none).then(|| {
            (
                Severity::Info,
                format!(
                    "No agent runs {os} on {arch}, the platform of this machine, so its Rust \
                     code compiles here."
                ),
            )
        })
    }

    /// How many of the live agents run the plugin `id` of the current set, and
    /// how many there are.
    pub fn synced(&self, id: &str) -> (usize, usize) {
        let set = self.set.number;
        let live: Vec<_> = self.agents.iter().filter(|a| a.alive).collect();
        let lacks = |a: &AgentStatus| a.refused.iter().any(|r| r.set == set && r.id == id);
        let have = live.iter().filter(|a| a.ready_set >= set && !lacks(a));
        (have.count(), live.len())
    }
}

/// The reason the cluster gave for one run, or why there is none.
pub fn reason_for(job: &Job) -> String {
    match &job.told {
        Some(Told { why: Some(why), .. }) => readable(why),
        Some(Told {
            missing: Some(missing),
            ..
        }) => (*missing).to_owned(),
        _ if job.failed => "Asking the cluster why…".to_owned(),
        _ => "The agent ran rustc, which failed. Its messages were sent to nebula-rustc, not kept \
              by the cluster."
            .to_owned(),
    }
}

fn laid_out(key: &str, name: &str, note: &str, said: &str, lanes: Vec<Vec<usize>>) -> Machine {
    Machine {
        key: key.to_owned(),
        name: name.to_owned(),
        note: note.to_owned(),
        agents: Vec::new(),
        lanes: lanes
            .into_iter()
            .enumerate()
            .map(|(i, jobs)| Lane {
                tag: format!("{i:02}"),
                place: name.to_owned(),
                said: said.to_owned(),
                load: None,
                jobs,
            })
            .collect(),
    }
}

fn gpu_lanes(count: usize) -> String {
    match count {
        1 => "1 GPU lane".to_owned(),
        n => format!("{n} GPU lanes"),
    }
}

fn gpu_tag(number: usize, of: usize) -> String {
    if of == 1 {
        "GPU".to_owned()
    } else {
        format!("GPU{number}")
    }
}

fn lane_called(gpu: bool, number: usize, gpus: usize) -> String {
    match (gpu, gpus) {
        (false, _) => format!("CPU lane {number:02}"),
        (true, 1) => "GPU lane".to_owned(),
        (true, _) => format!("GPU lane {number}"),
    }
}

fn said_of(tag: &str, gpu: bool, load: Option<u8>) -> String {
    match (load, gpu) {
        (Some(load), true) => format!("The graphics card is {load}% busy."),
        (Some(load), false) => {
            format!("Core {tag} of the machine is {load}% busy. Jobs are not tied to a core.")
        }
        (None, true) => "How busy the card is, is not known.".to_owned(),
        (None, false) => "The machine has no core of this number.".to_owned(),
    }
}

/// The mean load of `cores`, 0 to 100.
pub fn mean(cores: &[u8]) -> Option<f32> {
    let sum: u32 = cores.iter().map(|c| u32::from(*c)).sum();
    (!cores.is_empty()).then(|| sum as f32 / cores.len() as f32)
}

fn cpu_note(cores: &[u8]) -> String {
    mean(cores).map_or(String::new(), |cpu| format!(" · CPU {cpu:.0}%"))
}

/// What to say of a plugin `agent` runs without: one it could not fetch is
/// being fetched again, and jobs wait for it; another is refused for good.
fn left_out(agent: &str, plugin: &RefusedPlugin) -> (Severity, String) {
    let RefusedPlugin {
        id,
        version,
        reason,
        retrying,
        ..
    } = plugin;
    if *retrying {
        (
            Severity::Info,
            format!("Agent {agent} is still fetching plugin {id} {version}: {reason}"),
        )
    } else {
        (
            Severity::Warning,
            format!("Agent {agent} refused plugin {id} {version}: {reason}"),
        )
    }
}

/// What a bar says when it is pointed at. The first line is its title.
#[derive(Clone, Debug, PartialEq)]
pub struct TipLine {
    pub text: String,
    /// A failure, or what was run again.
    pub severity: Option<Severity>,
    /// What a program wrote.
    pub code: bool,
}

impl TipLine {
    pub fn say(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            severity: None,
            code: false,
        }
    }
}

fn clip(text: &str, at: usize) -> String {
    match text.char_indices().nth(at) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

impl Data {
    /// What to say of the jobs of one bar, on the lane `place`.
    pub fn told(&self, jobs: &[usize], place: &str, now: u64) -> Vec<TipLine> {
        const LISTED: usize = 12;
        fn say(text: impl Into<String>) -> TipLine {
            TipLine::say(text)
        }
        let took = |job: &Job| {
            if job.timed {
                dur(job.took(now))
            } else {
                "from cache".to_owned()
            }
        };
        let clock = super::time::clock;
        if let [at] = jobs {
            let job = &self.jobs[*at];
            let mut lines = vec![say(job.called())];
            let build = job.named.as_ref().map_or(&job.label, |n| &n.build);
            if build != job.called() && !build.is_empty() {
                lines.push(say(format!("Build: {build}")));
            }
            lines.push(say(place));
            let mut said = took(job);
            if job.end_ns.is_none() {
                said.push_str(" so far");
                if let Some(step) = job.step {
                    said.push_str(&format!(" · {}", step.name()));
                }
            }
            let fetched = job.run_ns.map_or(0, |run| run.saturating_sub(job.start_ns));
            if fetched > SECOND / 10 {
                said.push_str(&format!(", {} of it fetching inputs", dur(fetched)));
            }
            if job.place == Place::Cache {
                lines.push(say(
                    "No agent ran it: the cluster had done this compile before.",
                ));
                lines.push(say(if job.timed {
                    format!("{said}, started {}", clock(job.start_ns))
                } else {
                    format!("Answered at {}", clock(job.end(now)))
                }));
            } else {
                lines.push(say(said));
                lines.push(say(format!("Started {}", clock(job.start_ns))));
            }
            if let (false, Some(kept)) = (job.redo, &job.kept) {
                lines.push(say(format!("Kept on this machine: {}", kept.why)));
            }
            let trouble = job.trouble.as_deref().and_then(|key| self.trouble(key));
            if let Some(trouble) = trouble {
                let asked = job.told.as_ref().is_some_and(|told| told.why.is_some());
                let line = trouble.line.as_ref();
                let why = match line.filter(|line| !asked && !line.why.is_empty()) {
                    Some(line) => readable(&line.why),
                    None => reason_for(job),
                };
                lines.push(TipLine {
                    severity: Some(if trouble.fate == Fate::Failed {
                        Severity::Error
                    } else {
                        Severity::Warning
                    }),
                    ..say(self.verdict(trouble))
                });
                lines.push(TipLine {
                    code: true,
                    ..say(clip(&why, 700))
                });
                lines.push(say("Click for everything about it."));
            }
            return lines;
        }
        let mut longest: Vec<&Job> = jobs.iter().map(|at| &self.jobs[*at]).collect();
        longest.sort_by_key(|job| std::cmp::Reverse(job.took(now)));
        let mut lines = vec![say(format!("{} jobs on {place}", jobs.len()))];
        lines.extend(longest.iter().take(LISTED).map(|job| {
            let marked = match job.fate {
                None => "",
                Some(Fate::Failed) => " · failed",
                Some(Fate::Redone) => " · failed, then compiled here",
                Some(Fate::Again) if self.was_sent_again(job) => " · failed, sent again",
                Some(Fate::Again) => " · given up, run again",
            };
            say(format!("{} · {}{marked}", job.unit(), took(job)))
        }));
        if jobs.len() > LISTED {
            lines.push(say(format!("and {} more", jobs.len() - LISTED)));
        }
        lines.push(say("Click to zoom in."));
        lines
    }
}

#[cfg(test)]
pub mod tests;
