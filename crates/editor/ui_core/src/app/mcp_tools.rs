//! The editor shell's MCP tools: the ones that need the main window's tab area.
//!
//! `editor_open_file` opens a file in its default editor tab, as double-clicking
//! it in the Content browser does (the same `create_editor_for_file` and
//! `add_panel` the chat panel's `open_file_in_default_editor` tool uses), so an
//! AI client can put an asset in front of the person. A file that already has a
//! tab anywhere in the window or its pop-outs gets that tab activated, as the
//! Content browser does, instead of a second editor.
//!
//! `editor_redraw` draws every window again.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{AnyWindowHandle, App, AppContext as _, Entity, Global, Window};
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use serde_json::{json, Value};
use ui::dock::{DockArea, TabPanel};

/// Where an opened file's editor goes: the main window's center tab area, and
/// the dock searched for a tab that already has the file. Set once the app is
/// built.
pub(super) struct OpenTarget {
    tabs: Entity<TabPanel>,
    pub(super) dock: Entity<DockArea>,
    window: AnyWindowHandle,
}

impl Global for OpenTarget {}

/// Remember the tab area files open into and the dock it belongs to.
pub(super) fn set_open_target(
    tabs: Entity<TabPanel>,
    dock: Entity<DockArea>,
    window: AnyWindowHandle,
    cx: &mut App,
) {
    cx.set_global(OpenTarget { tabs, dock, window });
}

/// Show `path` in the editor window: activate the tab that already has it
/// open, or build its editor into the center tab area. `Ok(true)` when an
/// open tab was activated.
fn show_file(
    path: &Path,
    project: Option<PathBuf>,
    window: &mut Window,
    cx: &mut App,
) -> Result<bool, String> {
    let (tabs, dock) = {
        let target = cx
            .try_global::<OpenTarget>()
            .ok_or_else(|| "the editor window is not ready".to_owned())?;
        (target.tabs.clone(), target.dock.clone())
    };
    show_file_in(&tabs, &dock, path, project, window, cx)
}

/// [`show_file`] in the window whose center tab area is `tabs`, inside `dock`:
/// the one way every tool opens a file, so none adds a second editor.
pub(super) fn show_file_in(
    tabs: &Entity<TabPanel>,
    dock: &Entity<DockArea>,
    path: &Path,
    project: Option<PathBuf>,
    window: &mut Window,
    cx: &mut App,
) -> Result<bool, String> {
    // The chat tools pass canonical paths, which on Windows carry a `\\?\`
    // prefix no tab's path has.
    let path = &plugin_editor_api::strip_verbatim(path.to_path_buf());
    if super::tab_management::activate_editor_for_path(dock, path, window, cx) {
        return Ok(true);
    }
    let manager =
        plugin_manager::global().ok_or_else(|| "the plugin manager is not available".to_owned())?;
    let mut manager = manager.write();
    manager.set_project_root(project);
    super::refresh_plugin_editor_settings(&mut manager);
    let panel = manager
        .create_editor_for_file(path, window, cx)
        .map_err(|error| error.to_string())?;
    tabs.update(cx, |tabs, cx| tabs.add_panel(panel, window, cx));
    Ok(false)
}

fn open_file(arguments: &str) -> ToolResult {
    let arguments: Value = serde_json::from_str(arguments).unwrap_or_else(|_| json!({}));
    let Some(path) = arguments.get("path").and_then(Value::as_str) else {
        return ToolResult::error(
            "`path` is required: a file path, absolute or relative to the project",
        );
    };
    let mut path = PathBuf::from(path);
    if path.is_relative() {
        match engine_state::get_project_path() {
            Some(root) => path = PathBuf::from(root).join(path),
            None => {
                return ToolResult::error("no project is open to resolve a relative path against")
            }
        }
    }
    // A plugin's mounted class (`plugins/Gameplay/...`) is virtual: it exists to the
    // editor's file system, not necessarily to the disk.
    if !engine_fs::virtual_fs::exists(&path).unwrap_or(false) {
        return ToolResult::error(format!("{} does not exist", path.display()));
    }
    let shown = path.display().to_string();
    let project = engine_state::get_project_path().map(PathBuf::from);
    let opened = ui_common::ui_call::call(Duration::from_secs(60), move |cx| {
        let window = cx
            .try_global::<OpenTarget>()
            .ok_or_else(|| "the editor window is not ready".to_owned())?
            .window;
        cx.update_window(window, |_root, window, cx| {
            show_file(&path, project, window, cx)
        })
        .map_err(|error| error.to_string())?
    });
    match opened {
        Ok(Ok(already_open)) => ToolResult::json(&json!({
            "opened": shown,
            "already_open": already_open,
        })),
        Ok(Err(message)) | Err(message) => {
            ToolResult::error(format!("could not open {shown}: {message}"))
        }
    }
}

fn redraw(_: &str) -> ToolResult {
    match ui_common::ui_call::call(Duration::from_secs(5), |cx| cx.refresh_windows()) {
        Ok(()) => ToolResult::json(&json!({ "redrawn": true })),
        Err(message) => ToolResult::error(message),
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "editor_redraw",
        title: "Draw the editor again",
        description: "Draw every window of the editor again, whether anything in it changed or not. After code of the running editor was replaced (tools/live_edit), this is what shows it.",
        input_schema: r#"{"type":"object","properties":{}}"#,
        annotations: Annotations::WRITES_IDEMPOTENT,
        call: redraw,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "editor_open_file",
        title: "Open a file in its editor",
        description: "Open a file in the editor that handles its type, in a tab of the main window, as double-clicking it in the Content browser does: a .class folder opens in the Blueprint editor, a .level in the level editor, a material in the shader editor. The path is absolute or relative to the project; a plugin's mounted files (plugins/Gameplay/classes/PlayerCharacter.class) are valid. Shows the file to the person; a file that already has a tab gets that tab activated, not a second editor.",
        input_schema: r#"{"type":"object","properties":{"path":{"type":"string","description":"The file or class folder to open, absolute or project-relative (e.g. classes/Hero.class or plugins/Gameplay/classes/PlayerCharacter.class)."}},"required":["path"]}"#,
        annotations: Annotations::WRITES_IDEMPOTENT,
        call: open_file,
    }
}

#[cfg(test)]
mod tests {
    //! `editor_open_file` on a file that already has a tab activates that tab.

    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use gpui::{
        div, point, px, size, AppContext as _, Bounds, Context, Entity, EventEmitter, FocusHandle,
        Focusable, IntoElement, Render, TestAppContext, Window, WindowBounds, WindowOptions,
    };
    use ui::dock::{
        open_popout_with, DockChannel, Panel, PanelEvent, PanelView, PopoutSpec, TabPanel,
    };
    use ui::Placement;

    use super::{show_file, OpenTarget};
    use crate::app::{open_editors, PulsarApp};

    /// A stand-in editor tab for one file.
    struct Page {
        file: PathBuf,
        focus: FocusHandle,
    }

    impl EventEmitter<PanelEvent> for Page {}

    impl Focusable for Page {
        fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
            self.focus.clone()
        }
    }

    impl Panel for Page {
        fn panel_name(&self) -> &'static str {
            "Test Editor"
        }
        fn panel_file_path(&self, _: &gpui::App) -> Option<PathBuf> {
            Some(self.file.clone())
        }
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    fn page(file: &Path, cx: &mut gpui::App) -> Arc<dyn PanelView> {
        let file = file.to_path_buf();
        Arc::new(cx.new(|cx| Page {
            file,
            focus: cx.focus_handle(),
        }))
    }

    /// An editor window (no level editor) with a tab for each of `files`, the
    /// last one active.
    fn editor_with_tabs(
        cx: &mut TestAppContext,
        root: &Path,
        files: &[PathBuf],
    ) -> (gpui::AnyWindowHandle, Entity<TabPanel>) {
        // As the engine binary does at startup, for the window's HTTP clients.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        engine_state::EngineContext::new().set_global();
        cx.update(|cx| {
            cx.set_global(window_manager::WindowManager::new());
            cx.set_global(window_manager::WindowRegistry::new());
            ui::init(cx);
            ui::themes::init(cx);
        });
        let root = root.to_path_buf();
        let files = files.to_vec();
        let mut center = None;
        let window = cx.update(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(1280.), px(800.)),
                ))),
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                let view = cx.new(|cx| {
                    let mut app = PulsarApp::new_internal(Some(root), false, window, cx);
                    app.state.shown_welcome_notification = true;
                    app
                });
                let tabs = view.read(cx).state.center_tabs.clone();
                for file in files {
                    let page = page(&file, cx);
                    tabs.update(cx, |tabs, cx| tabs.add_panel(page, window, cx));
                }
                center = Some(tabs);
                cx.new(|cx| ui::Root::new(view.into(), window, cx))
            })
            .expect("window")
        });
        cx.run_until_parked();
        (window.into(), center.expect("center tabs"))
    }

    fn tab_files(tabs: &Entity<TabPanel>, cx: &mut TestAppContext) -> Vec<Option<PathBuf>> {
        cx.read(|cx| {
            tabs.read(cx)
                .all_panels()
                .iter()
                .map(|panel| panel.panel_file_path(cx))
                .collect()
        })
    }

    fn active_file(tabs: &Entity<TabPanel>, cx: &mut TestAppContext) -> Option<PathBuf> {
        cx.read(|cx| {
            tabs.read(cx)
                .active_panel(cx)
                .and_then(|panel| panel.panel_file_path(cx))
        })
    }

    #[gpui::test]
    fn a_file_in_a_pane_split_off_by_dragging_is_already_open(cx: &mut TestAppContext) {
        let _globals = crate::app::engine_globals();
        let project = tempfile::tempdir().unwrap();
        let arena = project.path().join("Arena.level");
        let canyon = project.path().join("Canyon.level");
        let (window, tabs) = editor_with_tabs(cx, project.path(), std::slice::from_ref(&arena));
        cx.update_window(window, |_, window, cx| {
            let beside = page(&canyon, cx);
            tabs.update(cx, |tabs, cx| {
                tabs.add_panel_at(beside, Placement::Right, None, window, cx)
            });
        })
        .unwrap();
        cx.run_until_parked();
        let before = tab_files(&tabs, cx);
        assert_eq!(before, [Some(arena)], "the split made a group of its own");

        let shown = cx
            .update_window(window, |_, window, cx| show_file(&canyon, None, window, cx))
            .unwrap();
        cx.run_until_parked();
        assert_eq!(shown, Ok(true));
        assert_eq!(tab_files(&tabs, cx), before, "no second editor");
    }

    #[gpui::test]
    fn the_ai_tools_see_and_switch_tabs_across_a_split(cx: &mut TestAppContext) {
        let _globals = crate::app::engine_globals();
        let project = tempfile::tempdir().unwrap();
        let files = ["Arena.level", "Canyon.level", "Dunes.level"].map(|f| project.path().join(f));
        let (window, tabs) = editor_with_tabs(cx, project.path(), &files[..2]);
        cx.update_window(window, |_, window, cx| {
            let beside = page(&files[2], cx);
            tabs.update(cx, |tabs, cx| {
                tabs.add_panel_at(beside, Placement::Right, None, window, cx)
            });
        })
        .unwrap();
        cx.run_until_parked();

        // The split itself brought the list up to date.
        let list = open_editors::snapshot_json();
        let listed: Vec<_> = list["editors"].as_array().unwrap().iter().collect();
        let paths: Vec<_> = listed.iter().map(|e| e["file_path"].as_str()).collect();
        assert_eq!(paths, files.each_ref().map(|file| file.to_str()));

        let dock = cx.read(|cx| cx.global::<OpenTarget>().dock.clone());
        let mut switch = |index| {
            cx.update_window(window, |_, window, cx| {
                open_editors::activate(&dock, index, window, cx)
            })
            .unwrap()
        };
        assert!(switch(0));
        assert!(!switch(files.len()));
        assert_eq!(active_file(&tabs, cx).as_deref(), Some(files[0].as_path()));
    }

    #[gpui::test]
    fn a_file_in_a_pop_out_window_is_shown_there(cx: &mut TestAppContext) {
        let _globals = crate::app::engine_globals();
        let project = tempfile::tempdir().unwrap();
        let arena = project.path().join("Arena.level");
        let canyon = project.path().join("Canyon.level");
        let (window, tabs) = editor_with_tabs(cx, project.path(), std::slice::from_ref(&arena));
        let popout = cx.update(|cx| {
            let bounds = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.)));
            let spec = PopoutSpec::panel(
                page(&canyon, cx),
                WindowBounds::Windowed(bounds),
                DockChannel::default(),
                None,
            );
            open_popout_with(spec, cx).expect("pop-out")
        });
        cx.run_until_parked();
        let before = tab_files(&tabs, cx);

        // Asked for in the main window, and in the pop-out itself, which is then
        // the window being updated.
        for asked_in in [window, popout] {
            cx.update_window(window, |_, window, _| window.activate_window())
                .unwrap();
            let shown = cx
                .update_window(asked_in, |_, window, cx| {
                    show_file(&canyon, None, window, cx)
                })
                .unwrap();
            cx.run_until_parked();
            assert_eq!(shown, Ok(true));
            assert_eq!(tab_files(&tabs, cx), before, "no second editor");
            assert_eq!(cx.update(|cx| cx.active_window()), Some(popout));
        }
    }

    #[gpui::test]
    fn opening_an_open_file_activates_its_tab_and_adds_none(cx: &mut TestAppContext) {
        let _globals = crate::app::engine_globals();
        // Only the tabs' paths are compared: the files need not exist.
        let project = tempfile::tempdir().unwrap();
        let maps = project.path().join("Content").join("Maps");
        let arena = maps.join("Arena.level");
        let canyon = maps.join("Canyon.level");

        let (window, tabs) = editor_with_tabs(cx, project.path(), &[arena.clone(), canyon.clone()]);
        let before = tab_files(&tabs, cx);
        assert_eq!(active_file(&tabs, cx).as_deref(), Some(canyon.as_path()));

        let shown = cx
            .update_window(window, |_, window, cx| show_file(&arena, None, window, cx))
            .unwrap();
        cx.run_until_parked();
        assert_eq!(shown, Ok(true), "the open tab is activated");
        assert_eq!(tab_files(&tabs, cx), before, "no second editor");
        assert_eq!(active_file(&tabs, cx).as_deref(), Some(arena.as_path()));

        // A project-relative path joined with `/` (as an MCP client sends it)
        // names the same tab on Windows too.
        let spelled = project.path().join("Content/Maps/Canyon.level");
        let shown = cx
            .update_window(window, |_, window, cx| {
                show_file(&spelled, None, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(shown, Ok(true));
        assert_eq!(tab_files(&tabs, cx), before);
        assert_eq!(active_file(&tabs, cx).as_deref(), Some(canyon.as_path()));

        // So does its canonical path, as the chat tools send it.
        #[cfg(windows)]
        {
            let canonical = PathBuf::from(format!(r"\\?\{}", arena.display()));
            let shown = cx
                .update_window(window, |_, window, cx| {
                    show_file(&canonical, None, window, cx)
                })
                .unwrap();
            cx.run_until_parked();
            assert_eq!(shown, Ok(true));
            assert_eq!(tab_files(&tabs, cx), before);
            assert_eq!(active_file(&tabs, cx).as_deref(), Some(arena.as_path()));
        }
    }
}
