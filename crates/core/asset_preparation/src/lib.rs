//! Preparing assets.
//!
//! Some assets need data derived from them before they can be used at full
//! quality. A plugin says what by registering an [`AssetPreparer`]: asked about
//! an asset, it declares the [`Job`]s that asset needs, and declares none when
//! everything is already made. The editor asks when it uses an asset, and
//! packaging asks about every asset it ships ([`prepare_all`]), so a game never
//! has anything to prepare.
//!
//! All of it runs on one preparation thread, off the UI and the frame loop.
//! Each job is its own task, with phases, progress and a log; asking and
//! finding nothing to do creates no task.
//!
//! Editor and packaging only: a game links neither this crate nor a preparer.

mod queue;

use std::path::{Path, PathBuf};

pub use editor_task_queue::TaskContext;
pub use queue::{Ticket, request};

/// The task category preparation jobs are listed under.
pub const CATEGORY: &str = "asset.preparation";

/// Work an asset needs.
pub struct Job {
    /// Names the result this job makes, so the same thing is never made twice
    /// at once. Include what the result depends on (a content hash): a job
    /// that failed is not run again under the same key until
    /// [`retry_failed`].
    pub key: String,
    /// The task's title.
    pub title: String,
    run: Run,
}

type Run = Box<dyn FnOnce(&TaskContext) -> Result<(), String> + Send>;

impl Job {
    /// `run` makes the result. It reports phases and progress on the task,
    /// logs what it does, and returns early when the task is cancelled.
    pub fn new(
        key: impl Into<String>,
        title: impl Into<String>,
        run: impl FnOnce(&TaskContext) -> Result<(), String> + Send + 'static,
    ) -> Self {
        Self {
            key: key.into(),
            title: title.into(),
            run: Box::new(run),
        }
    }
}

/// [`AssetPreparer::jobs`].
pub type Jobs = fn(&TaskContext, project: &Path, asset: &Path) -> Result<Vec<Job>, String>;

/// A plugin's preparation of assets.
pub struct AssetPreparer {
    /// The plugin's root crate (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// Stable within the plugin.
    pub id: &'static str,
    pub label: &'static str,
    /// What `asset` (a file under `project`) still needs. Called on the
    /// preparation thread for any asset: return no jobs for a file this
    /// preparer does not know, or whose results are already current. The
    /// task is the preparation thread's, for phases, logs and cancellation.
    pub jobs: Jobs,
    /// The extensions (without the dot, lower-case) of the files this preparer
    /// writes beside an asset that are of no use on their own: a file browser
    /// leaves them out ([`derived_files`]). A result a person opens or places
    /// is not one of them.
    pub derived: &'static [&'static str],
}

impl pulsar_plugins::Contribution for AssetPreparer {
    const CATEGORY: &'static str = "assets.preparer";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.to_string()
    }

    fn label(&self) -> String {
        self.label.to_string()
    }
}

pulsar_plugins::registration!(AssetPreparer);

/// What the enabled preparers write beside assets ([`AssetPreparer::derived`]).
/// Read once for a listing, then asked about each of its files.
pub struct DerivedFiles(Vec<&'static str>);

/// See [`DerivedFiles`].
pub fn derived_files() -> DerivedFiles {
    DerivedFiles(
        pulsar_plugins::registered::<AssetPreparer>()
            .into_iter()
            .flat_map(|preparer| preparer.derived)
            .copied()
            .collect(),
    )
}

impl DerivedFiles {
    /// Whether the file called `name` is made from an asset beside it.
    pub fn contains(&self, name: &str) -> bool {
        name.rsplit_once('.')
            .is_some_and(|(_, extension)| self.0.iter().any(|d| extension.eq_ignore_ascii_case(d)))
    }
}

/// Prepare `asset` in the background: ask every enabled preparer what it needs
/// and make it.
pub fn prepare_asset(project: &Path, asset: &Path) -> Ticket {
    let preparers = pulsar_plugins::registered::<AssetPreparer>()
        .into_iter()
        .map(|preparer| (preparer.label, preparer.jobs))
        .collect();
    queue::request_asset(project.to_path_buf(), asset.to_path_buf(), preparers)
}

/// How a [`prepare_all`] ended.
#[derive(Debug, Default)]
pub struct Report {
    /// Assets that were asked about.
    pub assets: usize,
    /// Each asset that could not be prepared, and why.
    pub failures: Vec<(PathBuf, String)>,
}

impl Report {
    pub fn succeeded(&self) -> bool {
        self.failures.is_empty()
    }
}

/// Prepare every asset in `assets`, trying failed jobs again, and wait for all
/// of it. For packaging; never call it from the UI thread or from a job.
pub fn prepare_all(project: &Path, assets: &[PathBuf]) -> Report {
    retry_failed();
    let tickets: Vec<_> = assets
        .iter()
        .map(|asset| (asset, prepare_asset(project, asset)))
        .collect();
    let failures = tickets
        .into_iter()
        .filter_map(|(asset, ticket)| ticket.wait().err().map(|error| (asset.clone(), error)))
        .collect();
    Report {
        assets: assets.len(),
        failures,
    }
}

/// Let jobs that failed run again.
pub fn retry_failed() {
    queue::retry_failed();
}
