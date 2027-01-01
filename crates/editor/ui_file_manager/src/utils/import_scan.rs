//! Offering imports for source files the project already holds.
//!
//! When the drawer opens a project, and whenever an importable file in it is
//! added or changed, it scans (as a task in the Tasks window) for importable
//! sources — FBX, OBJ, … — with no import record, and for linked sources that
//! changed since they were imported. Unlinked sources are announced in a
//! message that opens the import window; changed ones get a one-click reimport.
//! Each is offered once per session ([`asset_import::OfferedOnce`]), however
//! many drawers scan.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use notify::Watcher as _;
use parking_lot::Mutex;
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::notification::Notification;
use ui::{h_flex, ContextModal as _, Sizable as _};

use crate::components::FileManagerDrawer;

/// What this session already offered, shared by every drawer.
static OFFERED: LazyLock<Mutex<asset_import::OfferedOnce>> = LazyLock::new(Default::default);

/// Remember `sources` as offered, so that no scan offers them again this session.
pub(crate) fn mark_offered(project_root: &Path, sources: &[PathBuf]) {
    OFFERED.lock().mark(project_root, sources);
}

/// Cloud projects cannot use the local-path importers yet. Explain that once
/// per project per session instead of silently skipping every drawer scan.
static CLOUD_IMPORT_NOTICE: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);

/// The files each project's message is about, by format, and the message.
#[derive(Default)]
struct NewFiles(HashMap<PathBuf, (BTreeMap<String, Vec<PathBuf>>, WeakEntity<Notification>)>);

impl Global for NewFiles {}

/// Say in `host` that `found` can be imported, with a button that opens the
/// import window. A message that still shows gets the files added; closing it
/// means later. `with_last` are the formats that have settings of a last
/// import: when all the files do, a second button imports them with those.
pub(crate) fn announce_new_files(
    project_root: PathBuf,
    mut found: BTreeMap<String, Vec<PathBuf>>,
    with_last: BTreeSet<String>,
    host: AnyWindowHandle,
    cx: &mut App,
) {
    struct NewFilesMessage;
    let new_files = &mut cx.default_global::<NewFiles>().0;
    if let Some((shown, message)) = new_files.remove(&project_root) {
        if message.upgrade().is_some() {
            for (ext, files) in shown {
                let all = found.entry(ext).or_default();
                all.extend(files);
                all.sort();
                all.dedup();
            }
        }
    }
    let count: usize = found.values().map(Vec::len).sum();
    let title = if count == 1 {
        t!("FileManager.Import.NewFile").to_string()
    } else {
        t!("FileManager.Import.NewFiles", count = count).to_string()
    };
    let all_have_last = found.keys().all(|ext| with_last.contains(ext));
    let root = project_root.clone();
    let last_root = project_root.clone();
    let notification = Notification::info(new_files_text(&project_root, &found))
        .id1::<NewFilesMessage>(SharedString::from(project_root.display().to_string()))
        .title(title)
        .autohide(false)
        .when(all_have_last, |message| {
            message.content(move |_, cx| {
                let root = last_root.clone();
                let button = Button::new("import-new-files-last")
                    .label(t!("FileManager.Import.WithLast").to_string())
                    .outline()
                    .small()
                    .on_click(cx.listener(move |message, _, window, cx| {
                        message.dismiss(window, cx);
                        let (root, host) = (root.clone(), window.window_handle());
                        cx.defer(move |cx| {
                            if let Some(files) = take_new_files(&root, cx) {
                                let import = crate::configurator::import_with_last_settings;
                                import(root, files, host, cx);
                            }
                        });
                    }));
                h_flex().pt_2().child(button).into_any_element()
            })
        })
        .action(move |_, cx| {
            let root = root.clone();
            Button::new("import-new-files")
                .label(t!("FileManager.Import.Open").to_string())
                .primary()
                .on_click(cx.listener(move |message, _, window, cx| {
                    message.dismiss(window, cx);
                    let (root, host) = (root.clone(), window.window_handle());
                    cx.defer(move |cx| open_new_files(root, host, cx));
                }))
        });
    let message = host.update(cx, |_, window, cx| {
        window.push_notification(notification, cx);
        window.notifications(cx).last().map(Entity::downgrade)
    });
    if let Ok(Some(message)) = message {
        cx.default_global::<NewFiles>()
            .0
            .insert(project_root, (found, message));
    }
}

/// Open the import window with the files the project's message is about.
pub(crate) fn open_new_files(project_root: PathBuf, host: AnyWindowHandle, cx: &mut App) {
    if let Some(files) = take_new_files(&project_root, cx) {
        crate::configurator::offer_found_files(project_root, files, host, cx);
    }
}

/// The files the project's message is about, which is answered with this.
fn take_new_files(project_root: &Path, cx: &mut App) -> Option<BTreeMap<String, Vec<PathBuf>>> {
    let new_files = &mut cx.default_global::<NewFiles>().0;
    Some(new_files.remove(project_root)?.0)
}

/// Which files are new: `4 FBX, 2 OBJ · assets/meshes, assets/props`.
pub(crate) fn new_files_text(
    project_root: &Path,
    found: &BTreeMap<String, Vec<PathBuf>>,
) -> String {
    const FOLDERS_NAMED: usize = 3;
    let formats: Vec<String> = found
        .iter()
        .map(|(ext, files)| format!("{} {}", files.len(), ext.to_uppercase()))
        .collect();
    let folders: BTreeSet<String> = found
        .values()
        .flatten()
        .filter_map(|file| {
            let key = asset_import::db::relative_key(project_root, file);
            Some(key.rsplit_once('/')?.0.to_owned())
        })
        .collect();
    let mut named: Vec<&str> = folders
        .iter()
        .take(FOLDERS_NAMED)
        .map(String::as_str)
        .collect();
    if folders.len() > FOLDERS_NAMED {
        named.push("…");
    }
    let formats = formats.join(", ");
    if named.is_empty() {
        formats
    } else {
        format!("{formats} · {}", named.join(", "))
    }
}

/// How long the watcher waits for a burst of changes (a copy, a save) to
/// settle before rescanning.
const SETTLE: Duration = Duration::from_millis(500);

/// Keeps a drawer's import watcher running; dropping it stops the watcher.
pub struct ImportWatch {
    _watcher: notify::RecommendedWatcher,
    _rescans: Task<()>,
}

impl FileManagerDrawer {
    /// Scan the open project for importable files and out-of-date links.
    pub fn scan_for_imports(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.project_path.clone() else {
            return;
        };
        if engine_fs::is_cloud_path(&root) {
            if CLOUD_IMPORT_NOTICE.lock().insert(root.clone()) {
                window.push_notification(
                    Notification::warning(
                        "Import scanning is unavailable for cloud projects. Download the project to a local folder to import source files.",
                    )
                    .autohide(false),
                    cx,
                );
            }
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let (tx, rx) = smol::channel::bounded(1);
            // `take_new` reads the sources' times: on the scan's thread.
            let scanned = root.clone();
            asset_import::submit_scan(root.clone(), move |report| {
                let _ = tx.try_send(OFFERED.lock().take_new(&scanned, report));
            });
            let Ok(report) = rx.recv().await else {
                return;
            };
            if report.is_empty() {
                return;
            }
            let _ = this.update_in(cx, |_this, window, cx| {
                if !report.out_of_date.is_empty() {
                    let sources: Vec<String> = report
                        .out_of_date
                        .iter()
                        .map(|record| record.source.clone())
                        .collect();
                    let root = root.clone();
                    window.push_notification(
                        Notification::warning(format!(
                            "{} linked source file(s) changed since they were imported",
                            sources.len()
                        ))
                        .autohide(false)
                        .action(move |_window, _cx| {
                            let (root, sources) = (root.clone(), sources.clone());
                            Button::new("reimport-changed")
                                .label(t!("FileManager.Reimport").to_string())
                                .primary()
                                .on_click(move |_, _, _| {
                                    for source in &sources {
                                        asset_import::submit_reimport(root.clone(), source);
                                    }
                                })
                        }),
                        cx,
                    );
                }
                if !report.missing.is_empty() {
                    tracing::warn!(
                        count = report.missing.len(),
                        "linked import sources are missing from the project"
                    );
                }
                if !report.unlinked.is_empty() {
                    // After this update: the window is in use until then.
                    let host = window.window_handle();
                    cx.defer(move |cx| {
                        crate::utils::auto_import::import_or_ask(
                            root,
                            report.unlinked,
                            host,
                            announce_new_files,
                            cx,
                        )
                    });
                }
            });
        })
        .detach();
    }

    /// Rescan whenever an importable file in the project is added or
    /// changed, once the changes settle. `None` for cloud projects and when
    /// the platform watcher can't start.
    pub fn watch_for_imports(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ImportWatch> {
        let root = self.project_path.clone()?;
        if engine_fs::is_cloud_path(&root) {
            return None;
        }
        let (tx, rx) = smol::channel::unbounded::<()>();
        let filter_root = root.clone();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let Ok(event) = event else {
                    return;
                };
                let relevant = matches!(
                    event.kind,
                    notify::EventKind::Create(_) | notify::EventKind::Modify(_)
                ) && event
                    .paths
                    .iter()
                    .any(|path| asset_import::affects_scan(&filter_root, path));
                if relevant {
                    let _ = tx.try_send(());
                }
            })
            .inspect_err(|error| tracing::warn!("import watcher unavailable: {error}"))
            .ok()?;
        watcher
            .watch(&root, notify::RecursiveMode::Recursive)
            .inspect_err(|error| {
                tracing::warn!("cannot watch {} for imports: {error}", root.display())
            })
            .ok()?;

        let rescans = cx.spawn_in(window, async move |this, cx| {
            while rx.recv().await.is_ok() {
                // Let the burst finish, then scan once for all of it.
                cx.background_executor().timer(SETTLE).await;
                while rx.try_recv().is_ok() {}
                if this
                    .update_in(cx, |drawer, window, cx| drawer.scan_for_imports(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        Some(ImportWatch {
            _watcher: watcher,
            _rescans: rescans,
        })
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: with it comes gpui's `test`, which shadows the built-in one.
    use super::{new_files_text, BTreeMap, Path};

    #[test]
    fn the_message_names_formats_and_folders() {
        let root = Path::new("/project");
        let files = |names: &[&str]| names.iter().map(|name| root.join(name)).collect();
        let found = BTreeMap::from([
            ("fbx".to_owned(), files(&["a/x.fbx", "a/y.fbx", "b/z.fbx"])),
            ("obj".to_owned(), files(&["rock.obj"])),
        ]);
        assert_eq!(new_files_text(root, &found), "3 FBX, 1 OBJ · a, b");
        let found = BTreeMap::from([("obj".to_owned(), files(&["rock.obj"]))]);
        assert_eq!(new_files_text(root, &found), "1 OBJ");
    }
}
