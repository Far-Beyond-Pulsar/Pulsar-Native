//! The project's packages from GitHub (`package_manager`) in the Extensions
//! window: what the editor shell calls, and the window's part.
//!
//! Nothing here uses the network unless the person pressed a button for it, or
//! turned on downloading a project's packages when it opens.

mod ops;
pub mod state;
mod view;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use editor_task_queue::{TaskContext, TaskDescription, TaskDuration};
use gpui::{AnyWindowHandle, Context, UpdateGlobal as _, Window};
use package_manager::Status;
use pulsar_project::local_plugins::TrustStore;
use pulsar_project::package_plugins;
use rust_i18n::t;
use ui::{
    button::{Button, ButtonVariants as _},
    notification::Notification,
    ContextModal as _,
};
use ui_common::in_task::InTask as _;
use window_manager::WindowRegistry;

pub(crate) use view::{state_label, warning_line, Packages};

/// Bumped whenever the shown packages may have changed.
static REVISION: AtomicU64 = AtomicU64::new(0);

/// The notice's Restore button was pressed; the window that draws next does it.
static RESTORE_ASKED: AtomicBool = AtomicBool::new(false);

pub(crate) fn revision() -> u64 {
    REVISION.load(Ordering::Relaxed)
}

pub(crate) fn changed() {
    REVISION.fetch_add(1, Ordering::Relaxed);
    CHANGED.announce();
}

static CHANGED: pulsar_plugins::Listeners = pulsar_plugins::Listeners::new();

/// Call `listener` whenever the shown packages may have changed, until the
/// returned subscription drops. The files [`project_problem`] and
/// [`code_problem`] read are told by the project's file changes instead.
#[must_use = "the listener is removed when the subscription drops"]
pub fn subscribe_changes(listener: impl Fn() + Send + 'static) -> pulsar_plugins::Subscription {
    CHANGED.subscribe(listener)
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

/// When the files were written that say how a project's packages stand: its
/// `Pulsar.toml` and `Pulsar.lock`, what the last sync generated, and what this
/// computer allows.
type Written = [Option<u128>; 4];

fn written(project: &Path, trust: &TrustStore) -> Written {
    [
        project.join("Pulsar.toml"),
        project.join(package_manager::LOCK_FILE),
        project.join(pulsar_project::paths::GENERATION_RECORD),
        trust.permissions_file(),
    ]
    .map(|path| {
        engine_fs::virtual_fs::metadata(&path)
            .ok()
            .and_then(|m| m.modified_ns)
    })
}

/// What an answer about a project's packages was made from, with the revision.
type Seen = (PathBuf, Written, u64);

fn seen(project: &Path, trust: &TrustStore) -> Seen {
    (project.to_path_buf(), written(project, trust), revision())
}

/// What is wrong with the packages of `project`. Blocks, so call it off the UI
/// thread. The store is looked at again only when one of the files of
/// [`written`] or the packages changed, so it can be polled.
pub fn project_problem(project: &Path) -> Option<Problem> {
    static LAST: Mutex<Option<(Seen, Option<Problem>)>> = Mutex::new(None);
    let seen = seen(project, &TrustStore::user());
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

/// The plugins of one downloaded package, and where the person stands on them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CodeState {
    /// Their names.
    pub plugins: Vec<String>,
    /// Its files, and the crates they bring in, are allowed on this machine.
    pub allowed: bool,
    /// This engine does not build it until the person tries anyway.
    pub other_engine: bool,
    /// A plugin that is on is left out of the game until they are.
    pub waiting: bool,
}

/// The downloaded packages of `project` that have plugins. Blocks.
fn code_of(project: &Path) -> BTreeMap<String, CodeState> {
    let trust = TrustStore::user();
    let waiting = package_plugins::awaiting(project, &trust);
    let mut code: BTreeMap<String, CodeState> = BTreeMap::new();
    for found in package_plugins::discover(project, &trust).0 {
        let state = code.entry(found.package.clone()).or_default();
        state.plugins.push(found.plugin.descriptor.name.clone());
        state.other_engine = !trust.runs_on_this_engine(&found.sha256, found.engine.as_ref());
        state.allowed = trust.allows_package(&found.sha256)
            && (state.other_engine || !waiting.contains(&found.package));
        state.waiting = waiting.contains(&found.package);
    }
    code
}

fn code_problem_of(waiting: &[String]) -> Option<Problem> {
    if waiting.is_empty() {
        return None;
    }
    Some(Problem {
        key: "packages:code",
        title: t!("Packages.Finding.Code.Title", ids = waiting.join(", ")).into_owned(),
        detail: t!("Packages.Finding.Code.Detail").into_owned(),
        button: t!("Packages.Finding.Button").into_owned(),
    })
}

/// The packages a sync left out of the game since it could not find out what
/// they would build, with why.
fn unchecked_problem_of(unchecked: &BTreeMap<String, String>) -> Option<Problem> {
    if unchecked.is_empty() {
        return None;
    }
    let ids: Vec<&str> = unchecked.keys().map(String::as_str).collect();
    let why: Vec<&str> = unchecked.values().map(String::as_str).collect();
    Some(Problem {
        key: "packages:unchecked",
        title: t!("Packages.Finding.Unchecked.Title", ids = ids.join(", ")).into_owned(),
        detail: why.join("\n"),
        button: t!("Packages.Finding.Button").into_owned(),
    })
}

/// The packages of `project` whose native code waits to be allowed, or was left
/// out of the game. Blocks, so call it off the UI thread; like
/// [`project_problem`] it can be polled.
pub fn code_problem(project: &Path) -> Option<Problem> {
    static LAST: Mutex<Option<(Seen, Option<Problem>)>> = Mutex::new(None);
    let trust = TrustStore::user();
    let seen = seen(project, &trust);
    let mut last = LAST.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some((before, problem)) = last.as_ref() {
        if *before == seen {
            return problem.clone();
        }
    }
    let problem = code_problem_of(&package_plugins::awaiting(project, &trust))
        .or_else(|| unchecked_problem_of(&package_plugins::unchecked(project, &trust)));
    *last = Some((seen, problem.clone()));
    problem
}

/// Whether opening the project downloads what it waits for, instead of saying
/// so: only when the person chose that, and only what the lock names. Files
/// that disagree are never resolved unasked.
fn downloads_on_open(problem: &Problem, chosen: bool) -> bool {
    chosen && problem.key == "packages:missing"
}

/// Plan, then write only if nothing forbids it by then: planning downloads,
/// and a game or a build can start meanwhile.
fn write_unless_blocked<P>(
    plan: impl FnOnce() -> Result<P, String>,
    blocked: impl FnOnce() -> Option<String>,
    write: impl FnOnce(&P) -> Result<(), String>,
) -> Result<P, String> {
    let plan = plan()?;
    if let Some(why) = blocked() {
        return Err(why);
    }
    write(&plan)?;
    Ok(plan)
}

/// Fetch what the lock of `project` names, and show it. Neither `Pulsar.toml`
/// nor `Pulsar.lock` changes.
fn download_locked(task: &TaskContext, project: &Path) -> Result<(), String> {
    let cancel = AtomicBool::new(false);
    let progress = |line: &str| {
        task.set_phase(line);
        if task.is_cancelled() {
            cancel.store(true, Ordering::Relaxed);
        }
    };
    let context = package_manager::Context {
        remotes: package_manager::Remotes::github(package_manager::user_cache_dir()),
        engine: package_manager::engine_version(),
        limits: package_manager::Limits::default(),
        cancel: &cancel,
        progress: &progress,
    };
    let restored = write_unless_blocked(
        || {
            package_manager::plan_restore(&context, project, true)
                .map_err(|error| error.to_string())
        },
        || view::blocked().map(view::headline),
        |plan| package_manager::apply(&context, plan).map_err(|error| error.to_string()),
    )
    .and_then(|plan| {
        for note in &plan.notes {
            tracing::warn!("{note}");
        }
        // Not once another project opened meanwhile.
        if engine_state::get_project_path()
            .map(PathBuf::from)
            .as_deref()
            != Some(project)
        {
            return Ok(());
        }
        package_manager::mount_project_packages(&package_manager::user_cache_dir(), project)
            .map_err(|error| error.to_string())
    });
    changed();
    restored
}

/// Marks the notice, so that a second one replaces it.
struct PackagesNotice;

/// Tell the person a project that just opened waits for its packages. Offers
/// Restore; downloads nothing until it is pressed, unless the person turned on
/// downloading on open.
pub fn notify_missing<V: 'static>(window: &mut Window, cx: &mut Context<V>) {
    let Some(project) = engine_state::get_project_path().map(PathBuf::from) else {
        return;
    };
    let handle = window.window_handle();
    let looked_at = project.clone();
    cx.in_task(
        TaskDescription::new(t!("Packages.Task.Status"), "packages", TaskDuration::Short),
        move |_| project_problem(&looked_at),
        move |_, problem, cx| {
            let Some(problem) = problem else { return };
            if !downloads_on_open(
                &problem,
                engine_state::settings::download_packages_on_open(),
            ) {
                push_notice(handle, problem, cx);
                return;
            }
            cx.in_task(
                TaskDescription::new(
                    t!("Packages.Progress.Restore"),
                    "packages",
                    TaskDuration::Long,
                ),
                move |task| download_locked(task, &project),
                move |_, downloaded, cx| {
                    if let Err(why) = downloaded {
                        let problem = Problem {
                            detail: why,
                            ..problem
                        };
                        push_notice(handle, problem, cx);
                    }
                },
            )
            .detach();
        },
    )
    .detach();
}

/// A warning that stays, with Restore on it.
fn push_notice<V: 'static>(handle: AnyWindowHandle, problem: Problem, cx: &mut Context<V>) {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_of_the_shown_packages_is_announced() {
        static TOLD: AtomicBool = AtomicBool::new(false);
        let _subscription = subscribe_changes(|| TOLD.store(true, Ordering::SeqCst));
        changed();
        assert!(TOLD.load(Ordering::SeqCst));
    }

    #[test]
    fn opening_downloads_only_what_the_lock_names_and_only_when_chosen() {
        let problem = |status| problem_of(&status).unwrap();
        let missing = problem(Status::Missing(vec!["acme.pack".into()]));
        assert!(downloads_on_open(&missing, true));
        assert!(!downloads_on_open(&missing, false));
        let changed = problem(Status::Changed("why".into()));
        assert!(!downloads_on_open(&changed, true));
    }

    #[test]
    fn code_that_waits_is_a_problem_that_names_its_packages() {
        assert_eq!(code_problem_of(&[]), None);
        let problem = code_problem_of(&["acme.pack".into()]).unwrap();
        assert_eq!(problem.key, "packages:code");
        assert!(problem.title.contains("acme.pack"));
        assert!(!downloads_on_open(&problem, true));
    }

    #[test]
    fn a_package_left_out_unchecked_is_a_problem_that_says_why() {
        assert_eq!(unchecked_problem_of(&BTreeMap::new()), None);
        let left_out = BTreeMap::from([("acme.pack".to_owned(), "no network".to_owned())]);
        let problem = unchecked_problem_of(&left_out).unwrap();
        assert!(problem.title.contains("acme.pack"));
        assert_eq!(problem.detail, "no network");
    }

    #[test]
    fn a_build_that_generated_the_game_is_noticed() {
        let dir = tempfile::tempdir().unwrap();
        let (project, trust) = (
            dir.path().join("game"),
            TrustStore::at(dir.path().join("data/trust.json")),
        );
        let mut before = written(&project, &trust);
        for file in [
            project.join("Pulsar.toml"),
            project.join("Pulsar.lock"),
            project.join(".pulsar/build/generated.json"),
            trust.permissions_file(),
        ] {
            engine_fs::virtual_fs::create_dir_all(file.parent().unwrap()).unwrap();
            engine_fs::virtual_fs::write_file(&file, b"{}").unwrap();
            let now = written(&project, &trust);
            assert_ne!(now, before, "{}", file.display());
            before = now;
        }
    }

    #[test]
    fn a_game_or_build_started_during_the_download_stops_the_write() {
        // Whether the game starts while the files download.
        let run = |starts: bool| {
            let started = std::cell::Cell::new(false);
            let written = std::cell::Cell::new(false);
            let result = write_unless_blocked(
                || {
                    started.set(starts);
                    Ok(())
                },
                || started.get().then(|| "a game runs".to_owned()),
                |()| {
                    written.set(true);
                    Ok(())
                },
            );
            (result, written.get())
        };
        assert_eq!(run(true), (Err("a game runs".to_owned()), false));
        assert_eq!(run(false), (Ok(()), true));
    }
}
