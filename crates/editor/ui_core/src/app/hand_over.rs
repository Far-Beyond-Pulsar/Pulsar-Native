//! `editor_hand_over`: leave everything that is open to the editor that starts
//! next, and end (`tools/live_edit`, for an edit the running editor cannot take).
//!
//! The tabs come back with the layout, which is written as the editor ends, and the
//! levels with what `ui_level_editor::hand_over` writes. Any other tab with unsaved
//! changes would lose them, so then the editor stays, and says which.

use std::path::Path;
use std::time::Duration;

use gpui::App;
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use serde_json::{json, Value};
use ui::dock::live_popouts;
use ui_level_editor::hand_over;

use super::mcp_tools::OpenTarget;

const PATIENCE: Duration = Duration::from_secs(10);
/// For the answer to get out before the editor ends.
const FAREWELL: Duration = Duration::from_millis(200);

/// The tabs and tool windows with changes that only a save keeps.
fn would_lose(cx: &App) -> Vec<String> {
    let mut docks = Vec::new();
    docks.extend(cx.try_global::<OpenTarget>().map(|main| main.dock.clone()));
    let popouts = live_popouts(cx);
    docks.extend(
        popouts
            .iter()
            .filter_map(|popout| popout.dock_area.upgrade()),
    );
    let mut names: Vec<String> = docks
        .iter()
        .flat_map(|dock| dock.read(cx).tab_panels(cx))
        .flat_map(|(_, tabs)| tabs.read(cx).all_panels())
        .filter(|panel| panel.tab_unsaved(cx) && panel.panel_name(cx) != "Level Editor")
        .map(
            |panel| match (panel.tab_name(cx), panel.panel_file_path(cx)) {
                (Some(name), _) => name.to_string(),
                (None, Some(file)) => file.display().to_string(),
                (None, None) => panel.panel_name(cx).to_owned(),
            },
        )
        .collect();
    names.extend(
        ui_common::close_hooks::unsaved_windows(cx)
            .iter()
            .map(ToString::to_string),
    );
    names
}

fn call(arguments: &str) -> ToolResult {
    let arguments: Value = serde_json::from_str(arguments).unwrap_or_default();
    let Some(folder) = arguments["folder"].as_str() else {
        return ToolResult::error("`folder` is missing");
    };
    let written = ui_common::ui_call::call(PATIENCE, |cx| would_lose(cx)).and_then(|names| {
        if names.is_empty() {
            hand_over::write(Path::new(folder)).map_err(|error| format!("{error:#}"))
        } else {
            Err(format!(
                "save these first, their changes would be lost: {}",
                names.join(", ")
            ))
        }
    });
    let ending = written.and_then(|()| {
        ui_common::ui_call::call(PATIENCE, |cx| {
            cx.spawn(async move |cx| {
                cx.background_executor().timer(FAREWELL).await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        })
    });
    match ending {
        Ok(()) => ToolResult::json(&json!({ "project": engine_state::get_project_path() })),
        Err(message) => ToolResult::error(message),
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "editor_hand_over",
        title: "End, and leave the work to the next editor",
        description: "Write the open levels with their unsaved changes, cameras and selection into a folder, and end the editor. An editor started with PULSAR_CONTINUE_FROM naming that folder, on the same project, goes on with them; the level files themselves are not written. Refused, with the editor going on, while another tab has unsaved changes. Returns the open project.",
        input_schema: r#"{"type":"object","properties":{"folder":{"type":"string","description":"An absolute path. What it has from an earlier time is replaced."}},"required":["folder"]}"#,
        annotations: Annotations::DESTRUCTIVE,
        call,
    }
}
