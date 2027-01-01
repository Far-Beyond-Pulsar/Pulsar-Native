use std::sync::Arc;

use nebula_proto::wire::Requirements;
use nebula_proto::{
    BuildId, BuilderRef, Graph, GraphError, JobId, JobSpec, Mismatch, PluginSet, Step,
};

use crate::builder::{Builder, Resources, ResultStore};

/// How a job's work ended when it did not fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Done,
    /// The result was already there.
    Cached,
}

/// What a running job says about itself, and reads of the jobs before it.
pub struct JobContext<'a> {
    step: &'a (dyn Fn(Step) + Sync),
    log: &'a (dyn Fn(String) + Sync),
    needed: &'a [Arc<Vec<u8>>],
}

impl<'a> JobContext<'a> {
    /// A context for whoever runs a builder outside an executor, such as a
    /// builder host.
    pub fn new(
        step: &'a (dyn Fn(Step) + Sync),
        log: &'a (dyn Fn(String) + Sync),
        needed: &'a [Arc<Vec<u8>>],
    ) -> Self {
        Self { step, log, needed }
    }

    /// The job moved to another part of its work.
    pub fn step(&self, step: Step) {
        (self.step)(step);
    }

    /// A line of the job's output.
    pub fn log(&self, line: impl Into<String>) {
        (self.log)(line.into());
    }

    /// The outputs of the builder jobs this one needs, in the order of its
    /// needs. Jobs that are closures make no output and are left out.
    pub fn needed(&self) -> &[Arc<Vec<u8>>] {
        self.needed
    }
}

pub(crate) type Work<'a> = Box<dyn FnOnce(&JobContext<'_>) -> Result<Status, String> + Send + 'a>;

/// The input of a builder job.
pub enum Input<'a> {
    Bytes(Vec<u8>),
    /// Made when the job starts or is sent away, so that the inputs of many
    /// jobs are not all held at once.
    Lazy(Box<dyn FnOnce() -> Result<Vec<u8>, String> + Send + 'a>),
}

impl<'a> Input<'a> {
    pub fn lazy(make: impl FnOnce() -> Result<Vec<u8>, String> + Send + 'a) -> Self {
        Self::Lazy(Box::new(make))
    }

    /// Make the bytes, once.
    pub(crate) fn bytes(&mut self) -> Result<&[u8], String> {
        if let Self::Lazy(_) = self {
            let Self::Lazy(make) = std::mem::replace(self, Self::Bytes(Vec::new())) else {
                unreachable!("just matched");
            };
            *self = Self::Bytes(make()?);
        }
        match self {
            Self::Bytes(bytes) => Ok(bytes),
            Self::Lazy(_) => unreachable!("made above"),
        }
    }
}

impl From<Vec<u8>> for Input<'_> {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Bytes(bytes)
    }
}

/// A job of a registered [`Builder`].
pub struct BuilderJob<'a> {
    /// What a person sees.
    pub title: String,
    pub builder: &'static Builder,
    pub input: Input<'a>,
    /// Where to look for the output first, and keep it.
    pub store: Option<&'a dyn ResultStore>,
    pub resources: Resources,
    /// The output is put here when the job succeeds.
    pub output: &'a mut Option<Vec<u8>>,
}

/// What an executor needs to run one builder job.
pub(crate) struct BuilderTask<'a> {
    pub builder: &'static Builder,
    pub input: Input<'a>,
    pub store: Option<&'a dyn ResultStore>,
    pub resources: Resources,
    pub output: &'a mut Option<Vec<u8>>,
}

pub(crate) enum Task<'a> {
    Closure(Work<'a>),
    Builder(Box<BuilderTask<'a>>),
}

/// The jobs of one build and the work of each. The work may borrow from the
/// caller: [`crate::run`] returns only when all of it has ended.
pub struct Build<'a> {
    pub(crate) id: BuildId,
    pub(crate) label: String,
    pub(crate) graph: Graph,
    pub(crate) tasks: Vec<Task<'a>>,
    pub(crate) requirements: Vec<Requirements>,
    pub(crate) cancelled: Option<&'a (dyn Fn() -> bool + Sync)>,
}

impl<'a> Build<'a> {
    /// A build named `id`. Running the same id twice runs it once.
    pub fn new(id: BuildId) -> Self {
        Self {
            id,
            label: String::new(),
            graph: Graph::new(),
            tasks: Vec::new(),
            requirements: Vec::new(),
            cancelled: None,
        }
    }

    /// What a cluster calls the build.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// Ask `cancelled` while builder jobs run elsewhere, and cancel them there
    /// once it says yes. Closures check for themselves.
    pub fn cancel_when(&mut self, cancelled: &'a (dyn Fn() -> bool + Sync)) {
        self.cancelled = Some(cancelled);
    }

    fn add(&mut self, spec: JobSpec, task: Task<'a>) -> Result<JobId, GraphError> {
        let id = self.graph.add(spec)?;
        self.tasks.push(task);
        self.requirements.push(Requirements::default());
        Ok(id)
    }

    /// Add a job that does `work`. What it needs must already be added. It
    /// runs in this process and never leaves it.
    pub fn job(
        &mut self,
        spec: JobSpec,
        work: impl FnOnce(&JobContext<'_>) -> Result<Status, String> + Send + 'a,
    ) -> Result<JobId, GraphError> {
        self.add(spec, Task::Closure(Box::new(work)))
    }

    /// Add a job of a registered builder, after `needs`.
    pub fn builder_job(
        &mut self,
        job: BuilderJob<'a>,
        needs: &[JobId],
    ) -> Result<JobId, GraphError> {
        let BuilderJob {
            title,
            builder,
            input,
            store,
            resources,
            output,
        } = job;
        let mut spec = JobSpec::new(title, builder.id, builder.lane);
        spec.version = builder.version;
        spec.needs = needs.to_vec();
        self.add(
            spec,
            Task::Builder(Box::new(BuilderTask {
                builder,
                input,
                store,
                resources,
                output,
            })),
        )
    }

    /// What a cluster's machine must have to run `job`.
    pub fn require(&mut self, job: JobId, requirements: Requirements) {
        if let Some(slot) = self.requirements.get_mut(job.0 as usize) {
            *slot = requirements;
        }
    }

    /// What of this build's builder jobs `set` cannot run: empty when it can
    /// be dispatched there.
    pub fn check(&self, set: &PluginSet) -> Vec<Mismatch> {
        set.check(&self.builders())
    }

    /// The builders the build's jobs run.
    pub fn builders(&self) -> Vec<BuilderRef> {
        self.graph
            .jobs()
            .iter()
            .filter(|job| job.version != 0)
            .map(|job| BuilderRef {
                id: job.kind.clone(),
                version: job.version,
            })
            .collect()
    }

    pub fn id(&self) -> BuildId {
        self.id
    }

    pub fn is_empty(&self) -> bool {
        self.graph.is_empty()
    }
}
