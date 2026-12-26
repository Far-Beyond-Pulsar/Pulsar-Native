use gpui::prelude::*;
use gpui::*;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use ui::notification::Notification;
use ui::ContextModal;
use ui_common::file_tabs;

use crate::components::FileManagerDrawer;
use crate::utils::open_tabs;
use crate::utils::operations::FileOperations;

impl FileManagerDrawer {
    /// Move `paths` into `target`, and the open tabs of what was moved along:
    /// also of those before one that could not be.
    fn move_with_tabs(&self, paths: &[PathBuf], target: &Path, cx: &mut App) -> anyhow::Result<()> {
        for path in paths {
            let moved = target.join(path.file_name().unwrap_or_default());
            if moved == *path {
                continue; // There already.
            }
            if let Some(reason) = open_tabs::rename_refused(path, &moved, cx) {
                anyhow::bail!(reason);
            }
        }
        let mut moved = Vec::new();
        let result = self.operations.move_items(paths, target, &mut moved);
        for (from, to) in &moved {
            open_tabs::renamed(from, to, cx);
        }
        result
    }

    pub fn handle_drop_on_folder_new(
        &mut self,
        target: &Path,
        paths: &[PathBuf],
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.breadcrumb_hover_timer = None;
        self.breadcrumb_hover_path = None;
        let t = target.to_path_buf();
        let s = paths.to_vec();
        if s.contains(&t) || s.iter().any(|p| t.starts_with(p)) {
            tracing::warn!("Invalid drop target");
            return;
        }
        match self.move_with_tabs(&s, &t, cx) {
            Ok(_) => {
                self.selected_items.clear();
                self.refresh_folder_tree(cx);
                self.mark_directory_cache_dirty();
                self.selected_folder = Some(t);
                self.hovered_drop_folder = None;
                self.show_drop_hint = false;
                for p in &s {
                    let n = p
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("file")
                        .to_string();
                    w.push_notification(Notification::success(format!("Moved \"{}\"", n)), cx);
                }
            }
            Err(e) => {
                tracing::error!("Failed to move items: {}", e);
                w.push_notification(Notification::error(e.to_string()), cx);
                self.hovered_drop_folder = None;
                self.show_drop_hint = false;
            }
        }
        cx.notify();
    }

    pub fn handle_external_drop_on_folder(
        &mut self,
        target: &Path,
        paths: &[PathBuf],
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bring_external_files_in(target, paths, true, w, cx);
    }

    /// Copy files from outside the project into the folder being listed, as
    /// a drop from the OS does but leaving the originals where they are. An
    /// Assets menu's Import uses it.
    ///
    /// A file already in the project is not copied; if it is a source model
    /// it is offered for import where it is.
    pub fn import_files(&mut self, paths: &[PathBuf], w: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self
            .selected_folder
            .clone()
            .or_else(|| self.project_path.clone())
        else {
            return;
        };
        let in_project = |path: &Path| {
            self.project_path
                .as_deref()
                .is_some_and(|root| path.starts_with(root))
        };
        let (inside, outside): (Vec<PathBuf>, Vec<PathBuf>) = paths
            .iter()
            .cloned()
            .partition(|path| in_project(path.as_path()));
        let models: std::collections::BTreeMap<String, Vec<PathBuf>> = inside
            .into_iter()
            .filter_map(|path| {
                let ext = path.extension()?.to_str()?.to_ascii_lowercase();
                asset_import::importer_for(&ext)
                    .is_some()
                    .then_some((ext, path))
            })
            .fold(Default::default(), |mut by_ext, (ext, path)| {
                by_ext.entry(ext).or_default().push(path);
                by_ext
            });
        if let (Some(root), false) = (self.project_path.clone(), models.is_empty()) {
            let host = w.window_handle();
            cx.defer(move |cx| offer_dropped(root, models, host, cx));
        }
        if !outside.is_empty() {
            self.bring_external_files_in(&target, &outside, false, w, cx);
        }
    }

    /// Bring `paths` into `target`: other files moved (`move_others`) or
    /// copied, source models copied and offered for import. One whose name is
    /// taken there is skipped rather than overwriting what is there.
    fn bring_external_files_in(
        &mut self,
        target: &Path,
        paths: &[PathBuf],
        move_others: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.breadcrumb_hover_timer = None;
        self.breadcrumb_hover_path = None;
        if paths.is_empty() {
            return;
        }
        let t = target.to_path_buf();
        // Two of them can have the same name, from different folders.
        let mut names = HashSet::new();
        let (taken, s): (Vec<PathBuf>, Vec<PathBuf>) = paths.iter().cloned().partition(|path| {
            path.file_name().is_some_and(|name| {
                let to = t.join(name);
                open_tabs::is_taken(&to, cx) || !names.insert(pulsar_lsp::path_key(&to))
            })
        });
        for path in &taken {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
            w.push_notification(
                Notification::warning(format!(
                    "\"{name}\" was not imported: the folder already has a file with that name"
                )),
                cx,
            );
        }
        // Model files are converted to engine-native `.mesh` assets in the target
        // folder — the source model itself is NOT brought into the project. Other
        // files (textures, etc.) are copied/moved in as-is.
        let (models, others): (Vec<PathBuf>, Vec<PathBuf>) = s.iter().cloned().partition(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .map(|ext| asset_import::importer_for(ext).is_some())
                .unwrap_or(false)
        });

        // Not a failed move, for which the file is copied instead.
        let (refused, others): (Vec<PathBuf>, Vec<PathBuf>) =
            others
                .into_iter()
                .partition(|path| match file_tabs::rename_refused(path, cx) {
                    Some(reason) if move_others => {
                        w.push_notification(Notification::warning(reason), cx);
                        true
                    }
                    _ => false,
                });
        tracing::debug!("{} files not moved: open in an editor", refused.len());

        let mut any_ok = false;

        // Bring non-model files in unchanged.
        if !others.is_empty() {
            let r = if move_others {
                match self.move_with_tabs(&others, &t, cx) {
                    Ok(_) => Ok(()),
                    Err(e) => {
                        tracing::warn!("External move failed: {}, fallback copy", e);
                        FileOperations::copy_items(&others, &t)
                    }
                }
            } else {
                FileOperations::copy_items(&others, &t)
            };
            match r {
                Ok(_) => {
                    any_ok = true;
                    for p in &others {
                        let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("file");
                        w.push_notification(
                            Notification::success(format!("Imported \"{}\"", n)),
                            cx,
                        );
                    }
                }
                Err(e) => tracing::error!("Failed to import files: {}", e),
            }
        }

        // Source models are copied into the project as-is, then offered for
        // import like any other importable file the project holds: the import
        // window lets the user keep or convert them. Nothing is converted
        // behind the user's back.
        //
        // NOTE: The modal MUST be opened asynchronously (on the next frame)
        // rather than synchronously during the drop handler. Opening a modal
        // re-enters the event loop, which on macOS prevents the
        // `performDragOperation` callback from returning and releasing the
        // `NSDraggingSession`. This would silently break all subsequent drops.
        if !models.is_empty() {
            match FileOperations::copy_items(&models, &t) {
                Ok(()) => {
                    any_ok = true;
                    if let Some(root) = self.project_path.clone() {
                        let mut by_ext: std::collections::BTreeMap<String, Vec<PathBuf>> =
                            Default::default();
                        for src in &models {
                            let (Some(name), Some(ext)) =
                                (src.file_name(), src.extension().and_then(|e| e.to_str()))
                            else {
                                continue;
                            };
                            by_ext
                                .entry(ext.to_ascii_lowercase())
                                .or_default()
                                .push(t.join(name));
                        }
                        let host = w.window_handle();
                        cx.defer(move |cx| offer_dropped(root, by_ext, host, cx));
                    }
                }
                Err(e) => tracing::error!("Failed to copy models into the project: {}", e),
            }
        }

        if any_ok {
            self.selected_items.clear();
            self.refresh_folder_tree(cx);
            self.mark_directory_cache_dirty();
            self.selected_folder = Some(t);
        }
        self.hovered_drop_folder = None;
        self.show_drop_hint = false;
        cx.notify();
    }

    pub fn start_breadcrumb_hover_timer(&mut self, path: &Path, cx: &mut Context<Self>) {
        let p = path.to_path_buf();
        if self.breadcrumb_hover_path.as_ref() == Some(&p) {
            return;
        }
        self.breadcrumb_hover_timer = None;
        self.breadcrumb_hover_path = Some(p.clone());
        self.breadcrumb_hover_timer = Some(cx.spawn(async move |d, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(500))
                .await;
            let _ = cx.update(|cx| {
                d.update(cx, |d, cx| {
                    if !cx.has_active_drag() {
                        d.breadcrumb_hover_timer = None;
                        d.breadcrumb_hover_path = None;
                        return;
                    }
                    d.selected_folder = Some(p);
                    d.breadcrumb_hover_timer = None;
                    d.breadcrumb_hover_path = None;
                    cx.notify();
                })
            });
        }));
    }
}

/// Import the dropped files that need no question, and offer the others.
fn offer_dropped(
    project_root: PathBuf,
    by_ext: std::collections::BTreeMap<String, Vec<PathBuf>>,
    host: AnyWindowHandle,
    cx: &mut App,
) {
    crate::utils::auto_import::import_or_ask(
        project_root,
        by_ext,
        host,
        |root, by_ext, _, host, cx| crate::configurator::offer_import(root, by_ext, host, cx),
        cx,
    );
}

pub fn cancel_drag(d: &mut FileManagerDrawer, cx: &mut gpui::Context<FileManagerDrawer>) {
    d.breadcrumb_hover_timer = None;
    d.breadcrumb_hover_path = None;
    if d.asset_drag_emitted {
        d.asset_drag_emitted = false;
        cx.emit(ui_types_common::DragEvent::AssetDragCancelled);
    }
}
