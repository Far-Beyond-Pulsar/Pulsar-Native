//! The project's packages from GitHub (`package_manager`) in the Extensions
//! window: what the editor shell calls, and the window's part.
//!
//! Nothing here uses the network unless the person pressed a button for it.

mod ops;
pub mod state;
mod view;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::{Context, UpdateGlobal as _, Window};
use package_manager::Status;
use rust_i18n::t;
use ui::{
    button::{Button, ButtonVariants as _},
    notification::Notification,
    ContextModal as _,
};
use ui_common::in_task::InTask as _;
use window_manager::WindowRegistry;

pub(crate) use view::{state_label, Packages};

/// Bumped whenever the shown packages may have changed.
static REVISION: AtomicU64 = AtomicU64::new(0);

/// The notice's Restore button was pressed; the window that draws next does it.
static RESTORE_ASKED: AtomicBool = AtomicBool::new(false);

pub(crate) fn revision() -> u64 {
    REVISION.load(Ordering::Relaxed)
}

pub(crate) fn changed() {
    REVISION.fetch_add(1, Ordering::Relaxed);
}

fn take_restore_request() -> bool {
    RESTORE_ASKED.swap(false, Ordering::Relaxed)
}

/// Show the packages of `project` at `plugins/<id>/`, in a task: for a project
/// opened without the loading screen.
pub fn mount_in_task(project: PathBuf) {
    editor_task_queue::global().submit(
        TaskDescription::new(t!("Packages.Task.Mount"), "packages", TaskDuration::Short),
        move |_| {
            let mounted = package_manager::mount_project_packages(
                &package_manager::user_cache_dir(),
                &project,
            );
            changed();
            mounted.map_err(|error| error.to_string())
        },
    );
}

/// What is wrong with a project's packages, in the editor's language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub key: &'static str,
    pub title: String,
    pub detail: String,
    pub button: String,
}

fn problem_of(status: &Status) -> Option<Problem> {
    let (key, title, detail) = match status {
        Status::NoPackages | Status::Ready => return None,
        Status::Missing(ids) => (
            "packages:missing",
            t!("Packages.Finding.Missing.Title", ids = ids.join(", ")),
            t!("Packages.Finding.Missing.Detail"),
        ),
        Status::Changed(why) => (
            "packages:changed",
            t!("Packages.Finding.Changed.Title"),
            t!("Packages.Finding.Changed.Detail", why = why),
        ),
    };
    Some(Problem {
        key,
        title: title.into_owned(),
        detail: detail.into_owned(),
        button: t!("Packages.Finding.Button").into_owned(),
    })
}

/// The project shows other package files than its two files now name (a pull
/// or a branch switch, with the other versions already here). Only while
/// something is shown: a project that is still opening shows nothing yet.
fn stale_problem(cache: &Path, project: &Path) -> Option<Problem> {
    if engine_fs::virtual_fs::package_mounts(project).is_empty()
        || !package_manager::shown_is_stale(cache, project).unwrap_or(false)
    {
        return None;
    }
    Some(Problem {
        key: "packages:changed",
        title: t!("Packages.Finding.Changed.Title").into_owned(),
        detail: t!("Packages.Finding.Stale.Detail").into_owned(),
        button: t!("Packages.Finding.Button").into_owned(),
    })
}

/// When the two files of the project were written, and the revision.
type Seen = (PathBuf, Option<u128>, Option<u128>, u64);

/// What is wrong with the packages of `project`. Blocks, so call it off the UI
/// thread. The store is looked at again only when `Pulsar.toml`,
/// `Pulsar.lock` or the packages changed, so it can be polled.
pub fn project_problem(project: &Path) -> Option<Problem> {
    static LAST: Mutex<Option<(Seen, Option<Problem>)>> = Mutex::new(None);
    let written = |name: &str| {
        engine_fs::virtual_fs::metadata(&project.join(name))
            .ok()
            .and_then(|m| m.modified_ns)
    };
    let seen = (
        project.to_path_buf(),
        written("Pulsar.toml"),
        written(package_manager::LOCK_FILE),
        revision(),
    );
    let mut last = LAST.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some((before, problem)) = last.as_ref() {
        if *before == seen {
            return problem.clone();
        }
    }
    let cache = package_manager::user_cache_dir();
    let problem = package_manager::status(&cache, project)
        .ok()
        .and_then(|status| problem_of(&status).or_else(|| stale_problem(&cache, project)));
    *last = Some((seen, problem.clone()));
    problem
}

/// Marks the notice, so that a second one replaces it.
struct PackagesNotice;

/// Tell the person a project that just opened waits for its packages. Offers
/// Restore; downloads nothing until it is pressed.
pub fn notify_missing<V: 'static>(window: &mut Window, cx: &mut Context<V>) {
    let Some(project) = engine_state::get_project_path().map(PathBuf::from) else {
        return;
    };
    let handle = window.window_handle();
    cx.in_task(
        TaskDescription::new(t!("Packages.Task.Status"), "packages", TaskDuration::Short),
        move |_| project_problem(&project),
        move |_, problem, cx| {
            let Some(problem) = problem else { return };
            let _ = handle.update(cx, |_, window, cx| {
                let notice = Notification::warning(problem.detail.clone())
                    .id::<PackagesNotice>()
                    .title(problem.title.clone())
                    .autohide(false)
                    .action(|_, cx| {
                        Button::new("restore-packages")
                            .primary()
                            .label(t!("Packages.Button.Restore").into_owned())
                            .on_click(cx.listener(|notice, _, window, cx| {
                                RESTORE_ASKED.store(true, Ordering::Relaxed);
                                notice.dismiss(window, cx);
                                cx.defer(|cx| {
                                    WindowRegistry::update_global(cx, |registry, cx| {
                                        registry.open("PluginManagerWindow", cx)
                                    });
                                    cx.refresh_windows();
                                });
                            }))
                    });
                window.push_notification(notice, cx);
            });
        },
    )
    .detach();
}
