//! "Export as <format>...": writes an asset as a standard file the user picks
//! (`asset_export`). The formats offered are the exporters registered for the
//! file's type.

use std::path::{Path, PathBuf};

use asset_export::{destination_for, exporter_by_id, submit_export, Overwrite};
use gpui::*;
use rust_i18n::t;
use ui::notification::Notification;
use ui::ContextModal as _;

use crate::components::FileManagerDrawer;
use crate::utils::actions::ExportAsset;

/// A menu item per format `path` exports to, followed by a separator;
/// nothing for other files.
pub(crate) fn export_items(
    mut menu: ui::popup_menu::PopupMenu,
    path: &Path,
) -> ui::popup_menu::PopupMenu {
    let exporters = asset_export::exporters_for(path);
    if exporters.is_empty() {
        return menu;
    }
    for exporter in exporters {
        menu = menu.menu_with_icon(
            t!("FileManager.ExportAs", format = exporter.format_name()).to_string(),
            ui::Icon::new(ui::IconName::Import),
            Box::new(ExportAsset {
                item_path: path.to_string_lossy().to_string(),
                exporter: exporter.id().to_string(),
            }),
        );
    }
    menu.separator()
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("asset")
        .to_string()
}

pub(crate) fn handle_export_asset(
    d: &mut FileManagerDrawer,
    action: &ExportAsset,
    window: &mut Window,
    cx: &mut Context<FileManagerDrawer>,
) {
    let Some(root) = d.project_path.clone() else {
        return;
    };
    if engine_fs::is_cloud_path(&root) {
        window.push_notification(
            Notification::warning(
                "Export is unavailable for cloud projects. Download the project to a local folder first.",
            ),
            cx,
        );
        return;
    }
    let source = PathBuf::from(&action.item_path);
    let Some(exporter) = exporter_by_id(&action.exporter) else {
        return;
    };
    let extension = exporter.extension();
    let stem = source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("asset");
    let suggested = format!("{stem}.{extension}");
    // Outside the project where possible: a file written inside it is offered
    // for import again.
    let directory = dirs::download_dir()
        .or_else(|| source.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| root.clone());
    let picked = cx.prompt_for_new_path(&directory, Some(&suggested));
    let exporter_id = action.exporter.clone();
    cx.spawn_in(window, async move |this, cx| {
        let picked = match picked.await {
            Ok(Ok(Some(picked))) => picked,
            // Cancelled.
            Ok(Ok(None)) | Err(_) => return,
            Ok(Err(error)) => {
                let message = format!("Could not ask where to export: {error}");
                let _ = this.update_in(cx, |_this, window, cx| {
                    window.push_notification(Notification::error(message).autohide(false), cx);
                });
                return;
            }
        };
        let (destination, renamed) = destination_for(&picked, extension);
        // The dialog asked about replacing the name it was given, not another.
        let overwrite = if renamed {
            Overwrite::Refuse
        } else {
            Overwrite::Replace
        };
        let written = file_name(&destination);
        let (tx, rx) = smol::channel::bounded(1);
        submit_export(
            root,
            &exporter_id,
            source,
            destination,
            overwrite,
            move |outcome| {
                let _ = tx.try_send(outcome);
            },
        );
        let Ok(outcome) = rx.recv().await else {
            return;
        };
        let notification = match outcome {
            Ok(lost) if lost.is_empty() => Notification::success(format!("Exported {written}")),
            Ok(lost) => Notification::warning(format!(
                "Exported {written}. Not in the file: {}",
                lost.join(" ")
            ))
            .autohide(false),
            Err(error) => {
                Notification::error(format!("Export of {written} failed: {error}")).autohide(false)
            }
        };
        let _ = this.update_in(cx, |_this, window, cx| {
            window.push_notification(notification, cx);
        });
    })
    .detach();
}
