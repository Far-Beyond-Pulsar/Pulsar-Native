use nebula_proto::{BuildId, Graph, GraphError, JobId, JobSpec, Step};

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

    pub fn id(&self) -> BuildId {
        self.id
    }

    pub fn is_empty(&self) -> bool {
        self.graph.is_empty()
    }
}
