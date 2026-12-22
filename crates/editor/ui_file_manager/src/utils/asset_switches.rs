//! Plugins' switches on assets (`plugin_editor_api::AssetSwitch`) in the
//! context menu: a choice goes to every selected asset that has the switch,
//! and Ctrl+Z takes it back.

use std::path::PathBuf;

use gpui::*;
use plugin_editor_api::{
    asset_switch_by_id, asset_switches_for, AssetSwitch, SwitchEdit, SwitchFailures,
};
use rust_i18n::t;
use ui::notification::Notification;
use ui::ContextModal as _;

use crate::components::FileManagerDrawer;
use crate::utils::actions::SetAssetSwitch;

/// A submenu per switch `clicked` has, applying to every one of `selection`
/// that has it too, followed by a separator; nothing for other files.
pub(crate) fn switch_items(
    mut menu: ui::popup_menu::PopupMenu,
    clicked: &std::path::Path,
    selection: &[PathBuf],
    window: &mut Window,
    cx: &mut Context<ui::popup_menu::PopupMenu>,
) -> ui::popup_menu::PopupMenu {
    let switches = asset_switches_for(clicked);
    if switches.is_empty() {
        return menu;
    }
    for switch in switches {
        let mut paths: Vec<PathBuf> = if selection.iter().any(|path| path == clicked) {
            selection
                .iter()
                .filter(|path| switch.handles(path))
                .cloned()
                .collect()
        } else {
            vec![clicked.to_path_buf()]
        };
        paths.sort();
        let title = if paths.len() > 1 {
            format!("{} ({})", switch.title(), paths.len())
        } else {
            switch.title()
        };
        let current = common_state(switch, &paths);
        let id = switch.id().to_string();
        let choices = switch.choices();
        let paths: Vec<String> = paths
            .iter()
            .map(|path| path.to_string_lossy().to_string())
            .collect();
        menu = menu.submenu_with_icon(
            Some(ui::Icon::new(ui::IconName::Settings)),
            title,
            window,
            cx,
            move |mut submenu, _window, _cx| {
                for (choice, label) in choices.iter().enumerate() {
                    submenu = submenu.menu_with_check(
                        label.clone(),
                        current == Some(choice),
                        Box::new(SetAssetSwitch {
                            switch: id.clone(),
                            choice,
                            paths: paths.clone(),
                        }),
                    );
                }
                submenu
            },
        );
    }
    menu.separator()
}

/// The state every one of `paths` is in; `None` when they differ, or when
/// reading them would block on a remote project.
fn common_state(switch: &dyn AssetSwitch, paths: &[PathBuf]) -> Option<usize> {
    let mut common = None;
    for path in paths {
        if engine_fs::is_cloud_path(path) {
            return None;
        }
        let state = switch.get(path).ok()?;
        if *common.get_or_insert(state) != state {
            return None;
        }
    }
    common
}

pub(crate) fn handle_set_asset_switch(
    d: &mut FileManagerDrawer,
    action: &SetAssetSwitch,
    window: &mut Window,
    cx: &mut Context<FileManagerDrawer>,
) {
    let Some(switch) = asset_switch_by_id(&action.switch) else {
        return;
    };
    let paths: Vec<PathBuf> = action.paths.iter().map(PathBuf::from).collect();
    let (edit, failures) = SwitchEdit::apply(switch, &paths, action.choice);
    if let Some(edit) = edit {
        d.switch_history.push(edit);
        d.switch_history.seal();
    }
    report(&failures, window, cx);
    cx.notify();
}

/// Take back the last switch change; with none, the key goes on to whoever
/// else handles it.
pub(crate) fn handle_undo(
    d: &mut FileManagerDrawer,
    window: &mut Window,
    cx: &mut Context<FileManagerDrawer>,
) {
    if !d.switch_history.can_undo() {
        cx.propagate();
        return;
    }
    let mut failures = SwitchFailures::new();
    d.switch_history.undo(|edit| {
        failures = edit.revert();
        failures.len() < edit.len()
    });
    report(&failures, window, cx);
    cx.notify();
}

pub(crate) fn handle_redo(
    d: &mut FileManagerDrawer,
    window: &mut Window,
    cx: &mut Context<FileManagerDrawer>,
) {
    if !d.switch_history.can_redo() {
        cx.propagate();
        return;
    }
    let mut failures = SwitchFailures::new();
    d.switch_history.redo(|edit| {
        failures = edit.reapply();
        failures.len() < edit.len()
    });
    report(&failures, window, cx);
    cx.notify();
}

fn report(failures: &SwitchFailures, window: &mut Window, cx: &mut Context<FileManagerDrawer>) {
    for (path, error) in failures {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("asset");
        let message = t!("FileManager.SwitchFailed", name = name, error = error).to_string();
        tracing::warn!("{message}");
        window.push_notification(Notification::error(message).autohide(false), cx);
    }
}
