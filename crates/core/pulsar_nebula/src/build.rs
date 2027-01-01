use nebula_proto::{
    BuildId, BuilderRef, Graph, GraphError, JobId, JobSpec, Mismatch, PluginSet, Step,
};

use crate::builder::{self, Builder, Resources, ResultStore};

/// How a job's work ended when it did not fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Done,
    /// The result was already there.
    Cached,
}

/// What a running job says about itself.
pub struct JobContext<'a> {
    pub(crate) step: &'a (dyn Fn(Step) + Sync),
    pub(crate) log: &'a (dyn Fn(String) + Sync),
}

impl JobContext<'_> {
    /// The job moved to another part of its work.
    pub fn step(&self, step: Step) {
        (self.step)(step);
    }

    /// A line of the job's output.
    pub fn log(&self, line: impl Into<String>) {
        (self.log)(line.into());
    }
}

pub(crate) type Work<'a> = Box<dyn FnOnce(&JobContext<'_>) -> Result<Status, String> + Send + 'a>;

/// A job of a registered [`Builder`].
pub struct BuilderJob<'a> {
    /// What a person sees.
    pub title: String,
    pub builder: &'static Builder,
    pub input: Vec<u8>,
    /// Where to look for the output first, and keep it.
    pub store: Option<&'a dyn ResultStore>,
    pub resources: Resources,
    /// The output is put here when the job succeeds.
    pub output: &'a mut Option<Vec<u8>>,
}

/// The jobs of one build and the work of each. The work may borrow from the
/// caller: [`crate::Local::run`] returns only when all of it has ended.
pub struct Build<'a> {
    pub(crate) id: BuildId,
    pub(crate) graph: Graph,
    pub(crate) work: Vec<Work<'a>>,
}

impl<'a> Build<'a> {
    /// A build named `id`. Running the same id twice runs it once.
    pub fn new(id: BuildId) -> Self {
        Self {
            id,
            graph: Graph::new(),
            work: Vec::new(),
        }
    }

    /// Add a job that does `work`. What it needs must already be added.
    pub fn job(
        &mut self,
        spec: JobSpec,
        work: impl FnOnce(&JobContext<'_>) -> Result<Status, String> + Send + 'a,
    ) -> Result<JobId, GraphError> {
        let id = self.graph.add(spec)?;
        self.work.push(Box::new(work));
        Ok(id)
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
        self.job(spec, move |context| {
            builder::run(builder, context, &resources, store, &input, output)
        })
    }

    /// What of this build's builder jobs `set` cannot run: empty when it can
    /// be dispatched there.
    pub fn check(&self, set: &PluginSet) -> Vec<Mismatch> {
        let needed: Vec<BuilderRef> = self
            .graph
            .jobs()
            .iter()
            .filter(|job| job.version != 0)
            .map(|job| BuilderRef {
                id: job.kind.clone(),
                version: job.version,
            })
            .collect();
        set.check(&needed)
    }

    pub fn id(&self) -> BuildId {
        self.id
    }

    pub fn is_empty(&self) -> bool {
        self.graph.is_empty()
    }
}
