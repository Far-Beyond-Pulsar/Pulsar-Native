//! The editor tabs open in the window's centre: the live list, and the snapshot
//! of it that the AI tools read from their own threads.

use gpui::{AnyWindowHandle, App, AppContext as _, Entity, Window};
use serde_json::json;
use std::sync::{Arc, LazyLock, RwLock};
use ui::dock::{DockArea, DockPlacement, PanelView, TabPanel};

/// An open editor tab and where it lives.
pub(super) struct OpenTab {
    pub tabs: Entity<TabPanel>,
    pub local_ix: usize,
    pub panel: Arc<dyn PanelView>,
}

/// Every editor tab in the centre of `dock`, in order, across splits. A tab's
/// position here is its index for the sidebar and the AI tools.
///
/// Walks the live tab groups. `DockArea::items` is what the centre was last set
/// to, and holds no group once one is split.
pub(super) fn center_tabs(dock: &Entity<DockArea>, cx: &App) -> Vec<OpenTab> {
    dock.read(cx)
        .tab_panels(cx)
        .into_iter()
        .filter(|(placement, _)| *placement == DockPlacement::Center)
        .flat_map(|(_, tabs)| {
            tabs.read(cx)
                .all_panels()
                .into_iter()
                .enumerate()
                .map(move |(local_ix, panel)| OpenTab {
                    tabs: tabs.clone(),
                    local_ix,
                    panel,
                })
        })
        .collect()
}

/// Show the tab at `index` of [`center_tabs`]. `false` when there is none.
pub(super) fn activate(
    dock: &Entity<DockArea>,
    index: usize,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let Some(open) = center_tabs(dock, cx).into_iter().nth(index) else {
        return false;
    };
    open.tabs.update(cx, |tabs, cx| {
        tabs.set_active_tab(open.local_ix, window, cx)
    });
    true
}

/// [`activate`] in the editor window `window`, whose dock is `dock`, then bring
/// the snapshot up to date. The chat, the tool panel and the MCP server all
/// switch tabs through it.
pub(super) fn activate_in(
    window: AnyWindowHandle,
    dock: &Entity<DockArea>,
    index: usize,
    cx: &mut App,
) -> Result<(), String> {
    let activated = cx
        .update_window(window, |_root, window, cx| {
            activate(dock, index, window, cx)
        })
        .map_err(|error| format!("could not update the editor window: {error}"))?;
    refresh_snapshot(dock, cx);
    if activated {
        Ok(())
    } else {
        Err(format!(
            "no open editor has index {index}; query_open_editors lists them"
        ))
    }
}

/// Close the tab at `index` of [`center_tabs`], as its tab strip would: the
/// last tab and a tab that cannot be closed stay, and with unsaved changes the
/// group asks the person first.
pub(super) fn close(
    dock: &Entity<DockArea>,
    index: usize,
    window: &mut Window,
    cx: &mut App,
) -> Result<(), String> {
    let list = center_tabs(dock, cx);
    let count = list.len();
    let Some(open) = list.into_iter().nth(index) else {
        return Err(format!(
            "no open editor has index {index}; query_open_editors lists them"
        ));
    };
    if count <= 1 {
        return Err("the last open tab stays open".to_owned());
    }
    if !open.panel.closable(cx) {
        return Err(format!("the tab with index {index} cannot be closed"));
    }
    open.tabs.update(cx, |tabs, cx| {
        tabs.close_panels(vec![open.panel.clone()], window, cx)
    });
    Ok(())
}

#[derive(Clone, Debug)]
pub struct OpenEditorInfo {
    pub index: usize,
    pub panel_name: String,
    pub tab_name: String,
    pub is_active: bool,
    /// Absolute path of the file open in this panel, if any. Used by AI tooling.
    pub file_path: Option<String>,
}

static OPEN_EDITORS: LazyLock<RwLock<Vec<OpenEditorInfo>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

fn list(dock: &Entity<DockArea>, cx: &App) -> Vec<OpenEditorInfo> {
    center_tabs(dock, cx)
        .into_iter()
        .enumerate()
        .map(|(index, open)| {
            let panel_name = open.panel.panel_name(cx).to_string();
            OpenEditorInfo {
                index,
                tab_name: open
                    .panel
                    .tab_name(cx)
                    .map_or_else(|| panel_name.clone(), |name| name.to_string()),
                panel_name,
                is_active: open.tabs.read(cx).active_tab_index() == Some(open.local_ix),
                file_path: open
                    .panel
                    .panel_file_path(cx)
                    .map(|path| path.display().to_string()),
            }
        })
        .collect()
}

/// Bring the AI tools' snapshot up to date with the tabs of `dock`.
pub(super) fn refresh_snapshot(dock: &Entity<DockArea>, cx: &App) {
    let snapshot = list(dock, cx);
    if let Ok(mut lock) = OPEN_EDITORS.write() {
        *lock = snapshot;
    }
}

pub fn snapshot_json() -> serde_json::Value {
    let editors = OPEN_EDITORS
        .read()
        .map(|items| items.clone())
        .unwrap_or_default();

    let active_index = editors.iter().find(|e| e.is_active).map(|e| e.index);

    json!({
        "ok": true,
        "open_count": editors.len(),
        "active_index": active_index,
        "editors": editors
            .into_iter()
            .map(|editor| {
                json!({
                    "index": editor.index,
                    "panel_name": editor.panel_name,
                    "tab_name": editor.tab_name,
                    "is_active": editor.is_active,
                    "file_path": editor.file_path,
                })
            })
            .collect::<Vec<_>>(),
    })
}
