//! The package work, each job in an editor task: git, disk and hashing never
//! run on the UI thread.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use editor_task_queue::{TaskDescription, TaskDuration, TaskId};
use package_manager::{AddRequest, Context, Limits, Peek, Plan, Registry, ReleaseInfo, Remotes};
use pulsar_project::local_plugins::TrustStore;
use pulsar_project::package_plugins::{self, Review};
use pulsar_project::EngineSdk;

use super::state::{Failure, FailureKind, Job, Preview, Stop};

/// What a task tells the window.
pub(crate) enum News {
    Step(String),
    Planned(Result<(Preview, Box<Plan>), Stop>),
    Applied(Result<(), Stop>),
    Checked(Result<BTreeMap<String, String>, Stop>),
    Looked(Result<Box<Peek>, Stop>),
    Browsed(Result<Registry, Stop>),
    Copied(Result<String, Stop>),
    Reviewed(Result<Box<Review>, Stop>),
    Allowed(Result<(), Stop>),
    Versioned(Result<Vec<ReleaseInfo>, Stop>),
}

/// A running task, and how to stop it.
pub(crate) struct Running {
    cancel: Arc<AtomicBool>,
    task: TaskId,
}

impl Running {
    pub(crate) fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        editor_task_queue::global().cancel(self.task);
    }
}

/// Run `work` as a task. It gets what `package_manager` works with; each step
/// it names is sent on, and the task's own cancel stops it too.
fn run(
    title: String,
    news: smol::channel::Sender<News>,
    work: impl FnOnce(&Context<'_>) -> (News, Option<String>) + Send + 'static,
) -> Running {
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let task = editor_task_queue::global().submit(
        TaskDescription::new(title, "packages", TaskDuration::Long),
        move |task| {
            let steps = news.clone();
            let progress = |line: &str| {
                task.set_phase(line);
                if task.is_cancelled() {
                    flag.store(true, Ordering::Relaxed);
                }
                let _ = steps.try_send(News::Step(line.to_owned()));
            };
            let context = Context {
                remotes: Remotes::github(package_manager::user_cache_dir()),
                engine: package_manager::engine_version(),
                limits: Limits::default(),
                cancel: &flag,
                progress: &progress,
            };
            let (answer, error) = work(&context);
            let _ = news.try_send(answer);
            match error {
                Some(error) => Err(error),
                None => Ok(()),
            }
        },
    );
    Running { cancel, task }
}

/// The error of a task that failed, for its log.
fn failure_of<T>(result: &Result<T, Stop>) -> Option<String> {
    match result {
        Err(Stop::Failed(failure)) => Some(failure.detail.clone()),
        _ => None,
    }
}

/// Plan `job`. Nothing in the project changes.
pub(crate) fn plan(
    title: String,
    job: Job,
    request: AddRequest,
    project: PathBuf,
    news: smol::channel::Sender<News>,
) -> Running {
    run(title, news, move |context| {
        let planned = match &job {
            // The review shows which packages have plugins, and applying
            // their source allows nothing.
            Job::Add | Job::ChangeVersion(_) => {
                package_manager::plan_add_with_code(context, &project, &request)
            }
            Job::Remove(id) => package_manager::plan_remove(context, &project, id),
            Job::Update(id) => package_manager::plan_update(context, &project, id.as_deref()),
            Job::Restore => package_manager::plan_restore(context, &project, false),
            Job::ReturnToPublished(id) => package_manager::plan_return(context, &project, id),
            // Have their own tasks.
            Job::CheckUpdates
            | Job::CopySample(_)
            | Job::New(_)
            | Job::EditInProject(_)
            | Job::Look
            | Job::Browse { .. }
            | Job::ReviewCode(_)
            | Job::AllowCode(_)
            | Job::TakeBackCode(_)
            | Job::Versions(_) => {
                unreachable!("these plan nothing")
            }
        };
        let planned = planned.map_err(Stop::from).map(|plan| {
            let preview = Preview {
                changes: plan.changes.clone(),
                incoming: plan.incoming(),
                download_bytes: plan.download_bytes,
                turn_on: plan.turn_on.clone(),
                notes: plan.notes.clone(),
                used_by: plan.used_by.clone(),
                used_by_incomplete: plan.used_by_incomplete,
                lost: plan.lost.clone(),
            };
            (preview, Box::new(plan))
        });
        let error = failure_of(&planned);
        (News::Planned(planned), error)
    })
}

/// Write `plan` into the project and show what it has now.
pub(crate) fn apply(
    title: String,
    plan: Box<Plan>,
    project: PathBuf,
    news: smol::channel::Sender<News>,
) -> Running {
    run(title, news, move |context| {
        let applied = package_manager::apply(context, &plan);
        shown(applied, &project)
    })
}

/// After a change was written, or not: show what the project has now.
fn shown(applied: package_manager::Result<()>, project: &Path) -> (News, Option<String>) {
    let applied = applied
        .and_then(|()| {
            // Not once another project opened meanwhile.
            if engine_state::get_project_path()
                .map(PathBuf::from)
                .as_deref()
                != Some(project)
            {
                return Ok(());
            }
            package_manager::mount_project_packages(&package_manager::user_cache_dir(), project)
        })
        .map_err(Stop::from);
    // Also after a failure: what is shown must be what is there.
    super::changed();
    let error = failure_of(&applied);
    (News::Applied(applied), error)
}

/// Make the `path` package `id`, or with `copy` copy the downloaded one into
/// the project.
pub(crate) fn in_project(
    title: String,
    id: String,
    copy: bool,
    project: PathBuf,
    news: smol::channel::Sender<News>,
) -> Running {
    run(title, news, move |context| {
        let applied = if copy {
            package_manager::edit_in_project(context, &project, &id)
        } else {
            package_manager::new_in_project(context, &project, &id)
        };
        shown(applied, &project)
    })
}

/// Copy the sample at `sample` of the package `id` into the project.
pub(crate) fn copy_sample(
    title: String,
    id: String,
    sample: String,
    project: PathBuf,
    news: smol::channel::Sender<News>,
) -> Running {
    run(title, news, move |context| {
        let copied = package_manager::copy_sample(context, &project, &id, &sample)
            .map(|_| package_manager::sample_destination(&id, &sample))
            .map_err(Stop::from);
        let error = failure_of(&copied);
        (News::Copied(copied), error)
    })
}

/// Read what the release `request` means says about itself.
pub(crate) fn look(
    title: String,
    request: AddRequest,
    news: smol::channel::Sender<News>,
) -> Running {
    run(title, news, move |context| {
        let peek = package_manager::peek_add(context, &request)
            .map(Box::new)
            .map_err(Stop::from);
        let error = failure_of(&peek);
        (News::Looked(peek), error)
    })
}

/// Read the releases of the listed packages. Downloads no files.
pub(crate) fn check_updates(
    title: String,
    project: PathBuf,
    news: smol::channel::Sender<News>,
) -> Running {
    run(title, news, move |context| {
        let found = package_manager::available_updates(context, &project).map_err(Stop::from);
        let error = failure_of(&found);
        (News::Checked(found), error)
    })
}

fn refused(detail: String) -> Stop {
    Stop::Failed(Failure {
        kind: FailureKind::Refused,
        detail,
    })
}

/// Read the releases of the package `request` names.
pub(crate) fn versions(
    title: String,
    request: AddRequest,
    news: smol::channel::Sender<News>,
) -> Running {
    run(title, news, move |context| {
        let found = package_manager::versions(context, &request).map_err(Stop::from);
        let error = failure_of(&found);
        (News::Versioned(found), error)
    })
}

/// Read which packages the registry lists.
pub(crate) fn browse(title: String, now: bool, news: smol::channel::Sender<News>) -> Running {
    run(title, news, move |context| {
        let read = package_manager::registry(context, now).map_err(Stop::from);
        for problem in read.iter().flat_map(|registry| &registry.problems) {
            tracing::warn!("a package of the registry is left out: {problem}");
        }
        let error = failure_of(&read);
        (News::Browsed(read), error)
    })
}

/// Work out what building the plugins of package `id` would compile. Nothing
/// is built or run, and nothing is allowed.
pub(crate) fn review_code(
    title: String,
    id: String,
    project: PathBuf,
    news: smol::channel::Sender<News>,
) -> Running {
    run(title, news, move |_| {
        let reviewed = EngineSdk::locate()
            .map_err(|error| error.to_string())
            .and_then(|sdk| package_plugins::review(&project, &sdk, &TrustStore::user(), &id))
            .map(Box::new)
            .map_err(refused);
        let error = failure_of(&reviewed);
        (News::Reviewed(reviewed), error)
    })
}

/// Allow what the person was shown, and generate the game with it. Only for a
/// press of the Allow button.
pub(crate) fn allow_code(
    title: String,
    review: Box<Review>,
    project: PathBuf,
    news: smol::channel::Sender<News>,
) -> Running {
    run(title, news, move |_| {
        let allowed = TrustStore::user()
            .allow_package(&project, &review)
            .and_then(|()| pulsar_project::sync(&project).map_err(|error| error.to_string()))
            .and_then(|report| {
                if report.packages_not_allowed.contains(&review.package) {
                    Err(report.problems.join("\n"))
                } else {
                    Ok(())
                }
            })
            .map_err(refused);
        // The list, the banner and the Problems panel read it again.
        super::changed();
        let error = failure_of(&allowed);
        (News::Allowed(allowed), error)
    })
}

/// Take back the permission of package `id`, and generate the game without its
/// plugins.
pub(crate) fn take_back_code(
    title: String,
    id: String,
    project: PathBuf,
    news: smol::channel::Sender<News>,
) -> Running {
    run(title, news, move |_| {
        let taken = TrustStore::user()
            .take_back_package(&project, &id)
            .and_then(|()| pulsar_project::sync(&project).map_err(|error| error.to_string()))
            .map(|_| ())
            .map_err(refused);
        super::changed();
        let error = failure_of(&taken);
        (News::Allowed(taken), error)
    })
}
