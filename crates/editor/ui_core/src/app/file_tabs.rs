//! The tabs of a file that is renamed or moved while it is open.
//!
//! An editor has no way to change the file of its open document, and cannot
//! always be built again without loss (a save under way, a running game, panels
//! dragged elsewhere). So a file keeps its name while an editor has it open. A
//! tab whose editor is not built is replaced by one of the new path. Built code
//! editor tabs follow by themselves (`pulsar_lsp::EditHost`).

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use gpui::{AnyWindowHandle, App, Entity};
use ui::dock::{all_dock_areas, LazyPanel, PanelView, TabLife, TabPanel};
use ui_common::file_tabs::FileTabs;

/// Panels that hear of a rename from the code editor.
const FOLLOWING: [&str; 2] = ["Script Editor", "Script File"];

pub(super) struct DockTabs;

struct Tab {
    window: AnyWindowHandle,
    group: Entity<TabPanel>,
    panel: Arc<dyn PanelView>,
    file: PathBuf,
}

impl Tab {
    fn built(&self, cx: &App) -> bool {
        self.panel.life(cx) == TabLife::Awake
    }

    fn name(&self) -> String {
        let name = self.file.file_name().unwrap_or(self.file.as_os_str());
        name.to_string_lossy().into_owned()
    }
}

/// Every tab, in every window, that shows `path` or a file in it and does not
/// follow a rename by itself.
fn tabs_in(path: &Path, cx: &App) -> Vec<Tab> {
    let mut tabs = Vec::new();
    for info in all_dock_areas(cx) {
        let Some(area) = info.dock_area.upgrade() else {
            continue;
        };
        for (_, group) in area.read(cx).tab_panels(cx) {
            for panel in group.read(cx).all_panels() {
                let built = panel.life(cx) == TabLife::Awake;
                if built && FOLLOWING.contains(&panel.panel_name(cx)) {
                    continue;
                }
                let Some(file) = panel.panel_file_path(cx) else {
                    continue;
                };
                // A panel inside an editor moves with that editor.
                if rest_in(&file, path).is_none() || panel.dump(cx).owner().is_some() {
                    continue;
                }
                tabs.push(Tab {
                    window: info.window,
                    group: group.clone(),
                    panel,
                    file,
                });
            }
        }
    }
    tabs
}

impl FileTabs for DockTabs {
    fn rename_refused(&self, path: &Path, cx: &App) -> Option<String> {
        let tabs = tabs_in(path, cx);
        let open = tabs.iter().find(|tab| tab.built(cx))?;
        let name = open.name();
        // The last tab of a group may have no close button.
        let first = if open.group.read(cx).all_panels().len() == 1 {
            "open another file, then "
        } else {
            ""
        };
        Some(format!(
            "{name} is open in an editor: {first}close its tab before renaming or moving it"
        ))
    }

    fn renamed(&self, from: &Path, to: &Path, cx: &mut App) {
        for tab in tabs_in(from, cx) {
            if tab.built(cx) {
                continue;
            }
            let Some(file) = renamed_path(&tab.file, from, to) else {
                continue;
            };
            // Often called inside an update of the tab's own window.
            cx.defer(move |cx| {
                let shown = tab.window.update(cx, |_, window, cx| {
                    let focused = window.focused(cx);
                    let state = tab.panel.dump(cx).with_file(file.to_string_lossy());
                    let Some(root) = engine_state::get_project_path() else {
                        return;
                    };
                    let probed = Default::default();
                    let panel = LazyPanel::sleeping_after(
                        state,
                        super::layout::lazy_probe(Clone::clone(&probed)),
                        super::layout::lazy_builder(root.into(), probed),
                        cx,
                    );
                    tab.group.update(cx, |group, cx| {
                        let id = tab.panel.view().entity_id();
                        let Some(ix) = group.index_of_panel_by_entity_id(id) else {
                            return;
                        };
                        let active = group.active_tab_index();
                        group.insert_panel_at(panel, ix, window, cx);
                        group.remove_panel(tab.panel.clone(), window, cx);
                        if let Some(active) = active {
                            group.set_active_tab(active, window, cx);
                        }
                    });
                    // Showing a tab takes the focus, here from the file list.
                    if let Some(focused) = focused {
                        window.focus(&focused, cx);
                    }
                });
                if let Err(error) = shown {
                    tracing::warn!("the tab of a renamed file: {error}");
                }
            });
        }
    }
}

/// What is left of `file` below `path`: empty when it is `path`, `None` when
/// it is not in it.
fn rest_in(file: &Path, path: &Path) -> Option<PathBuf> {
    let same = |a: Component, b: Component| {
        pulsar_lsp::path_key(a.as_os_str().as_ref()) == pulsar_lsp::path_key(b.as_os_str().as_ref())
    };
    let mut rest = file.components();
    for part in path.components() {
        if !same(rest.next()?, part) {
            return None;
        }
    }
    Some(rest.as_path().to_path_buf())
}

/// The path of `file` after `from`, it or a folder it is in, became `to`.
fn renamed_path(file: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let rest = rest_in(file, from)?;
    // Joined to nothing, a path ends in a separator.
    Some(if rest.as_os_str().is_empty() {
        to.to_path_buf()
    } else {
        to.join(rest)
    })
}

#[cfg(test)]
mod tests;
