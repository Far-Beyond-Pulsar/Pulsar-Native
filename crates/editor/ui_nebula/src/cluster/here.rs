//! The builds of this editor, as the lanes show them beside the cluster's own:
//! every job with the machine and lane it ran on, here or on an agent.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;
use pulsar_nebula::proto::{BuildId, Event, EventKind, Graph, JobId, MachineId, Outcome};
use pulsar_nebula::{Observer, Work};

use super::watch::{stage_of, LaneJob, HISTORY_NS};
use crate::view::style::unit_of;

/// How a job's output says why it was not given to the cluster.
pub const KEPT: &str = "Kept on this PC: ";
/// The most ended jobs kept of one build.
const KEPT_JOBS: usize = 20_000;

/// A job of this editor and the machine it ran on; `None` is this one.
#[derive(Clone, Debug)]
pub struct Unit {
    pub machine: Option<String>,
    pub job: LaneJob,
}

/// How far one build is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub jobs: usize,
    pub ended: usize,
}

#[derive(Default)]
struct Build {
    /// The title of its first job, numbered when an earlier build has it too.
    name: String,
    /// That title alone.
    title: String,
    first_ns: u64,
    jobs: usize,
    ended: usize,
    cached: usize,
    running: HashMap<JobId, (MachineId, LaneJob)>,
    done: Vec<(JobId, MachineId, LaneJob)>,
    last_ns: u64,
}

impl Build {
    /// Whether the first job only holds the others: it spans all of them, as
    /// "cargo build" does its crates. Its time is then no work of its own.
    fn first_holds_the_rest(&self) -> bool {
        let first = JobId(0);
        let (start, end) = match self.running.get(&first) {
            Some((_, job)) => (job.since_ns, u64::MAX),
            None => match self.done.iter().find(|(id, ..)| *id == first) {
                Some((_, _, job)) => (job.since_ns, job.end_ns.unwrap_or(u64::MAX)),
                None => return false,
            },
        };
        let others = self.running.iter().map(|(id, (_, job))| (id, job));
        let others = others.chain(self.done.iter().map(|(id, _, job)| (id, job)));
        let mut any = false;
        for (_, job) in others.filter(|(id, _)| **id != first) {
            any = true;
            if job.since_ns < start || job.end_ns.unwrap_or(u64::MAX) > end {
                return false;
            }
        }
        any
    }
}

/// What the lanes know of this editor's builds.
#[derive(Default)]
pub struct Here(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    builds: HashMap<BuildId, Build>,
    /// How many builds there have been of each title.
    named: HashMap<String, usize>,
    /// The work the newest builds are parts of, and what the lanes call it.
    work: Option<(u64, String)>,
}

impl Inner {
    /// What the lanes call a build that begins: the work it is part of, such as
    /// "Build & Run", else `title`; numbered when there was one before.
    fn name_of(&mut self, title: &str, work: Option<Work>) -> String {
        if let (Some(work), Some((id, name))) = (&work, &self.work) {
            if work.id == *id {
                return name.clone();
            }
        }
        let called = work.as_ref().map_or(title, |work| &work.name);
        let count = self.named.entry(called.to_owned()).or_default();
        *count += 1;
        let name = match *count {
            1 => called.to_owned(),
            count => format!("{called} #{count}"),
        };
        if let Some(work) = work {
            self.work = Some((work.id, name.clone()));
        }
        name
    }
}

static HERE: OnceLock<Arc<Here>> = OnceLock::new();

/// The builds of the shared executor, followed from the first call.
pub fn here() -> &'static Arc<Here> {
    HERE.get_or_init(|| {
        let here = Arc::new(Here::default());
        pulsar_nebula::local().observe(here.clone());
        here
    })
}

impl Here {
    /// The jobs that run, and those that ended since `since_ns`.
    pub fn units(&self, since_ns: u64) -> Vec<Unit> {
        let inner = self.0.lock();
        let mut units = Vec::new();
        for build in inner.builds.values() {
            let skip = build.first_holds_the_rest().then_some(JobId(0));
            let running = build.running.iter().map(|(id, (m, job))| (id, m, job));
            let done = build.done.iter().map(|(id, m, job)| (id, m, job));
            units.extend(
                running
                    .chain(done)
                    .filter(|(id, _, job)| {
                        Some(**id) != skip && job.end_ns.is_none_or(|end| end >= since_ns)
                    })
                    .map(|(_, machine, job)| Unit {
                        machine: pulsar_nebula::machine_name(*machine),
                        job: job.clone(),
                    }),
            );
        }
        units
    }

    /// What the lanes call `build`, once it has begun.
    pub fn name(&self, build: BuildId) -> Option<String> {
        Some(self.0.lock().builds.get(&build)?.name.clone())
    }

    /// How far the build that the lanes call `name` is.
    pub fn progress(&self, name: &str) -> Option<Progress> {
        let inner = self.0.lock();
        let parts = inner.builds.values().filter(|b| b.name == name);
        parts
            .map(|build| {
                let held = build.first_holds_the_rest();
                let over = held && !build.running.contains_key(&JobId(0));
                Progress {
                    jobs: build.jobs - usize::from(held),
                    ended: build.ended - usize::from(over),
                }
            })
            .reduce(|a, b| Progress {
                jobs: a.jobs + b.jobs,
                ended: a.ended + b.ended,
            })
    }

    /// The build whose cargo runs, the newest if there are several.
    pub fn compiling(&self) -> Option<Named> {
        let inner = self.0.lock();
        let runs = |b: &&Build| {
            let first = b.running.get(&JobId(0));
            first.is_some_and(|(_, job)| job.title.starts_with("cargo "))
        };
        let build = inner.builds.values().filter(runs);
        let build = build.max_by_key(|b| b.first_ns)?;
        Some(Named {
            title: build.title.clone(),
            name: build.name.clone(),
            first_ns: build.first_ns,
        })
    }
}

/// A build of this editor, for finding its jobs among the cluster's: the
/// cluster may be told the build's title, but not which of several builds with
/// that title a job is part of.
#[derive(Clone, Debug)]
pub struct Named {
    pub title: String,
    pub name: String,
    pub first_ns: u64,
}

impl Here {
    /// The builds, oldest first.
    pub fn named(&self) -> Vec<Named> {
        let inner = self.0.lock();
        let builds = inner.builds.values().map(|b| Named {
            title: b.title.clone(),
            name: b.name.clone(),
            first_ns: b.first_ns,
        });
        let mut builds: Vec<_> = builds.collect();
        builds.sort_by_key(|b| b.first_ns);
        builds
    }

    /// How many jobs ended, and how many of those the cache answered.
    pub fn ended(&self) -> (usize, usize) {
        let inner = self.0.lock();
        let of = |count: fn(&Build) -> usize| inner.builds.values().map(count).sum();
        (of(|b| b.ended), of(|b| b.cached))
    }
}

/// Give the cluster's jobs of a build of this editor the name that the build
/// has here.
pub fn rename(builds: &[Named], jobs: &mut HashMap<(String, String), Vec<LaneJob>>) {
    for job in jobs.values_mut().flatten() {
        let of = builds
            .iter()
            .rev()
            .find(|b| b.title == job.build && b.first_ns <= job.since_ns);
        if let Some(build) = of {
            job.build.clone_from(&build.name);
        }
    }
}

impl Observer for Here {
    fn event(&self, id: BuildId, graph: &Graph, event: &Event) {
        let mut inner = self.0.lock();
        if !inner.builds.contains_key(&id) {
            let old = event.at_ns.saturating_sub(HISTORY_NS);
            inner
                .builds
                .retain(|_, b| !b.running.is_empty() || b.last_ns >= old);
            let title = graph.jobs().first().map_or("Build", |job| &job.title);
            let name = inner.name_of(title, pulsar_nebula::work());
            inner.builds.insert(
                id,
                Build {
                    name,
                    title: title.to_owned(),
                    first_ns: event.at_ns,
                    ..Default::default()
                },
            );
        }
        let Some(build) = inner.builds.get_mut(&id) else {
            return;
        };
        build.jobs = graph.len();
        build.last_ns = event.at_ns;
        match &event.kind {
            EventKind::Started {
                machine,
                lane,
                index,
            } => {
                let spec = graph.jobs().get(event.job.0 as usize);
                let (title, work) = spec.map_or(("", ""), |job| (&job.title, &job.kind));
                let job = LaneJob {
                    build: build.name.clone(),
                    title: title.to_owned(),
                    stage: stage_of(work, title),
                    kind: *lane,
                    index: *index,
                    since_ns: event.at_ns,
                    run_ns: None,
                    end_ns: None,
                    failed: false,
                    step: None,
                    kept: None,
                };
                build.running.insert(event.job, (*machine, job));
            }
            EventKind::Step(step) => {
                if let Some((_, job)) = build.running.get_mut(&event.job) {
                    job.enter(*step, event.at_ns);
                }
            }
            EventKind::Log(line) => {
                if let (Some(why), Some((_, job))) =
                    (line.strip_prefix(KEPT), build.running.get_mut(&event.job))
                {
                    job.kept = Some(why.trim().to_owned());
                }
            }
            EventKind::Finished(outcome) => {
                build.ended += 1;
                build.cached += usize::from(matches!(outcome, Outcome::Cached));
                if let Some((machine, mut job)) = build.running.remove(&event.job) {
                    job.end(event.at_ns, matches!(outcome, Outcome::Failed(_)));
                    if build.done.len() < KEPT_JOBS {
                        build.done.push((event.job, machine, job));
                    }
                }
            }
        }
    }
}

/// The crate or asset a title names, without its kind, version and spelling:
/// the cluster says "rustc ab_glyph" of what a build calls "Crate: ab-glyph
/// 0.2.1". Every build script is one to the cluster ("rustc
/// build_script_build"), whatever its package.
fn subject(title: &str) -> String {
    if title.starts_with("Build script: ") || title.starts_with("rustc build_script_") {
        return "build script".to_owned();
    }
    let name = unit_of(title).split(' ').next().unwrap_or_default();
    name.replace('-', "_")
}

/// What `nebula-rustc` calls a machine that it was not told the name of.
const UNNAMED: &str = "an agent";
/// How long after it ended a compile can wait for cargo's report of it, and how
/// far the cluster's clock may be from this one's.
const REPORTED_NS: u64 = 20_000_000_000;

type Lanes = HashMap<(String, String), Vec<LaneJob>>;

/// Put this editor's `units` among what the cluster told of its lanes, and
/// return those that ran on this machine. A job both know of is drawn once, on
/// the lane and at the time the cluster says, as the part of a build that only
/// the editor knows it is.
pub fn merge(units: Vec<Unit>, lanes: &mut Lanes, past: &mut Lanes, now: u64) -> Vec<LaneJob> {
    let end = |job: &LaneJob| job.end_ns.unwrap_or(now).max(job.since_ns + 1);
    let together = |a: &LaneJob, b: &LaneJob| {
        let shared = end(a)
            .min(end(b))
            .saturating_sub(a.since_ns.max(b.since_ns));
        shared * 2 > (end(a) - a.since_ns).min(end(b) - b.since_ns)
    };
    let machines: Vec<_> = lanes.keys().cloned().collect();
    let mut told: HashMap<String, Vec<(String, &mut LaneJob)>> = HashMap::new();
    for ((_, machine), jobs) in lanes.iter_mut().chain(past.iter_mut()) {
        for job in jobs {
            let of = told.entry(subject(&job.title)).or_default();
            of.push((machine.clone(), job));
        }
    }
    let mut here = Vec::new();
    let mut untold = Vec::new();
    for Unit { machine, job } in units {
        let Some(name) = machine else {
            here.push(job);
            continue;
        };
        let known = told
            .get_mut(&subject(&job.title))
            .into_iter()
            .flatten()
            .filter(|(on, told)| {
                (*on == name || name == UNNAMED)
                    && (told.build != job.build || told.title == job.title)
                    && together(told, &job)
            })
            // Of several build scripts at once, the one of the same time.
            .min_by_key(|(_, told)| {
                told.since_ns.abs_diff(job.since_ns) + end(told).abs_diff(end(&job))
            });
        if let Some((_, told)) = known {
            told.build = job.build;
            told.title = job.title;
            told.stage = job.stage;
        } else if let Some(key) = machines.iter().find(|(_, agent)| *agent == name) {
            untold.push((key.clone(), job));
        }
        // A machine whose lanes are closed is not asked about, nor drawn.
    }
    for (key, job) in untold {
        let of = if job.end_ns.is_some() {
            &mut *past
        } else {
            &mut *lanes
        };
        let of = of.entry(key).or_default();
        of.push(job);
        of.sort_by_key(|job| job.since_ns);
    }
    here.sort_by_key(|job| job.since_ns);
    here
}

/// Show the compiles that nobody said the build of as parts of `cargo`, this
/// editor's build that compiles: cargo tells of a compile when it has ended,
/// and the cluster never tells whose it is. One that cargo does not claim soon
/// after its end was somebody else's.
pub fn take_in_running(cargo: &Named, lanes: &mut Lanes, past: &mut Lanes, now: u64) {
    for job in lanes.values_mut().chain(past.values_mut()).flatten() {
        let fresh = job.end_ns.is_none_or(|end| end + REPORTED_NS >= now);
        let after = job.since_ns + REPORTED_NS >= cargo.first_ns;
        if fresh && after && job.build.starts_with("rustc ") {
            job.build.clone_from(&cargo.name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_nebula::proto::{JobSpec, LaneKind};

    const THIS: MachineId = MachineId(0);

    fn graph(titles: &[&str]) -> Graph {
        let mut graph = Graph::new();
        for title in titles {
            let spec = JobSpec::new(*title, "test", LaneKind::Cpu);
            assert!(graph.add(spec).is_ok());
        }
        graph
    }

    fn event(job: u32, at_ns: u64, kind: EventKind) -> Event {
        Event {
            seq: 0,
            at_ns,
            job: JobId(job),
            kind,
        }
    }

    fn started(index: u32) -> EventKind {
        EventKind::Started {
            machine: THIS,
            lane: LaneKind::Cpu,
            index,
        }
    }

    #[test]
    fn a_step_that_holds_the_units_gives_way_to_them() {
        let here = Here::default();
        let id = BuildId::new();
        let one = graph(&["cargo build"]);
        here.event(id, &one, &event(0, 10, started(0)));
        // Alone it is the work.
        assert_eq!(here.units(0).len(), 1);
        let all = graph(&["cargo build", "Crate: syn", "Crate: serde"]);
        here.event(id, &all, &event(1, 20, started(1)));
        let why = EventKind::Log(format!("{KEPT}a build script"));
        here.event(id, &all, &event(1, 21, why));
        here.event(
            id,
            &all,
            &event(1, 30, EventKind::Finished(Outcome::Succeeded)),
        );
        here.event(id, &all, &event(2, 31, started(1)));
        let units = here.units(0);
        let mut titles: Vec<_> = units.iter().map(|u| u.job.title.as_str()).collect();
        titles.sort_unstable();
        assert_eq!(titles, ["Crate: serde", "Crate: syn"]);
        let syn = units.iter().find(|u| u.job.title == "Crate: syn").unwrap();
        assert_eq!(syn.job.kept.as_deref(), Some("a build script"));
        assert_eq!(here.name(id).as_deref(), Some("cargo build"));
        let progress = here.progress("cargo build");
        assert_eq!(progress, Some(Progress { jobs: 2, ended: 1 }));
    }

    #[test]
    fn a_job_the_cluster_told_too_is_drawn_once_as_part_of_its_build() {
        let job = |build: &str, start: u64, end: Option<u64>| LaneJob {
            build: build.to_owned(),
            title: if build == "cargo build" {
                "Crate: ab-glyph 0.2.1".to_owned()
            } else {
                build.to_owned()
            },
            stage: "Compiling".to_owned(),
            kind: LaneKind::Cpu,
            index: 2,
            since_ns: start,
            run_ns: None,
            end_ns: end,
            failed: false,
            step: None,
            kept: None,
        };
        let key = (String::new(), "windows-1".to_owned());
        let mut lanes = HashMap::from([(key.clone(), Vec::new())]);
        let theirs = vec![
            job("rustc ab_glyph", 100, Some(200)),
            job("rustc other", 300, Some(400)),
        ];
        let mut past = HashMap::from([(key.clone(), theirs)]);
        let units = vec![
            Unit {
                machine: Some("windows-1".into()),
                job: job("cargo build", 95, Some(210)),
            },
            Unit {
                machine: None,
                job: job("cargo build", 95, None),
            },
        ];
        let here = merge(units, &mut lanes, &mut past, 500);
        assert_eq!(here.len(), 1);
        let builds: Vec<_> = past[&key].iter().map(|j| j.build.as_str()).collect();
        assert_eq!(builds, ["cargo build", "rustc other"]);
        // The cluster's own time stands.
        assert_eq!(past[&key][0].since_ns, 100);
    }

    #[test]
    fn a_build_script_is_found_by_its_time_as_the_cluster_calls_all_alike() {
        let job = |title: &str, build: &str, start, end| LaneJob {
            build: build.to_owned(),
            title: title.to_owned(),
            stage: "Build scripts".to_owned(),
            kind: LaneKind::Cpu,
            index: 0,
            since_ns: start,
            run_ns: None,
            end_ns: Some(end),
            failed: false,
            step: None,
            kept: None,
        };
        let key = (String::new(), "windows-1".to_owned());
        let script = "rustc build_script_build";
        let theirs = vec![job(script, script, 100, 200), job(script, script, 120, 260)];
        let mut lanes = HashMap::from([(key.clone(), Vec::new())]);
        let mut past = HashMap::from([(key.clone(), theirs)]);
        let units = vec![Unit {
            machine: Some("windows-1".into()),
            job: job("Build script: ring 0.17.1", "cargo build", 115, 265),
        }];
        merge(units, &mut lanes, &mut past, 500);
        let titles: Vec<_> = past[&key].iter().map(|j| j.title.as_str()).collect();
        assert_eq!(titles, [script, "Build script: ring 0.17.1"]);
    }

    #[test]
    fn the_builds_of_one_piece_of_work_have_its_name() {
        let mut inner = Inner::default();
        let work = |id| {
            Some(Work {
                id,
                name: "Build & Run".to_owned(),
            })
        };
        assert_eq!(inner.name_of("Scripts: game", work(1)), "Build & Run");
        assert_eq!(inner.name_of("cargo build", work(1)), "Build & Run");
        assert_eq!(inner.name_of("cargo build", work(2)), "Build & Run #2");
        assert_eq!(inner.name_of("cargo build", None), "cargo build");
    }

    #[test]
    fn a_compile_nobody_claims_is_of_the_cargo_that_runs_until_it_is_old() {
        const S: u64 = 1_000_000_000;
        let job = |since: u64, end: Option<u64>| LaneJob {
            build: "rustc syn".to_owned(),
            title: "rustc syn".to_owned(),
            stage: "Compiling".to_owned(),
            kind: LaneKind::Cpu,
            index: 0,
            since_ns: since * S,
            run_ns: None,
            end_ns: end.map(|end| end * S),
            failed: false,
            step: None,
            kept: None,
        };
        let cargo = Named {
            title: "cargo build".to_owned(),
            name: "Build & Run".to_owned(),
            first_ns: 100 * S,
        };
        let key = (String::new(), "cpu-1".to_owned());
        let mut lanes = HashMap::from([(key.clone(), vec![job(50, None), job(110, None)])]);
        let done = vec![job(110, Some(150)), job(110, Some(190))];
        let mut past = HashMap::from([(key.clone(), done)]);
        take_in_running(&cargo, &mut lanes, &mut past, 200 * S);
        let of =
            |lanes: &Lanes| -> Vec<_> { lanes[&key].iter().map(|job| job.build.clone()).collect() };
        assert_eq!(of(&lanes), ["rustc syn", "Build & Run"]);
        assert_eq!(of(&past), ["rustc syn", "Build & Run"]);
    }
}
