//! Writing what builds do to a `.pprec` recording, which a viewer reads a
//! visible range at a time however long it is.
//!
//! What a recording of builds holds:
//!
//! - A **process** is a machine (`process_id` is [`process_id`], named by a
//!   [`ProcessRecord`]).
//! - A **thread** is a lane of it ([`lane_thread_id`], named "CPU 1",
//!   "GPU 1"), plus three that are not lanes: [`LOG_THREAD_ID`],
//!   [`BUILD_THREAD_ID`] and [`SKIPPED_THREAD_ID`].
//! - A **job** that ran is a scope at depth 0 of its lane, named by its title,
//!   with a [`JobRecord`] as JSON metadata.
//! - Its **steps** are scopes at depth 1 inside it, named [`Step::name`]. A
//!   job's time before its first step is in no step.
//! - A **log line** is a scope of no length on the log thread, named
//!   [`LOG_SCOPE`], with the line as metadata, the job's scope as parent and
//!   the job's title as parent name.
//! - A **build** is a scope of no length on the build thread, at the time of
//!   its first event, named by the title of its first job, with a
//!   [`BuildRecord`] as metadata.
//! - A **skipped job** is a scope of no length on the skipped thread, named by
//!   its title, with a [`JobRecord`] as metadata. It never had a lane.
//!
//! A job is written when it ends; [`Recorder::running`] has the ones that
//! have not.
//!
//! Log lines, builds and skipped jobs are on the threads of machine 0, which
//! is where the executor that records them runs.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use nebula_proto::{BuildId, Event, EventKind, Graph, JobId, LaneKind, MachineId, Outcome, Step};
use parking_lot::Mutex;
use profiling::ProfileEvent;
use profiling::records::{ProcessRecord, Record};
use profiling_store::{Writer, WriterStats};
use serde::{Deserialize, Serialize};

use crate::local::{Lanes, Observer};

/// The thread of a machine that holds its jobs' log lines.
pub const LOG_THREAD_ID: u64 = 0;
/// The thread that holds one scope for each build.
pub const BUILD_THREAD_ID: u64 = u64::MAX - 1;
/// The thread that holds the jobs that never ran.
pub const SKIPPED_THREAD_ID: u64 = u64::MAX;
/// The name of every log-line scope.
pub const LOG_SCOPE: &str = "log";
/// GPU lanes are numbered after every CPU lane there could be.
const GPU_THREADS_FROM: u64 = 1 << 32;

/// The recording's process id of `machine` (0 means "no process").
pub fn process_id(machine: MachineId) -> u32 {
    machine.0 + 1
}

/// The recording's thread id of a machine's lane.
pub fn lane_thread_id(lane: LaneKind, index: u32) -> u64 {
    let first = match lane {
        LaneKind::Cpu => 1,
        LaneKind::Gpu => GPU_THREADS_FROM,
    };
    first + u64::from(index)
}

/// The lane a thread id of a recording stands for; `None` for the threads
/// that are not lanes.
pub fn lane_of_thread(thread_id: u64) -> Option<(LaneKind, u32)> {
    match thread_id {
        LOG_THREAD_ID | BUILD_THREAD_ID | SKIPPED_THREAD_ID => None,
        id if id >= GPU_THREADS_FROM => Some((LaneKind::Gpu, (id - GPU_THREADS_FROM) as u32)),
        id => Some((LaneKind::Cpu, (id - 1) as u32)),
    }
}

/// A job scope's metadata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobRecord {
    pub build: BuildId,
    pub job: JobId,
    pub kind: String,
    pub lane: LaneKind,
    pub outcome: Outcome,
    /// The jobs of the build that had to end first.
    pub needs: Vec<JobId>,
}

/// A build scope's metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildRecord {
    pub build: BuildId,
    /// How many jobs the build has, ended or not.
    pub jobs: u32,
    /// The lanes the executor had for it.
    pub cpu_lanes: u32,
    pub gpu_lanes: u32,
}

/// A job that has started and not ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunningJob {
    pub build: BuildId,
    pub job: JobId,
    pub title: String,
    pub machine: MachineId,
    pub lane: LaneKind,
    pub index: u32,
    pub start_ns: u64,
    /// The step it is in and since when.
    pub step: Option<(Step, u64)>,
}

struct Running {
    job: RunningJob,
    scope: u64,
    /// Steps that ended.
    steps: Vec<(Step, u64, u64)>,
}

/// The file being written.
struct Open {
    writer: Writer,
    path: PathBuf,
    machines: Vec<MachineId>,
}

impl Open {
    fn machine(&mut self, machine: MachineId) {
        if self.machines.contains(&machine) {
            return;
        }
        self.machines.push(machine);
        self.writer.record(&Record::Process(ProcessRecord {
            process_id: process_id(machine),
            name: match crate::machine_name(machine) {
                _ if machine.0 == 0 => "This machine".to_owned(),
                Some(name) => name,
                None => format!("Machine {}", machine.0),
            },
        }));
    }
}

#[derive(Default)]
struct Inner {
    open: Option<Open>,
    running: HashMap<(BuildId, JobId), Running>,
    /// Builds with jobs still to end, and how many.
    builds: HashMap<BuildId, usize>,
    last_scope: u64,
    /// Finished, or a file could not be made: later events are ignored.
    closed: bool,
    error: Option<String>,
}

type NextPath = Box<dyn Fn() -> io::Result<PathBuf> + Send + Sync>;

/// An [`Observer`] that writes a recording. Keep it in an `Arc`, give one
/// clone to [`crate::Local::observe`], and [`Recorder::finish`] the recording
/// when done. The file is made at the first event, so nothing is written where
/// nothing is built.
pub struct Recorder {
    next_path: NextPath,
    lanes: Lanes,
    /// A file past this size is finished at a moment when no job runs, and
    /// the next events go to a new one.
    roll_at_bytes: u64,
    inner: Mutex<Inner>,
}

impl Recorder {
    /// Record an executor with `lanes` into the files `next_path` names.
    pub fn new(
        lanes: Lanes,
        next_path: impl Fn() -> io::Result<PathBuf> + Send + Sync + 'static,
    ) -> Self {
        Self {
            next_path: Box::new(next_path),
            lanes,
            roll_at_bytes: u64::MAX,
            inner: Mutex::default(),
        }
    }

    /// Record into the one file at `path`.
    pub fn create(lanes: Lanes, path: &Path) -> Self {
        let path = path.to_owned();
        Self::new(lanes, move || Ok(path.clone()))
    }

    /// Start a new file once one has grown past `bytes`.
    pub fn roll_at(mut self, bytes: u64) -> Self {
        self.roll_at_bytes = bytes;
        self
    }

    /// The jobs now running: at most one per lane, and not in the file yet.
    pub fn running(&self) -> Vec<RunningJob> {
        self.inner
            .lock()
            .running
            .values()
            .map(|r| r.job.clone())
            .collect()
    }

    /// The file being written, if one is.
    pub fn path(&self) -> Option<PathBuf> {
        self.inner.lock().open.as_ref().map(|o| o.path.clone())
    }

    /// Why no recording is being written, if a file could not be made or
    /// written.
    pub fn error(&self) -> Option<String> {
        let inner = self.inner.lock();
        inner.error.clone().or_else(|| {
            let error = inner.open.as_ref()?.writer.error()?;
            Some(error.to_string())
        })
    }

    /// Push what has waited long enough to the file, so a reader sees it.
    /// Call about once a second while a build is watched. The end of each
    /// build is pushed without this.
    pub fn flush(&self) {
        if let Some(open) = self.inner.lock().open.as_mut() {
            open.writer.flush_stale();
        }
    }

    /// Write the index; the recording is complete after this, and later
    /// events are ignored.
    pub fn finish(&self) -> io::Result<Option<WriterStats>> {
        let mut inner = self.inner.lock();
        inner.closed = true;
        inner.running.clear();
        match inner.open.take() {
            Some(open) => open.writer.finish().map(Some),
            None => Ok(None),
        }
    }

    /// Finish a file that has grown large and make one if there is none.
    fn ready(&self, inner: &mut Inner) {
        if inner.running.is_empty()
            && inner
                .open
                .as_ref()
                .is_some_and(|o| o.writer.stats().bytes >= self.roll_at_bytes)
            && let Some(open) = inner.open.take()
            && let Err(e) = open.writer.finish()
        {
            inner.error = Some(e.to_string());
        }
        if inner.open.is_some() {
            return;
        }
        let made = (self.next_path)().and_then(|path| {
            let mut writer = Writer::create(&path)?;
            // A viewer may open the file at once.
            writer.flush_all();
            Ok(Open {
                writer,
                path,
                machines: Vec::new(),
            })
        });
        match made {
            Ok(open) => inner.open = Some(open),
            Err(e) => {
                inner.error = Some(e.to_string());
                inner.closed = true;
            }
        }
    }
}

/// A scope that holds no steps and has no length unless `end_ns` says so.
struct Scope<'a> {
    id: u64,
    parent: Option<u64>,
    parent_name: Option<&'a str>,
    name: &'a str,
    machine: MachineId,
    thread_id: u64,
    thread_name: &'a str,
    start_ns: u64,
    end_ns: u64,
    depth: u32,
    metadata: Option<String>,
}

impl Scope<'_> {
    fn write(self, writer: &mut Writer) {
        writer.event(&ProfileEvent {
            scope_id: self.id,
            parent_scope_id: self.parent,
            name: self.name.to_owned(),
            thread_id: self.thread_id,
            thread_name: Some(self.thread_name.to_owned()),
            process_id: process_id(self.machine),
            parent_name: self.parent_name.map(str::to_owned),
            start_ns: self.start_ns,
            duration_ns: self.end_ns.saturating_sub(self.start_ns),
            depth: self.depth,
            location: None,
            track_name: None,
            metadata: self.metadata,
        });
    }
}

fn job_record(build: BuildId, graph: &Graph, job: JobId, outcome: &Outcome) -> Option<String> {
    let spec = graph.jobs().get(job.0 as usize)?;
    serde_json::to_string(&JobRecord {
        build,
        job,
        kind: spec.kind.clone(),
        lane: spec.lane,
        outcome: outcome.clone(),
        needs: spec.needs.clone(),
    })
    .ok()
}

fn title(graph: &Graph, job: JobId) -> &str {
    graph
        .jobs()
        .get(job.0 as usize)
        .map_or("", |spec| spec.title.as_str())
}

impl Inner {
    fn scope(&mut self) -> u64 {
        self.last_scope += 1;
        self.last_scope
    }

    /// Write the build's own scope if this is its first event.
    fn build(&mut self, build: BuildId, graph: &Graph, lanes: Lanes, at_ns: u64) {
        if self.builds.contains_key(&build) {
            return;
        }
        self.builds.insert(build, graph.len());
        let id = self.scope();
        let record = BuildRecord {
            build,
            jobs: graph.len() as u32,
            cpu_lanes: lanes.cpu,
            gpu_lanes: lanes.gpu,
        };
        let Some(open) = self.open.as_mut() else {
            return;
        };
        open.machine(MachineId(0));
        Scope {
            id,
            parent: None,
            parent_name: None,
            name: title(graph, JobId(0)),
            machine: MachineId(0),
            thread_id: BUILD_THREAD_ID,
            thread_name: "Builds",
            start_ns: at_ns,
            end_ns: at_ns,
            depth: 0,
            metadata: serde_json::to_string(&record).ok(),
        }
        .write(&mut open.writer);
    }

    fn started(&mut self, build: BuildId, graph: &Graph, job: JobId, event: &Event) {
        let EventKind::Started {
            machine,
            lane,
            index,
        } = event.kind
        else {
            return;
        };
        if let Some(open) = self.open.as_mut() {
            open.machine(machine);
        }
        let scope = self.scope();
        self.running.insert(
            (build, job),
            Running {
                job: RunningJob {
                    build,
                    job,
                    title: title(graph, job).to_owned(),
                    machine,
                    lane,
                    index,
                    start_ns: event.at_ns,
                    step: None,
                },
                scope,
                steps: Vec::new(),
            },
        );
    }

    fn log(&mut self, build: BuildId, job: JobId, at_ns: u64, line: &str) {
        let id = self.scope();
        let (Some(running), Some(open)) = (self.running.get(&(build, job)), self.open.as_mut())
        else {
            return;
        };
        Scope {
            id,
            parent: Some(running.scope),
            parent_name: Some(&running.job.title),
            name: LOG_SCOPE,
            machine: running.job.machine,
            thread_id: LOG_THREAD_ID,
            thread_name: "Log",
            start_ns: at_ns,
            end_ns: at_ns,
            depth: 0,
            metadata: Some(line.to_owned()),
        }
        .write(&mut open.writer);
    }

    fn ended(&mut self, build: BuildId, graph: &Graph, job: JobId, outcome: &Outcome, end_ns: u64) {
        match self.running.remove(&(build, job)) {
            Some(running) => self.ran(build, graph, running, outcome, end_ns),
            // A skipped job never took a lane.
            None if *outcome == Outcome::Skipped => {
                let id = self.scope();
                if let Some(open) = self.open.as_mut() {
                    Scope {
                        id,
                        parent: None,
                        parent_name: None,
                        name: title(graph, job),
                        machine: MachineId(0),
                        thread_id: SKIPPED_THREAD_ID,
                        thread_name: "Skipped",
                        start_ns: end_ns,
                        end_ns,
                        depth: 0,
                        metadata: job_record(build, graph, job, outcome),
                    }
                    .write(&mut open.writer);
                }
            }
            None => {}
        }
        let Some(left) = self.builds.get_mut(&build) else {
            return;
        };
        *left = left.saturating_sub(1);
        if *left == 0 {
            self.builds.remove(&build);
            if let Some(open) = self.open.as_mut() {
                open.writer.flush_all();
            }
        }
    }

    fn ran(
        &mut self,
        build: BuildId,
        graph: &Graph,
        mut running: Running,
        outcome: &Outcome,
        end_ns: u64,
    ) {
        if let Some((step, since)) = running.job.step.take() {
            running.steps.push((step, since, end_ns));
        }
        let RunningJob {
            job,
            title,
            machine,
            lane,
            index,
            start_ns,
            ..
        } = running.job;
        let thread_id = lane_thread_id(lane, index);
        let thread_name = format!("{} {}", lane.label(), index + 1);
        // The writer takes a lane's scopes in the order they end.
        for (step, from, to) in running.steps {
            let id = self.scope();
            if let Some(open) = self.open.as_mut() {
                Scope {
                    id,
                    parent: Some(running.scope),
                    parent_name: Some(&title),
                    name: step.name(),
                    machine,
                    thread_id,
                    thread_name: &thread_name,
                    start_ns: from,
                    end_ns: to,
                    depth: 1,
                    metadata: None,
                }
                .write(&mut open.writer);
            }
        }
        if let Some(open) = self.open.as_mut() {
            Scope {
                id: running.scope,
                parent: None,
                parent_name: None,
                name: &title,
                machine,
                thread_id,
                thread_name: &thread_name,
                start_ns,
                end_ns,
                depth: 0,
                metadata: job_record(build, graph, job, outcome),
            }
            .write(&mut open.writer);
        }
    }
}

impl Observer for Recorder {
    fn event(&self, build: BuildId, graph: &Graph, event: &Event) {
        let mut inner = self.inner.lock();
        // A job that has begun is written to the file it began in.
        let known = inner.builds.contains_key(&build);
        if !inner.closed && (!known || inner.open.is_none()) {
            self.ready(&mut inner);
        }
        if inner.closed {
            return;
        }
        let inner = &mut *inner;
        inner.build(build, graph, self.lanes, event.at_ns);
        let job = event.job;
        match &event.kind {
            EventKind::Started { .. } => inner.started(build, graph, job, event),
            EventKind::Step(step) => {
                if let Some(running) = inner.running.get_mut(&(build, job))
                    && let Some((last, since)) = running.job.step.replace((*step, event.at_ns))
                {
                    running.steps.push((last, since, event.at_ns));
                }
            }
            EventKind::Log(line) => inner.log(build, job, event.at_ns, line),
            EventKind::Finished(outcome) => {
                inner.ended(build, graph, job, outcome, event.at_ns);
            }
        }
    }
}

#[cfg(test)]
mod tests;
