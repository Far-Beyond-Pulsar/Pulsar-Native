//! Writing what builds do to a `.pprec` recording, which a viewer reads a
//! visible range at a time however long it is.
//!
//! What a recording of builds holds:
//!
//! - A **process** is a machine (`process_id` is [`process_id`], named by a
//!   [`ProcessRecord`]).
//! - A **thread** is a lane of it ([`lane_thread_id`], named "CPU 1",
//!   "GPU 1"), plus one log thread, [`LOG_THREAD_ID`].
//! - A **job** is a scope at depth 0 of its lane, named by its title, with a
//!   [`JobRecord`] as JSON metadata.
//! - Its **steps** are scopes at depth 1 inside it, named [`Step::name`]. A
//!   job's time before its first step is in no step.
//! - A **log line** is a scope of no length on the log thread, named
//!   [`LOG_SCOPE`], with the line as metadata and the job's scope as parent.
//!
//! A job is written when it ends; [`Recorder::running`] has the ones that
//! have not.

use std::collections::HashMap;
use std::io;
use std::path::Path;

use nebula_proto::{BuildId, Event, EventKind, Graph, JobId, LaneKind, MachineId, Outcome, Step};
use parking_lot::Mutex;
use profiling::ProfileEvent;
use profiling::records::{ProcessRecord, Record};
use profiling_store::{Writer, WriterStats};
use serde::{Deserialize, Serialize};

use crate::local::Observer;

/// The thread of a machine that holds its jobs' log lines.
pub const LOG_THREAD_ID: u64 = 0;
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

/// A job scope's metadata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobRecord {
    pub build: BuildId,
    pub job: JobId,
    pub kind: String,
    pub lane: LaneKind,
    pub outcome: Outcome,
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

struct Inner {
    writer: Writer,
    running: HashMap<(BuildId, JobId), Running>,
    machines: Vec<MachineId>,
    last_scope: u64,
}

/// An [`Observer`] that writes a recording. Keep it in an `Arc`, give one
/// clone to [`crate::Local::observe`], and [`Recorder::finish`] the recording
/// when done.
pub struct Recorder {
    inner: Mutex<Option<Inner>>,
}

impl Recorder {
    pub fn create(path: &Path) -> io::Result<Self> {
        Ok(Self {
            inner: Mutex::new(Some(Inner {
                writer: Writer::create(path)?,
                running: HashMap::new(),
                machines: Vec::new(),
                last_scope: 0,
            })),
        })
    }

    /// The jobs now running: at most one per lane, and not in the file yet.
    pub fn running(&self) -> Vec<RunningJob> {
        self.inner.lock().as_ref().map_or_else(Vec::new, |inner| {
            inner.running.values().map(|r| r.job.clone()).collect()
        })
    }

    /// Push what has waited long enough to the file, so a reader sees it.
    /// Call about once a second while a build is watched.
    pub fn flush(&self) {
        if let Some(inner) = self.inner.lock().as_mut() {
            inner.writer.flush_stale();
        }
    }

    /// Write the index; the recording is complete after this, and later
    /// events are ignored.
    pub fn finish(&self) -> io::Result<Option<WriterStats>> {
        match self.inner.lock().take() {
            Some(inner) => inner.writer.finish().map(Some),
            None => Ok(None),
        }
    }
}

impl Inner {
    fn scope(&mut self) -> u64 {
        self.last_scope += 1;
        self.last_scope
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
        if !self.machines.contains(&machine) {
            self.machines.push(machine);
            self.writer.record(&Record::Process(ProcessRecord {
                process_id: process_id(machine),
                name: if machine.0 == 0 {
                    "This machine".to_owned()
                } else {
                    format!("Machine {}", machine.0)
                },
            }));
        }
        let scope = self.scope();
        let title = graph
            .jobs()
            .get(job.0 as usize)
            .map_or_else(String::new, |spec| spec.title.clone());
        self.running.insert(
            (build, job),
            Running {
                job: RunningJob {
                    build,
                    job,
                    title,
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
        let Some(running) = self.running.get(&(build, job)) else {
            return;
        };
        let (machine, parent) = (running.job.machine, running.scope);
        let scope = self.scope();
        self.writer.event(&ProfileEvent {
            scope_id: scope,
            parent_scope_id: Some(parent),
            name: LOG_SCOPE.to_owned(),
            thread_id: LOG_THREAD_ID,
            thread_name: Some("Log".to_owned()),
            process_id: process_id(machine),
            parent_name: None,
            start_ns: at_ns,
            duration_ns: 0,
            depth: 0,
            location: None,
            track_name: None,
            metadata: Some(line.to_owned()),
        });
    }

    fn ended(&mut self, build: BuildId, graph: &Graph, job: JobId, outcome: &Outcome, end_ns: u64) {
        // A skipped job never took a lane, so there is nothing to draw.
        let Some(mut running) = self.running.remove(&(build, job)) else {
            return;
        };
        if let Some((step, since)) = running.job.step.take() {
            running.steps.push((step, since, end_ns));
        }
        let RunningJob {
            title,
            machine,
            lane,
            index,
            start_ns,
            ..
        } = running.job;
        let thread_id = lane_thread_id(lane, index);
        let thread_name = Some(format!("{} {}", lane.label(), index + 1));
        // The writer takes a lane's scopes in the order they end.
        for (step, from, to) in running.steps {
            let scope = self.scope();
            self.writer.event(&ProfileEvent {
                scope_id: scope,
                parent_scope_id: Some(running.scope),
                name: step.name().to_owned(),
                thread_id,
                thread_name: thread_name.clone(),
                process_id: process_id(machine),
                parent_name: Some(title.clone()),
                start_ns: from,
                duration_ns: to.saturating_sub(from),
                depth: 1,
                location: None,
                track_name: None,
                metadata: None,
            });
        }
        let record = graph.jobs().get(job.0 as usize).map(|spec| JobRecord {
            build,
            job,
            kind: spec.kind.clone(),
            lane,
            outcome: outcome.clone(),
        });
        self.writer.event(&ProfileEvent {
            scope_id: running.scope,
            parent_scope_id: None,
            name: title,
            thread_id,
            thread_name,
            process_id: process_id(machine),
            parent_name: None,
            start_ns,
            duration_ns: end_ns.saturating_sub(start_ns),
            depth: 0,
            location: None,
            track_name: None,
            metadata: record.and_then(|r| serde_json::to_string(&r).ok()),
        });
    }
}

impl Observer for Recorder {
    fn event(&self, build: BuildId, graph: &Graph, event: &Event) {
        let mut guard = self.inner.lock();
        let Some(inner) = guard.as_mut() else {
            return;
        };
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
mod tests {
    use std::sync::Arc;

    use nebula_proto::JobSpec;
    use profiling_store::Recording;

    use super::*;
    use crate::{Build, Lanes, Local, Status};

    #[test]
    fn a_build_reads_back_as_lanes_with_jobs_and_steps() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("build.pprec");
        let recorder = Arc::new(Recorder::create(&path).unwrap());
        let executor = Local::new(Lanes { cpu: 1, gpu: 1 });
        executor.observe(recorder.clone());
        let mut build = Build::new(BuildId::new());
        build
            .job(
                JobSpec::new("Lightmap", "bake.lightmap", LaneKind::Gpu),
                |context| {
                    context.step(Step::Run);
                    context.log("baking");
                    context.step(Step::Upload);
                    Ok(Status::Done)
                },
            )
            .unwrap();
        assert!(executor.run(build).succeeded());
        assert!(recorder.running().is_empty());
        let stats = recorder.finish().unwrap().unwrap();
        // The job, its two steps and its log line.
        assert_eq!(stats.events, 4);
        let recording = Recording::open(&path).unwrap();
        assert!(!recording.recovered);
        let mut threads: Vec<u64> = recording.lanes.iter().map(|l| l.thread_id).collect();
        threads.sort_unstable();
        assert_eq!(threads, [LOG_THREAD_ID, lane_thread_id(LaneKind::Gpu, 0)]);
        assert_eq!(
            recording
                .processes
                .values()
                .map(|&n| recording.string(n))
                .collect::<Vec<_>>(),
            ["This machine"]
        );
    }
}
