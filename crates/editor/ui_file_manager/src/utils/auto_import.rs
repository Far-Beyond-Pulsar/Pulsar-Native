//! Importing new files without asking, for the formats the user chose that
//! for in the import window's presets.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use asset_import::{ImportError, ImportPresets, ImportRequest};
use gpui::*;
use rust_i18n::t;
use ui::button::Button;
use ui::notification::Notification;
use ui::ContextModal as _;

use crate::configurator::{save_presets, tell_host};

type FilesByFormat = BTreeMap<String, Vec<PathBuf>>;

/// Import those of `found` that need no question, and give the others to
/// `ask`, with the formats that have settings of a last import.
pub(crate) fn import_or_ask(
    project_root: PathBuf,
    found: FilesByFormat,
    host: AnyWindowHandle,
    ask: impl FnOnce(PathBuf, FilesByFormat, BTreeSet<String>, AnyWindowHandle, &mut App) + 'static,
    cx: &mut App,
) {
    // The scan that new files set off would offer them a second time.
    for sources in found.values() {
        crate::utils::import_scan::mark_offered(&project_root, sources);
    }
    let (tx, rx) = smol::channel::bounded(1);
    let (root, files) = (project_root.clone(), found.clone());
    editor_task_queue::global().submit(
        editor_task_queue::TaskDescription::new(
            "Read import presets",
            "import",
            editor_task_queue::TaskDuration::Short,
        ),
        move |_| {
            let presets = ImportPresets::load(&root);
            let (requests, others) = presets.split_automatic(&root, files);
            let with_last = presets.formats.into_iter();
            let with_last = with_last.filter(|(_, format)| format.last.is_some());
            let with_last: BTreeSet<String> = with_last.map(|(ext, _)| ext).collect();
            let _ = tx.send_blocking((requests, others, with_last));
            Ok::<(), String>(())
        },
    );
    cx.spawn(async move |cx| {
        // A closed channel means the task failed; then every file is asked about.
        let split = rx.recv().await;
        let (requests, others, with_last) =
            split.unwrap_or_else(|_| (Vec::new(), found, BTreeSet::new()));
        if !others.is_empty() {
            let root = project_root.clone();
            cx.update(|cx| ask(root, others, with_last, host, cx));
        }
        if !requests.is_empty() {
            import(project_root, requests, host, cx).await;
        }
    })
    .detach();
}

/// Run `requests` and say in `host` how they ended.
async fn import(
    project_root: PathBuf,
    requests: Vec<ImportRequest>,
    host: AnyWindowHandle,
    cx: &mut AsyncApp,
) {
    let (tx, rx) = smol::channel::unbounded();
    for request in requests {
        let tx = tx.clone();
        asset_import::submit(
            request,
            Arc::new(move |outcome| {
                let _ = tx.try_send(outcome);
            }),
        );
    }
    drop(tx);
    let (mut imported, mut failed) = (FilesByFormat::new(), 0);
    while let Ok(outcome) = rx.recv().await {
        match outcome.result {
            Ok(_) => {
                let ext = outcome.source.extension().unwrap_or_default();
                let ext = ext.to_string_lossy().to_ascii_lowercase();
                imported.entry(ext).or_default().push(outcome.source);
            }
            Err(ImportError::Failed(_)) => failed += 1,
            Err(ImportError::Cancelled) => {}
        }
    }
    cx.update(|cx| {
        if failed > 0 {
            tell_host(host, 0, failed, cx);
        }
        if !imported.is_empty() {
            say_imported(project_root, imported, host, cx);
        }
    });
}

/// Say which files were imported, with a button to be asked from now on.
fn say_imported(
    project_root: PathBuf,
    imported: FilesByFormat,
    host: AnyWindowHandle,
    cx: &mut App,
) {
    let count: usize = imported.values().map(Vec::len).sum();
    let title = if count == 1 {
        t!("FileManager.Import.ImportedNewFile").to_string()
    } else {
        t!("FileManager.Import.ImportedNewFiles", count = count).to_string()
    };
    let text = crate::utils::import_scan::new_files_text(&project_root, &imported);
    let formats: Vec<String> = imported.into_keys().collect();
    let notification = Notification::success(text)
        .title(title)
        .autohide(false)
        .action(move |_, cx| {
            let (root, formats) = (project_root.clone(), formats.clone());
            Button::new("import-ask-again")
                .label(t!("FileManager.Import.AskNextTime").to_string())
                .on_click(cx.listener(move |message, _, window, cx| {
                    message.dismiss(window, cx);
                    let host = window.window_handle();
                    for ext in &formats {
                        let edit = |presets: &mut asset_import::FormatPresets| {
                            presets.automatic = None;
                        };
                        save_presets(root.clone(), ext.clone(), edit, host, cx);
                    }
                }))
        });
    let _ = host.update(cx, |_, window, cx| {
        window.push_notification(notification, cx);
    });
}
