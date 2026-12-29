//! Tab management and file opening logic
//!
//! This module uses the plugin system exclusively - NO match statements.
//! All editors (built-in and plugin-based) are handled through the trait system.

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::{App, AppContext as _, Context, Entity, Window};
use std::path::{Path, PathBuf};
use ui::dock::{live_popouts, DockArea, DockItem, DockPlacement, TabPanel};
use ui_file_manager::FileSelected;

use super::{open_editors::OpenEditorInfo, PulsarApp};

/// A class folder of a language with no editor of its own for the folder
/// (a script language whose class is a source file) opens its source: the
/// first of the language's class marker files that an editor claims. `None`
/// when `path` is not such a folder: a Blueprint class has its own editor for
/// the folder, so it is left alone.
fn class_source_file(
    path: &Path,
    languages: &pulsar_language::LanguageRegistry,
    claimed: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    // Asked in this order: an editor that claims the folder itself keeps it.
    if claimed(path) || !engine_fs::virtual_fs::is_dir(path) {
        return None;
    }
    languages
        .class_languages(path)
        .into_iter()
        .flat_map(|language| language.class_markers.iter())
        .map(|marker| path.join(marker))
        .find(|source| engine_fs::virtual_fs::is_file(source) && claimed(source))
}

/// The tab of `dock` that edits `path`: where its group is, the group, and the
/// tab's index there. Of several, one that is showing.
///
/// Walks the live tab groups. `DockArea::items` is what the centre was last set
/// to, and holds no group once one is split.
fn tab_for_path(
    dock: &Entity<DockArea>,
    path: &Path,
    cx: &App,
) -> Option<(DockPlacement, Entity<TabPanel>, usize)> {
    let mut found = None;
    for (placement, group) in dock.read(cx).tab_panels(cx) {
        let tabs = group.read(cx);
        let active = tabs.active_tab_index();
        for (ix, panel) in tabs.all_panels().iter().enumerate() {
            if panel.panel_file_path(cx).as_deref() != Some(path) {
                continue;
            }
            if active == Some(ix) {
                return Some((placement, group.clone(), ix));
            }
            found.get_or_insert_with(|| (placement, group.clone(), ix));
        }
    }
    found
}

/// Activate the tab that already edits `path`: in `dock`, which `window` shows,
/// or in a pop-out window, which comes to the front. `false` when no tab has
/// that file open.
pub(super) fn activate_editor_for_path(
    dock: &Entity<DockArea>,
    path: &Path,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    if let Some((placement, tabs, ix)) = tab_for_path(dock, path, cx) {
        if placement != DockPlacement::Center && !dock.read(cx).is_dock_open(placement, cx) {
            dock.update(cx, |dock, cx| dock.toggle_dock(placement, window, cx));
        }
        tabs.update(cx, |tabs, cx| tabs.set_active_tab(ix, window, cx));
        return true;
    }
    for popout in live_popouts(cx) {
        let Some(dock) = popout.dock_area.upgrade() else {
            continue;
        };
        let Some((_, tabs, ix)) = tab_for_path(&dock, path, cx) else {
            continue;
        };
        let show = |window: &mut Window, cx: &mut App| {
            tabs.update(cx, |tabs, cx| tabs.set_active_tab(ix, window, cx));
            window.activate_window();
        };
        // The window being updated cannot be updated again.
        if popout.window == window.window_handle() {
            show(window, cx);
            return true;
        }
        if cx
            .update_window(popout.window, |_, window, cx| show(window, cx))
            .is_ok()
        {
            return true;
        }
    }
    false
}

impl PulsarApp {
    pub(crate) fn refresh_open_editor_snapshot(&self, cx: &App) {
        let mut snapshot = Vec::new();
        let mut global_index = 0usize;

        fn visit_item(
            item: &DockItem,
            snapshot: &mut Vec<OpenEditorInfo>,
            global_index: &mut usize,
            cx: &App,
        ) {
            match item {
                DockItem::Split { items, .. } => {
                    for child in items {
                        visit_item(child, snapshot, global_index, cx);
                    }
                }
                DockItem::Tabs { view, .. } => {
                    let active_local = view.read(cx).active_tab_index();
                    let panels = view.read(cx).all_panels();
                    for (local_ix, panel) in panels.into_iter().enumerate() {
                        let panel_name = panel.panel_name(cx).to_string();
                        let tab_name = panel
                            .tab_name(cx)
                            .map(|name| name.to_string())
                            .unwrap_or_else(|| panel_name.clone());
                        let file_path = panel.panel_file_path(cx).map(|p| p.display().to_string());
                        snapshot.push(OpenEditorInfo {
                            index: *global_index,
                            panel_name,
                            tab_name,
                            is_active: active_local == Some(local_ix),
                            file_path,
                        });
                        *global_index += 1;
                    }
                }
                DockItem::Tiles { .. } | DockItem::Panel { .. } => {}
            }
        }

        let items = {
            let dock = self.state.dock_area.read(cx);
            dock.items().clone()
        };
        visit_item(&items, &mut snapshot, &mut global_index, cx);

        super::open_editors::set_snapshot(snapshot);
    }

    pub(crate) fn activate_open_editor_by_global_index(
        &self,
        target_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut current_index = 0usize;

        fn find_and_activate(
            item: &DockItem,
            current_index: &mut usize,
            target_index: usize,
            window: &mut Window,
            cx: &mut Context<PulsarApp>,
        ) -> bool {
            match item {
                DockItem::Split { items, .. } => {
                    for child in items {
                        if find_and_activate(child, current_index, target_index, window, cx) {
                            return true;
                        }
                    }
                    false
                }
                DockItem::Tabs { view, .. } => {
                    let panels = view.read(cx).all_panels();
                    for (local_ix, _panel) in panels.into_iter().enumerate() {
                        if *current_index == target_index {
                            // Found it - activate this tab in this TabPanel
                            view.update(cx, |tab_panel, cx| {
                                tab_panel.set_active_tab(local_ix, window, cx);
                            });
                            return true;
                        }
                        *current_index += 1;
                    }
                    false
                }
                DockItem::Tiles { .. } | DockItem::Panel { .. } => false,
            }
        }

        let items = {
            let dock = self.state.dock_area.read(cx);
            dock.items().clone()
        };
        find_and_activate(&items, &mut current_index, target_index, window, cx)
    }

    /// Open a path in the appropriate editor using the plugin system.
    ///
    /// This is the ONLY method needed for file opening - the plugin system handles everything.
    pub fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_path_with_history_and_root(path, true, None, window, cx);
    }

    /// Open a path while assigning a specific file-tree root to the editor.
    /// Developer source browsing uses this to keep the engine tree separate
    /// from the currently open game project.
    pub(crate) fn open_path_with_project_root(
        &mut self,
        path: PathBuf,
        project_root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_path_with_history_and_root(path, true, Some(project_root), window, cx);
    }

    /// [`Self::open_path`], optionally without recording the visit. Back and
    /// Forward replay history, so they must not append to it.
    pub(crate) fn open_path_with_history(
        &mut self,
        path: PathBuf,
        record_history: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_path_with_history_and_root(path, record_history, None, window, cx);
    }

    fn open_path_with_history_and_root(
        &mut self,
        path: PathBuf,
        record_history: bool,
        editor_project_root: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.open_requests = self.state.open_requests.wrapping_add(1);
        let request = self.state.open_requests;

        // An editor claims the extension: a file, opened as it is.
        if plugin_manager::file_type_by_extension(&path).is_some() {
            self.open_resolved_path(path, record_history, editor_project_root, window, cx);
            return;
        }

        // Anything else may be a script class folder, which opens as its
        // source file. That asks the disk, so a task finds out.
        let languages = pulsar_language::LanguageRegistry::current();
        let (tx, rx) = smol::channel::bounded(1);
        editor_task_queue::global().submit(
            TaskDescription::new("Find what to open", "editor", TaskDuration::Short),
            move |_| {
                let source = class_source_file(&path, &languages, |candidate| {
                    plugin_manager::file_type_for_path(candidate).is_some()
                });
                let _ = tx.send_blocking(source.unwrap_or(path));
                Ok::<(), String>(())
            },
        );
        cx.spawn_in(window, async move |app, cx| {
            // A closed channel means the task failed; its log says why.
            let Ok(path) = rx.recv().await else {
                return;
            };
            let _ = app.update_in(cx, |app, window, cx| {
                // Opened late it would take the focus from what was asked for
                // since.
                if app.state.open_requests != request {
                    tracing::debug!("Not opening {path:?}: something else was opened since");
                    return;
                }
                app.open_resolved_path(path, record_history, editor_project_root, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// [`Self::open_path_with_history_and_root`] once it is known what to open.
    fn open_resolved_path(
        &mut self,
        path: PathBuf,
        record_history: bool,
        editor_project_root: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        tracing::debug!("Opening path: {:?}", path);

        if record_history {
            self.state.push_navigation(path.clone());
        }

        if activate_editor_for_path(&self.state.dock_area, &path, window, cx) {
            tracing::debug!("Activated existing editor for: {:?}", path);
            self.refresh_open_editor_snapshot(cx);
            return;
        }

        // A file of this project opens as a waking tab: it appears at once with
        // a loading skeleton and its editor is built on the next frame, never
        // inside this click.
        if editor_project_root.is_none() {
            if let Some(project_root) = self.state.project_path.clone() {
                let state = ui::dock::PanelState::default().with_file(path.to_string_lossy());
                let probed = Default::default();
                let panel = ui::dock::LazyPanel::waking_after(
                    state,
                    super::layout::lazy_probe(Clone::clone(&probed)),
                    super::layout::lazy_builder(project_root, probed),
                    cx,
                );
                self.state.center_tabs.update(cx, |tabs, cx| {
                    tabs.add_panel(panel, window, cx);
                });
                self.refresh_open_editor_snapshot(cx);
                return;
            }
        }

        // Update plugin manager with current project root
        if let Some(pm_lock) = plugin_manager::global() {
            let mut pm = pm_lock.write();
            pm.set_project_root(self.state.project_path.clone());
            super::refresh_plugin_editor_settings(&mut pm);

            // Let the plugin system handle everything - no match statements needed!
            let result = if let Some(project_root) = editor_project_root {
                pm.create_editor_for_file_with_project_root(&path, Some(project_root), window, cx)
            } else {
                pm.create_editor_for_file(&path, window, cx)
            };
            match result {
                Ok(panel) => {
                    tracing::debug!("Successfully created editor for: {:?}", path);
                    self.state.center_tabs.update(cx, |tabs, cx| {
                        tabs.add_panel(panel, window, cx);
                    });
                    self.refresh_open_editor_snapshot(cx);
                }
                Err(e) => {
                    tracing::error!("Failed to open file {:?}: {}", path, e);
                }
            }
        }
    }

    /// Handle file selected events from the file manager.
    pub fn handle_file_selected_from_external_window(
        &mut self,
        event: &FileSelected,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        tracing::debug!("File selected from external window: {:?}", event.path);
        self.open_path(event.path.clone(), window, cx);
    }
}

#[cfg(test)]
mod class_source_tests {
    use super::class_source_file;

    // A script language: its class is a folder holding one source file.
    pulsar_language::submit_test_language!("tab-script", ["class.tabscript"]);

    #[test]
    fn a_script_class_folder_opens_its_source_and_other_folders_and_files_do_not() {
        let project = tempfile::tempdir().unwrap();
        let class = project.path().join("Door");
        std::fs::create_dir_all(&class).unwrap();
        std::fs::write(class.join("class.tabscript"), "").unwrap();
        let plain = project.path().join("Plain");
        std::fs::create_dir_all(&plain).unwrap();
        let languages = pulsar_language::LanguageRegistry::current();
        // An editor claims the source file by its extension, not the folder.
        let claimed = |path: &std::path::Path| path.extension().is_some_and(|e| e == "tabscript");

        assert_eq!(
            class_source_file(&class, &languages, claimed),
            Some(class.join("class.tabscript"))
        );
        assert_eq!(
            class_source_file(&plain, &languages, claimed),
            None,
            "a plain folder"
        );
        assert_eq!(
            class_source_file(&class.join("class.tabscript"), &languages, claimed),
            None,
            "a file is opened as it is"
        );
        // A class folder an editor claims as a folder (a Blueprint class) is left to it.
        assert_eq!(
            class_source_file(&class, &languages, |p: &std::path::Path| p == class),
            None
        );
        // No editor claims the source: nothing to open instead.
        assert_eq!(
            class_source_file(&class, &languages, |_: &std::path::Path| false),
            None
        );
    }
}
