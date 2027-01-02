//! The builds of this editor, as the lanes show them beside the cluster's own:
//! every job with the machine and lane it ran on, here or on an agent.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;
use pulsar_nebula::proto::{
    BuildId, Event, EventKind, Graph, JobId, LaneKind, MachineId, Outcome, Step,
};
use pulsar_nebula::{Observer, Work};

use super::model::{overlap, subject, Job, Kept, Named, Place};

/// How a job's output says why it was not given to the cluster.
pub const KEPT: &str = "Kept on this PC: ";
/// How long after its last event a build is remembered.
const REMEMBERED_NS: u64 = 6 * 3600 * 1_000_000_000;
/// The most ended jobs kept of one build.
const KEPT_JOBS: usize = 20_000;

/// A job of this editor and the machine it ran on; `None` is this one.
#[derive(Clone, Debug)]
pub struct Unit {
    pub machine: Option<String>,
    pub job: Job,
}

#[derive(Default)]
struct Build {
    /// The title of its first job, numbered when an earlier build has it too.
    name: String,
    /// That title alone.
    title: String,
    first_ns: u64,
    running: HashMap<JobId, (MachineId, Job)>,
    done: Vec<(JobId, MachineId, Job)>,
    last_ns: u64,
    /// How many jobs ended, and how many of those the cache answered.
    answered: (usize, usize),
}

impl Build {
    /// Whether the first job only holds the others: it spans all of them, as
    /// "cargo build" does its crates. Its time is then no work of its own.
    fn first_holds_the_rest(&self) -> bool {
        let first = JobId(0);
        let (start, end) = match self.running.get(&first) {
            Some((_, job)) => (job.start_ns, u64::MAX),
            None => match self.done.iter().find(|(id, ..)| *id == first) {
                Some((_, _, job)) => (job.start_ns, job.end_ns.unwrap_or(u64::MAX)),
                None => return false,
            },
        };
        let others = self.running.iter().map(|(id, (_, job))| (id, job));
        let others = others.chain(self.done.iter().map(|(id, _, job)| (id, job)));
        let mut any = false;
        for (_, job) in others.filter(|(id, _)| **id != first) {
            any = true;
            if job.start_ns < start || job.end_ns.unwrap_or(u64::MAX) > end {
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
    /// The jobs that run or ran, each with the machine it was on.
    pub fn units(&self) -> Vec<Unit> {
        let inner = self.0.lock();
        let mut units = Vec::new();
        for build in inner.builds.values() {
            let skip = build.first_holds_the_rest().then_some(JobId(0));
            let running = build.running.iter().map(|(id, (m, job))| (id, m, job));
            let done = build.done.iter().map(|(id, m, job)| (id, m, job));
            units.extend(
                running
                    .chain(done)
                    .filter(|(id, ..)| Some(**id) != skip)
                    .map(|(_, machine, job)| Unit {
                        machine: pulsar_nebula::machine_name(*machine),
                        job: job.clone(),
                    }),
            );
        }
        units
    }

    /// How many jobs ended, and how many of those the cache answered.
    pub fn answered(&self) -> (usize, usize) {
        let inner = self.0.lock();
        let of = inner.builds.values().map(|build| build.answered);
        of.fold((0, 0), |all, one| (all.0 + one.0, all.1 + one.1))
    }

    /// What the lanes call `build`, once it has begun.
    pub fn name(&self, build: BuildId) -> Option<String> {
        Some(self.0.lock().builds.get(&build)?.name.clone())
    }

    /// The build whose cargo runs, the newest if there are several.
    pub fn compiling(&self) -> Option<Begun> {
        let inner = self.0.lock();
        let runs = |b: &&Build| {
            let first = b.running.get(&JobId(0));
            first.is_some_and(|(_, job)| job.title.starts_with("cargo "))
        };
        let build = inner.builds.values().filter(runs);
        let build = build.max_by_key(|b| b.first_ns)?;
        Some(Begun {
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
pub struct Begun {
    pub title: String,
    pub name: String,
    pub first_ns: u64,
}

impl Here {
    /// The builds, oldest first.
    pub fn named(&self) -> Vec<Begun> {
        let inner = self.0.lock();
        let builds = inner.builds.values().map(|b| Begun {
            title: b.title.clone(),
            name: b.name.clone(),
            first_ns: b.first_ns,
        });
        let mut builds: Vec<_> = builds.collect();
        builds.sort_by_key(|b| b.first_ns);
        builds
    }
}

/// Give the cluster's jobs of a build of this editor the name that the build
/// has here.
pub fn rename(builds: &[Begun], jobs: &mut [Job]) {
    for job in jobs {
        let of = builds
            .iter()
            .rev()
            .find(|b| b.title == job.label && b.first_ns <= job.start_ns);
        if let Some(build) = of {
            job.named = Some(Named {
                build: build.name.clone(),
                title: job.title.clone(),
            });
        }
    }
}

impl Observer for Here {
    fn event(&self, id: BuildId, graph: &Graph, event: &Event) {
        let mut inner = self.0.lock();
        if !inner.builds.contains_key(&id) {
            let old = event.at_ns.saturating_sub(REMEMBERED_NS);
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
        build.last_ns = event.at_ns;
        match &event.kind {
            EventKind::Started {
                machine,
                lane,
                index,
            } => {
                let spec = graph.jobs().get(event.job.0 as usize);
                let title = spec.map_or("", |job| &job.title);
                let job = Job {
                    label: build.title.clone(),
                    named: Some(Named {
                        build: build.name.clone(),
                        title: title.to_owned(),
                    }),
                    gpu: *lane == LaneKind::Gpu,
                    index: *index,
                    ..Job::new(Place::Here, title, event.at_ns, None)
                };
                build.running.insert(event.job, (*machine, job));
            }
            EventKind::Step(step) => {
                if let Some((_, job)) = build.running.get_mut(&event.job) {
                    job.step = Some(*step);
                    if *step == Step::Run {
                        job.run_ns = Some(event.at_ns);
                    }
                }
            }
            EventKind::Log(line) => {
                if let (Some(why), Some((_, job))) =
                    (line.strip_prefix(KEPT), build.running.get_mut(&event.job))
                {
                    let why = why.trim().to_owned();
                    job.kept = Some(Kept {
                        code: why.clone(),
                        why,
                    });
                }
            }
            EventKind::Finished(outcome) => {
                build.answered.0 += 1;
                build.answered.1 += usize::from(matches!(outcome, Outcome::Cached));
                if let Some((machine, mut job)) = build.running.remove(&event.job) {
                    job.step = None;
                    job.end_ns = Some(event.at_ns.max(job.start_ns));
                    job.failed = matches!(outcome, Outcome::Failed(_));
                    if build.done.len() < KEPT_JOBS {
                        build.done.push((event.job, machine, job));
                    }
                }
            }
        }
    }
}

/// What `nebula-rustc` calls a machine that it was not told the name of.
const UNNAMED: &str = "an agent";
/// How long after it ended a compile can wait for cargo's report of it, and how
/// far the cluster's clock may be from this one's.
const REPORTED_NS: u64 = 20_000_000_000;

/// Put this editor's `units` among the `runs` the cluster told of, and return
/// those that ran on this machine. A job both know of is drawn once, on the
/// lane and at the time the cluster says, as the part of a build that only the
/// editor knows it is. One the cluster did not tell of yet is left out until it
/// does, as nothing says which lane it is on.
pub fn merge(units: Vec<Unit>, runs: &mut [Job], now: u64) -> Vec<Job> {
    let mut told: HashMap<String, Vec<usize>> = HashMap::new();
    for (at, run) in runs.iter().enumerate() {
        told.entry(subject(&run.title)).or_default().push(at);
    }
    let mut here = Vec::new();
    for Unit { machine, job } in units {
        let Some(name) = machine else {
            here.push(job);
            continue;
        };
        let known = told
            .get(&subject(&job.title))
            .into_iter()
            .flatten()
            .copied()
            .filter(|at| {
                let run = &runs[*at];
                (run.machine == name || name == UNNAMED)
                    && (run.named.is_none() || run.title == job.title)
                    && overlap(run, &job, now)
            })
            // Of several build scripts at once, the one of the same time.
            .min_by_key(|at| {
                let run = &runs[*at];
                run.start_ns.abs_diff(job.start_ns) + run.end(now).abs_diff(job.end(now))
            });
        if let Some(at) = known {
            runs[at].named = job.named;
        }
    }
    here
}

/// Show the compiles that nobody said the build of as parts of `cargo`, this
/// editor's build that compiles: cargo tells of a compile when it has ended,
/// and the cluster never tells whose it is. One that cargo does not claim soon
/// after its end was somebody else's.
pub fn take_in_running(cargo: &Begun, runs: &mut [Job], now: u64) {
    for job in runs {
        let fresh = job.end_ns.is_none_or(|end| end + REPORTED_NS >= now);
        let after = job.start_ns + REPORTED_NS >= cargo.first_ns;
        if fresh && after && job.named.is_none() && job.label.starts_with("rustc ") {
            job.named = Some(Named {
                build: cargo.name.clone(),
                title: job.title.clone(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_nebula::proto::JobSpec;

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
        assert_eq!(here.units().len(), 1);
        let all = graph(&["cargo build", "Crate: syn", "Crate: serde"]);
        here.event(id, &all, &event(1, 20, started(1)));
        let why = EventKind::Log(format!("{KEPT}a build script"));
        here.event(id, &all, &event(1, 21, why));
        let done = EventKind::Finished(Outcome::Succeeded);
        here.event(id, &all, &event(1, 30, done));
        here.event(id, &all, &event(2, 31, started(1)));
        here.event(id, &all, &event(2, 32, EventKind::Step(Step::Run)));
        let units = here.units();
        let serde = units.iter().find(|u| u.job.title == "Crate: serde");
        let serde = &serde.unwrap().job;
        assert_eq!((serde.step, serde.run_ns), (Some(Step::Run), Some(32)));
        let mut titles: Vec<_> = units.iter().map(|u| u.job.title.as_str()).collect();
        titles.sort_unstable();
        assert_eq!(titles, ["Crate: serde", "Crate: syn"]);
        let syn = units.iter().find(|u| u.job.title == "Crate: syn").unwrap();
        assert_eq!(syn.job.kept.as_ref().unwrap().why, "a build script");
        assert_eq!(syn.job.part(), "cargo build");
        assert_eq!(here.name(id).as_deref(), Some("cargo build"));
        let cached = EventKind::Finished(Outcome::Cached);
        here.event(id, &all, &event(2, 40, cached));
        assert_eq!(here.answered(), (2, 1));
    }

    fn told(title: &str, start: u64, end: Option<u64>) -> Job {
        Job {
            machine: "windows-1".to_owned(),
            ..Job::new(Place::Cluster, title, start, end)
        }
    }

    fn unit(machine: Option<&str>, title: &str, start: u64, end: Option<u64>) -> Unit {
        Unit {
            machine: machine.map(str::to_owned),
            job: Job {
                named: Some(Named {
                    build: "cargo build".to_owned(),
                    title: title.to_owned(),
                }),
                ..Job::new(Place::Here, title, start, end)
            },
        }
    }

    #[test]
    fn a_job_the_cluster_told_too_is_drawn_once_as_part_of_its_build() {
        let mut runs = vec![
            told("rustc ab_glyph", 100, Some(200)),
            told("rustc other", 300, Some(400)),
        ];
        let units = vec![
            unit(Some("windows-1"), "Crate: ab-glyph 0.2.1", 95, Some(210)),
            unit(None, "Crate: cc 1.0.0", 95, None),
        ];
        let here = merge(units, &mut runs, 500);
        assert_eq!(here.len(), 1);
        let builds: Vec<_> = runs.iter().map(Job::part).collect();
        assert_eq!(builds, ["cargo build", "Rust compiles"]);
        assert_eq!(runs[0].unit(), "ab-glyph");
        // The cluster's own time stands.
        assert_eq!(runs[0].start_ns, 100);
    }

    #[test]
    fn a_build_script_is_found_by_its_time_as_the_cluster_calls_all_alike() {
        let script = "rustc build_script_build";
        let mut runs = vec![told(script, 100, Some(200)), told(script, 120, Some(260))];
        let ring = "Build script: ring 0.17.1";
        merge(
            vec![unit(Some(UNNAMED), ring, 115, Some(265))],
            &mut runs,
            500,
        );
        let titles: Vec<_> = runs.iter().map(Job::called).collect();
        assert_eq!(titles, [script, ring]);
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
        let job = |start: u64, end: Option<u64>| told("rustc syn", start * S, end.map(|e| e * S));
        let cargo = Begun {
            title: "cargo build".to_owned(),
            name: "Build & Run".to_owned(),
            first_ns: 100 * S,
        };
        let mut runs = vec![
            job(50, None),
            job(110, None),
            job(110, Some(150)),
            job(110, Some(190)),
        ];
        take_in_running(&cargo, &mut runs, 200 * S);
        let of: Vec<_> = runs.iter().map(Job::part).collect();
        let (rust, ours) = ("Rust compiles", "Build & Run");
        assert_eq!(of, [rust, ours, rust, ours]);
    }
}
