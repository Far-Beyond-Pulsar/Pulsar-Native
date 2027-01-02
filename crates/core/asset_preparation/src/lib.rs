//! Preparing assets.
//!
//! Some assets need data derived from them before they can be used at full
//! quality. A plugin says what by registering an [`AssetPreparer`]: asked about
//! an asset, it declares the [`Job`]s that asset needs, and declares none when
//! everything is already made. The editor asks when it uses an asset, and
//! packaging asks about every asset it ships ([`prepare_all`]), so a game never
//! has anything to prepare.
//!
//! Some settings live on a placed component rather than on the asset it draws
//! (an instance that turns a representation on, or assigns other materials).
//! Packaging asks about each of those too ([`prepare_placed`]), through the
//! same registration. A component can place further things, with no component
//! for each (a foliage volume's plants): its plugin says what
//! ([`PlacingClass`]).
//!
//! All of it runs on the preparation threads, off the UI and the frame loop:
//! one job at a time, or two when the editor setting allows it and the machine
//! has the memory ([`SECOND_JOB_FREE_MEMORY`]). Small work ([`QUICK_INPUT`])
//! also runs beside one long job, under the same memory rule, so it does not
//! wait behind a bake. What a person asked for goes first
//! ([`Ticket::asked`]), then what is expected to cost least.
//! Each job is its own task, with phases, progress and a log; asking and
//! finding nothing to do creates no task. A job stops when its task is
//! cancelled, and when every request waiting for it has been given up
//! ([`Ticket::cancel`]).
//!
//! Editor and packaging only: a game links neither this crate nor a preparer.

mod queue;

use std::path::{Path, PathBuf};

pub use editor_task_queue::TaskContext;
pub use queue::{
    JobState, MAX_JOBS, MAX_PASSES, SECOND_JOB_FREE_MEMORY, Ticket, job_state, jobs_at_once,
    request,
};

/// An input this large makes a job large ([`Job::input_bytes`]).
pub const LARGE_INPUT: u64 = 64 << 20;

/// A job reading less than this is small work ([`Job::input_bytes`]): it may
/// run beside a long job.
pub const QUICK_INPUT: u64 = 8 << 20;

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
    /// What the job may not share a moment with ([`Self::exclusive`]).
    groups: Vec<String>,
    /// What it reads, if it says ([`Self::input_bytes`]).
    input: Option<u64>,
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
            groups: Vec::new(),
            input: None,
        }
    }

    /// Never run this beside another job of `group`.
    pub fn exclusive(mut self, group: impl Into<String>) -> Self {
        self.groups.push(group.into());
        self
    }

    /// The job reads or writes `file`: jobs of files with one name take
    /// turns.
    pub fn touches(self, file: &Path) -> Self {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let group = format!("file:{}", name.to_lowercase());
        self.exclusive(group)
    }

    /// What the job reads, in bytes: how much work it is expected to be. One
    /// that does not say is taken for the most. Under [`QUICK_INPUT`] it may
    /// run beside a long job (so never say it for one that uses the device);
    /// two jobs of [`LARGE_INPUT`] or more never run together.
    pub fn input_bytes(mut self, bytes: u64) -> Self {
        self.input = Some(bytes);
        if bytes >= LARGE_INPUT {
            self.exclusive("large")
        } else {
            self
        }
    }

    fn quick(&self) -> bool {
        self.input.is_some_and(|bytes| bytes < QUICK_INPUT)
    }
}

/// [`AssetPreparer::jobs`].
pub type Jobs = fn(&TaskContext, project: &Path, asset: &Path) -> Result<Vec<Job>, String>;

/// One component as a level or a class places it, in its saved form.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub class_name: String,
    pub data: serde_json::Value,
}

/// [`AssetPreparer::placed`].
pub type PlacedJobs = fn(&TaskContext, project: &Path, placed: &Placed) -> Result<Vec<Job>, String>;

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
    /// What a placed component needs that its asset's own settings do not
    /// ask for, if the preparer's results can be turned on per instance.
    /// Called on the preparation thread for any component: return no jobs
    /// for a class it does not know, or whose results are already current.
    pub placed: Option<PlacedJobs>,
    /// The extensions (without the dot, lower-case) of the assets that
    /// [`Self::jobs`] has to load to answer. Asking about one is not small
    /// work; asking about any other file must be cheap.
    pub loads_to_ask: &'static [&'static str],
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

/// A component that places further things with no component for each, such as a
/// foliage volume with the plants of its file. Packaging prepares what those
/// need as it does for the components a level places ([`prepare_placed`]).
pub struct PlacingClass {
    /// The plugin's root crate (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    pub class_name: &'static str,
    /// What a component with this saved data places in the project: each kind
    /// once, as the component that would draw it alone.
    pub places: fn(project: &Path, data: &serde_json::Value) -> Result<Vec<Placed>, String>,
}

impl pulsar_plugins::Contribution for PlacingClass {
    const CATEGORY: &'static str = "assets.placing";
    fn origin(&self) -> &'static str {
        self.origin
    }
    fn id(&self) -> String {
        self.class_name.to_string()
    }
    fn label(&self) -> String {
        self.class_name.to_string()
    }
}
pulsar_plugins::registration!(PlacingClass);

/// What `placed` places itself ([`PlacingClass`]): nothing for most classes.
pub fn placed_within(project: &Path, placed: &Placed) -> Result<Vec<Placed>, String> {
    let mut within = Vec::new();
    for class in pulsar_plugins::registered::<PlacingClass>() {
        if class.class_name == placed.class_name {
            within.extend((class.places)(project, &placed.data)?);
        }
    }
    Ok(within)
}

/// What the enabled preparers write beside assets ([`AssetPreparer::derived`]).
/// Read once for a listing, then asked about each of its files.
pub struct DerivedFiles(Vec<&'static str>);

/// See [`DerivedFiles`].
pub fn derived_files() -> DerivedFiles {
    DerivedFiles(
        pulsar_plugins::registered::<AssetPreparer>()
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
/// and make it. [`Ticket::asked`] puts it ahead of what nobody asked for.
pub fn prepare_asset(project: &Path, asset: &Path) -> Ticket {
    let asks = pulsar_plugins::registered::<AssetPreparer>()
        .map(|preparer| {
            let jobs = preparer.jobs;
            let loads = asset
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|extension| {
                    preparer
                        .loads_to_ask
                        .iter()
                        .any(|loaded| extension.eq_ignore_ascii_case(loaded))
                });
            let (project, asset) = (project.to_path_buf(), asset.to_path_buf());
            queue::Ask::new(preparer.label, move |task| jobs(task, &project, &asset)).loading(loads)
        })
        .collect();
    queue::request_check(asset.display().to_string(), asks)
}

/// Prepare what one placed component needs: ask every enabled preparer that
/// knows placed components ([`AssetPreparer::placed`]) and make it.
pub fn prepare_placed(project: &Path, placed: Placed) -> Ticket {
    let placed = std::sync::Arc::new(placed);
    let asks = pulsar_plugins::registered::<AssetPreparer>()
        .filter_map(|preparer| {
            let jobs = preparer.placed?;
            let (project, placed) = (project.to_path_buf(), placed.clone());
            // A placed component is asked about by loading what it draws.
            let ask = queue::Ask::new(preparer.label, move |task| jobs(task, &project, &placed));
            Some(ask.loading(true))
        })
        .collect();
    queue::request_check(placed.class_name.clone(), asks)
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
    #[expect(
        clippy::needless_collect,
        reason = "every asset is asked for before the first is waited for"
    )]
    let tickets: Vec<_> = assets
        .iter()
        .map(|asset| (asset, prepare_asset(project, asset).asked()))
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
