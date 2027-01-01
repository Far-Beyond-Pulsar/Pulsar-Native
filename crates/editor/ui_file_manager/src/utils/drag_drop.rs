use gpui::prelude::*;
use gpui::*;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use ui::notification::Notification;
use ui::ContextModal;
use ui_common::file_tabs;

use crate::components::FileManagerDrawer;
use crate::utils::moves::say;
use crate::utils::open_tabs;
use crate::utils::project_files::crosses_volumes;

impl FileManagerDrawer {
    /// Move `paths` into `target`, and the open tabs of what was moved along:
    /// also of those before one that could not be.
    /// Each one that was is added to `moved`, from where and to where.
    fn move_with_tabs(
        &self,
        paths: &[PathBuf],
        target: &Path,
        moved: &mut Vec<(PathBuf, PathBuf)>,
        cx: &mut App,
    ) -> anyhow::Result<()> {
        for path in paths {
            let to = target.join(path.file_name().unwrap_or_default());
            if to == *path {
                continue; // There already.
            }
            if let Some(reason) = open_tabs::rename_refused(path, &to, cx) {
                anyhow::bail!(reason);
            }
        }
        let result = self.operations.move_items(paths, target, moved);
        for (from, to) in moved.iter() {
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
        let planned = s.iter().filter_map(|path| {
            let to = t.join(path.file_name()?);
            (to != *path).then(|| (path.clone(), to))
        });
        let window = w.window_handle();
        self.move_updating(planned.collect(), cx, move |drawer, cx| {
            let mut moved = Vec::new();
            let result = drawer.move_with_tabs(&s, &t, &mut moved, cx);
            drawer.dropped_on_folder(result, &s, t, window, cx);
            moved
        });
    }

    /// Show the outcome of a drop of `paths` on the folder `target`.
    fn dropped_on_folder(
        &mut self,
        result: anyhow::Result<()>,
        paths: &[PathBuf],
        target: PathBuf,
        window: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        self.hovered_drop_folder = None;
        self.show_drop_hint = false;
        match result {
            Ok(()) => {
                self.selected_items.clear();
                self.refresh_folder_tree(cx);
                self.mark_directory_cache_dirty();
                self.selected_folder = Some(target);
                for path in paths {
                    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
                    let message = Notification::success(format!("Moved \"{name}\""));
                    say(Some(window), message, cx);
                }
            }
            Err(error) => {
                tracing::error!("Failed to move items: {error}");
                say(Some(window), Notification::error(error.to_string()), cx);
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
                self.name_taken(&to, cx) || !names.insert(pulsar_lsp::path_key(&to))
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
        // Moves within a drive are renames and happen here; copies, and moves
        // from another drive, can be large and run in the background
        // (`start_copies`, `start_moves`).
        let mut copies: Vec<(PathBuf, PathBuf)> = Vec::new();
        let into = |path: &PathBuf| (path.clone(), t.join(path.file_name().unwrap_or_default()));

        // Bring non-model files in unchanged.
        let (across, others): (Vec<PathBuf>, Vec<PathBuf>) = others
            .into_iter()
            .partition(|path| move_others && crosses_volumes(path, &t));
        if !across.is_empty() {
            any_ok = true;
            let host = w.window_handle();
            let moves = across.iter().map(into).collect();
            self.start_moves(moves, Some(host), cx, move |_, moved, cx| {
                for (from, to) in moved {
                    open_tabs::renamed(&from, &to, cx);
                    let _ = host.update(cx, |_, window, cx| say_imported(&from, window, cx));
                }
            });
        }
        if !others.is_empty() {
            let moved = if move_others {
                self.move_with_tabs(&others, &t, &mut Vec::new(), cx)
                    .map_err(|e| tracing::warn!("External move failed: {}, fallback copy", e))
                    .is_ok()
            } else {
                false
            };
            for path in &others {
                // After a move that failed part way, some have left already.
                if moved || (move_others && !engine_fs::virtual_fs::exists(path).unwrap_or(true)) {
                    any_ok = true;
                    say_imported(path, w, cx);
                } else {
                    copies.push(into(path));
                }
            }
        }

        // Source models are copied into the project as-is, then offered for
        // import like any other importable file the project holds: the import
        // window lets the user keep or convert them. Nothing is converted
        // behind the user's back.
        copies.extend(models.iter().map(into));

        if !copies.is_empty() {
            any_ok = true;
            let host = w.window_handle();
            self.start_copies(copies, Some(host), cx, move |drawer, copied, cx| {
                let mut by_ext: std::collections::BTreeMap<String, Vec<PathBuf>> =
                    Default::default();
                for (from, to) in copied {
                    if !models.contains(&from) {
                        let _ = host.update(cx, |_, window, cx| say_imported(&from, window, cx));
                    } else if let Some(ext) = from.extension().and_then(|e| e.to_str()) {
                        by_ext.entry(ext.to_ascii_lowercase()).or_default().push(to);
                    }
                }
                // The modal must be opened on a later frame, never inside the
                // drop handler: opening it re-enters the event loop, which on
                // macOS keeps `performDragOperation` from returning and breaks
                // all later drops.
                if let (Some(root), false) = (drawer.project_path.clone(), by_ext.is_empty()) {
                    cx.defer(move |cx| offer_dropped(root, by_ext, host, cx));
                }
            });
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

    /// A drag is over the folder `path`, or has left it: held over it for a
    /// moment, the folder opens.
    pub(crate) fn drag_over_folder<T: 'static>(
        &mut self,
        event: &DragMoveEvent<T>,
        path: &Path,
        cx: &mut Context<Self>,
    ) {
        if under_pointer(event) {
            self.start_breadcrumb_hover_timer(path, cx);
            self.breadcrumb_hover_bounds = Some(event.bounds);
        } else if self.breadcrumb_hover_path.as_deref() == Some(path)
            && self.breadcrumb_hover_bounds == Some(event.bounds)
        {
            self.breadcrumb_hover_timer = None;
            self.breadcrumb_hover_path = None;
        }
    }

    pub fn start_breadcrumb_hover_timer(&mut self, path: &Path, cx: &mut Context<Self>) {
        let p = path.to_path_buf();
        if self.breadcrumb_hover_path.as_ref() == Some(&p) {
            return;
        }
        self.breadcrumb_hover_timer = None;
        self.breadcrumb_hover_path = Some(p.clone());
        let delay = std::time::Duration::from_millis(500);
        self.breadcrumb_hover_timer = Some(ui_common::after_pause(delay, cx, move |d, cx| {
            d.breadcrumb_hover_timer = None;
            d.breadcrumb_hover_path = None;
            if cx.has_active_drag() {
                d.selected_folder = Some(p);
                cx.notify();
            }
        }));
    }
}

/// Whether the pointer is over the element that hears `event`: a drag's moves
/// reach every element that listens for them, wherever the pointer is.
pub(crate) fn under_pointer<T: 'static>(event: &DragMoveEvent<T>) -> bool {
    event.bounds.contains(&event.event.position)
}

fn say_imported(path: &Path, window: &mut Window, cx: &mut App) {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    window.push_notification(Notification::success(format!("Imported \"{}\"", name)), cx);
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
