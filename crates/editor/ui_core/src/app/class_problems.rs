//! Class problems in the problems panel: the one-language-per-class rule
//! (`pulsar_class::ClassProblem`).
//!
//! The host owns the rule, so the panel shows a class that is two languages'
//! (or whose module another language wrote) whichever languages are enabled.
//! The project's classes are scanned on a worker, once when the project
//! opens and then after a change to the project's files (`engine_fs::events`:
//! a class folder created, a module written, also by another program), to the
//! plugin set (enabling or disabling a language changes which markers count)
//! or to a setting (which language servers are on), under their own source.
//! The same scan discovers installable language servers for the footer.

use std::path::PathBuf;
use std::time::Duration;

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::{Context, Entity, WeakEntity};
use pulsar_lsp::LanguageServers;
use tokio::sync::broadcast::error::TryRecvError;
use ui_common::in_task::InTask as _;
use ui_problems::{Diagnostic, DiagnosticSeverity, ProblemsDrawer};

/// The drawer's source name for these diagnostics.
const SOURCE: &str = "Classes";
/// How long the changes of one burst (a save, a checkout) are collected.
const BURST: Duration = Duration::from_millis(500);

/// Follow the class problems of `project` into `drawer` for the app's
/// lifetime. A window with no project has none.
pub(crate) fn watch<T: 'static>(
    drawer: Entity<ProblemsDrawer>,
    servers: &Entity<LanguageServers>,
    project: Option<PathBuf>,
    cx: &mut Context<T>,
) {
    let Some(project) = project else {
        return;
    };
    let drawer = drawer.downgrade();
    let servers = servers.downgrade();
    let mut files = engine_fs::events::subscribe();
    let mut disk = engine_fs::events::subscribe_disk_changes();
    // Holds one wake-up for the plugin set and the settings.
    let (wake, woken) = smol::channel::bounded::<()>(1);
    let plugins = {
        let wake = wake.clone();
        pulsar_plugins::subscribe_changes(move || {
            let _ = wake.try_send(());
        })
    };
    let settings = engine_state::global_config().on_any_change(move |_| {
        let _ = wake.try_send(());
    });
    cx.spawn(async move |_, cx| {
        let _subscriptions = (plugins, settings);
        loop {
            let Ok(task) = servers.update(cx, |servers, cx| {
                scan(project.clone(), drawer.clone(), servers, cx)
            }) else {
                break;
            };
            task.await;
            smol::future::or(
                project_file_change(&mut files, &project),
                smol::future::or(
                    async {
                        // Lagged is a change too.
                        let _ = disk.recv().await;
                    },
                    async {
                        let _ = woken.recv().await;
                    },
                ),
            )
            .await;
            cx.background_executor().timer(BURST).await;
            // The rest of the burst is this rescan's too.
            project_files_changed(&mut files, &project);
            while !matches!(
                disk.try_recv(),
                Err(TryRecvError::Empty | TryRecvError::Closed)
            ) {}
            let _ = woken.try_recv();
        }
    })
    .detach();
}

fn scan(
    project: PathBuf,
    drawer: WeakEntity<ProblemsDrawer>,
    servers: &LanguageServers,
    cx: &mut Context<LanguageServers>,
) -> gpui::Task<()> {
    let mut discovery = servers.class_server_scan(cx);
    cx.in_task(
        TaskDescription::new(
            "Check project classes",
            "language-check",
            TaskDuration::Short,
        ),
        move |task| {
            task.set_phase("Finding classes");
            let dirs = pulsar_class::find_class_dirs(&project);
            task.set_phase("Checking class languages and servers");
            let problems = pulsar_class::language::visit_class_languages(&dirs, |language, dir| {
                if let Some(scan) = &mut discovery {
                    scan.observe(language, dir);
                }
            });
            (problems, discovery)
        },
        move |servers, (problems, discovery), cx| {
            let diagnostics = problems.iter().map(diagnostic).collect();
            let _ = drawer.update(cx, |drawer, cx| {
                drawer.set_source_diagnostics(SOURCE, diagnostics, cx)
            });
            if let Some(scan) = discovery {
                servers.apply_class_scan(scan, cx);
            }
        },
    )
}

pub(super) type FileEvents = tokio::sync::broadcast::Receiver<engine_fs::events::FsEvent>;

/// Whether `event` is about a project file, build and VCS folders aside.
fn is_project_file(event: &engine_fs::events::FsEvent, project: &std::path::Path) -> bool {
    event.path.starts_with(project)
        && !engine_fs::file_index::is_unindexed_path(project, &event.path)
}

/// Waits for a change to a project file. A lagged receiver dropped events,
/// which counts as a change; a closed one never wakes.
pub(super) async fn project_file_change(files: &mut FileEvents, project: &std::path::Path) {
    use tokio::sync::broadcast::error::RecvError;
    loop {
        match files.recv().await {
            Ok(event) if is_project_file(&event, project) => return,
            Ok(_) => {}
            Err(RecvError::Lagged(_)) => return,
            Err(RecvError::Closed) => return std::future::pending().await,
        }
    }
}

/// Whether any project file changed among the queued events. Takes all of them.
pub(super) fn project_files_changed(files: &mut FileEvents, project: &std::path::Path) -> bool {
    let mut changed = false;
    loop {
        match files.try_recv() {
            Ok(event) => changed |= is_project_file(&event, project),
            Err(TryRecvError::Lagged(_)) => changed = true,
            Err(TryRecvError::Empty | TryRecvError::Closed) => return changed,
        }
    }
}

fn diagnostic(problem: &pulsar_class::ClassProblem) -> Diagnostic {
    Diagnostic {
        file_path: problem.file().display().to_string(),
        line: 0,
        column: 0,
        end_line: None,
        end_column: None,
        severity: DiagnosticSeverity::Error,
        message: problem.to_string(),
        source: Some(SOURCE.to_owned()),
        hints: Vec::new(),
        subitems: Vec::new(),
        loading_actions: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_fs::events::{FsChangeKind, FsEvent, FsEventSource};
    use std::path::Path;
    use tokio::sync::broadcast;

    fn event(path: &str) -> FsEvent {
        FsEvent {
            path: PathBuf::from(path),
            kind: FsChangeKind::Modified,
            source: FsEventSource::Local,
        }
    }

    #[test]
    fn a_change_inside_the_project_triggers_a_rescan_once() {
        let project = Path::new("/proj");
        let (tx, mut rx) = broadcast::channel(8);
        assert!(!project_files_changed(&mut rx, project), "nothing queued");

        tx.send(event("/elsewhere/a.json")).unwrap();
        tx.send(event("/proj/target/debug/x")).unwrap();
        assert!(
            !project_files_changed(&mut rx, project),
            "outside, or a build folder"
        );

        tx.send(event("/proj/src/classes/Door.class/graph.json"))
            .unwrap();
        tx.send(event("/proj/src/classes/Door.class/prefab.json"))
            .unwrap();
        assert!(project_files_changed(&mut rx, project));
        assert!(
            !project_files_changed(&mut rx, project),
            "the burst was taken"
        );
    }

    #[test]
    fn waiting_skips_what_is_not_a_project_file() {
        let project = Path::new("/proj");
        let (tx, mut rx) = broadcast::channel(8);
        tx.send(event("/elsewhere/a")).unwrap();
        tx.send(event("/proj/src/a.rs")).unwrap();
        tx.send(event("/elsewhere/b")).unwrap();
        smol::block_on(project_file_change(&mut rx, project));
        assert_eq!(rx.len(), 1, "stopped at the project's file");
    }

    #[test]
    fn dropped_events_count_as_a_change() {
        let (tx, mut rx) = broadcast::channel(1);
        tx.send(event("/elsewhere/a")).unwrap();
        tx.send(event("/elsewhere/b")).unwrap();
        assert!(project_files_changed(&mut rx, Path::new("/proj")));
    }
}
