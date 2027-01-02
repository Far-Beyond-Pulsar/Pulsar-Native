//! The editor shell's MCP tools: the ones that need the main window's tab area.
//!
//! `editor_open_file` opens a file in its default editor tab, as double-clicking
//! it in the Content browser does (the same `create_editor_for_file` and
//! `add_panel` the chat panel's `open_file_in_default_editor` tool uses), so an
//! AI client can put an asset in front of the person. A file that already has a
//! tab anywhere in the window or its pop-outs gets that tab activated, as the
//! Content browser does, instead of a second editor.
//!
//! `query_open_editors` and `activate_open_editor` list those tabs and switch
//! between them, `close_open_editor` closes one, and `query_available_file_types` and `create_file_of_type` make a
//! new file. The chat has the same four tools and keeps its own entries, so that
//! its approval rules hold; both run `open_editors` and
//! `agent_chat_tools::file_types`.
//!
//! `editor_redraw` draws every window again.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{AnyWindowHandle, App, AppContext as _, Entity, Global, Window};
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use serde_json::{json, Value};
use ui::dock::{DockArea, TabPanel};

use super::open_editors;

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
        Ok(Err(message)) => ToolResult::error(format!("could not open {shown}: {message}")),
        // It may still open, if the UI thread had begun: the message says which.
        Err(message) => ToolResult::error(format!("{shown}: {message}")),
    }
}

/// What a tool shared with the chat answered, as an MCP result.
fn answer<E: std::fmt::Display>(outcome: Result<Value, E>) -> ToolResult {
    match outcome {
        Ok(value) => ToolResult::json(&value),
        Err(error) => ToolResult::error(error.to_string()),
    }
}

fn arguments_of(arguments: &str) -> Value {
    serde_json::from_str(arguments).unwrap_or_else(|_| json!({}))
}

fn query_open_editors(_: &str) -> ToolResult {
    let listed = ui_common::ui_call::call(Duration::from_secs(10), |cx| {
        let dock = cx
            .try_global::<OpenTarget>()
            .ok_or_else(|| "the editor window is not ready".to_owned())?
            .dock
            .clone();
        open_editors::refresh_snapshot(&dock, cx);
        Ok(open_editors::snapshot_json())
    });
    answer(listed.and_then(|listed| listed))
}

fn activate_open_editor(arguments: &str) -> ToolResult {
    let Some(index) = arguments_of(arguments)
        .get("index")
        .and_then(Value::as_u64)
        .and_then(|index| usize::try_from(index).ok())
    else {
        return ToolResult::error(
            "`index` is required: a tab's index from query_open_editors, 0 or more",
        );
    };
    let activated = ui_common::ui_call::call(Duration::from_secs(10), move |cx| {
        let (window, dock) = {
            let target = cx
                .try_global::<OpenTarget>()
                .ok_or_else(|| "the editor window is not ready".to_owned())?;
            (target.window, target.dock.clone())
        };
        open_editors::activate_in(window, &dock, index, cx)
    });
    answer(
        activated
            .and_then(|activated| activated)
            .map(|()| json!({ "ok": true, "index": index, "activated": true })),
    )
}

fn close_open_editor(arguments: &str) -> ToolResult {
    let Some(index) = arguments_of(arguments)
        .get("index")
        .and_then(Value::as_u64)
        .and_then(|index| usize::try_from(index).ok())
    else {
        return ToolResult::error(
            "`index` is required: a tab's index from query_open_editors, 0 or more",
        );
    };
    let closed = ui_common::ui_call::call(Duration::from_secs(10), move |cx| {
        let (window, dock) = {
            let target = cx
                .try_global::<OpenTarget>()
                .ok_or_else(|| "the editor window is not ready".to_owned())?;
            (target.window, target.dock.clone())
        };
        let before = open_editors::center_tabs(&dock, cx).len();
        cx.update_window(window, |_root, window, cx| {
            open_editors::close(&dock, index, window, cx)
        })
        .map_err(|error| error.to_string())??;
        open_editors::refresh_snapshot(&dock, cx);
        Ok(open_editors::center_tabs(&dock, cx).len() < before)
    });
    answer(
        closed
            .and_then(|closed: Result<bool, String>| closed)
            .map(|closed| json!({ "ok": true, "index": index, "closed": closed })),
    )
}

fn query_available_file_types(_: &str) -> ToolResult {
    answer(agent_chat_tools::file_types::available())
}

fn create_file_of_type(arguments: &str) -> ToolResult {
    let arguments = arguments_of(arguments);
    let text = |key: &str| match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.as_str())),
        Some(_) => Err(ToolResult::error(format!("`{key}` must be a string"))),
    };
    let (file_type_id, folder, name) = match (text("file_type_id"), text("folder"), text("name")) {
        (Ok(Some(id)), Ok(folder), Ok(name)) => (id, folder, name),
        (Ok(None), _, _) => {
            return ToolResult::error(
                "`file_type_id` is required: an id from query_available_file_types",
            )
        }
        (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => return error,
    };
    // The open project, never the chat's workspace: a chat need not have run.
    let Some(root) = engine_state::get_project_path() else {
        return ToolResult::error("no project is open to create a file in");
    };
    answer(agent_chat_tools::file_types::create(
        Path::new(&root),
        file_type_id,
        folder,
        name,
    ))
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

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "query_open_editors",
        title: "List the open editor tabs",
        description: "List the editor tabs open in the centre of the main window, in order: index, panel_name, tab_name, is_active (one per group when the centre is split) and file_path (null for a tab with no file). Pass an index to activate_open_editor, and a file_path to tools that act on a file.",
        input_schema: r#"{"type":"object","properties":{}}"#,
        annotations: Annotations::READ_ONLY,
        call: query_open_editors,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "activate_open_editor",
        title: "Switch to an open editor tab",
        description: "Show the open editor tab with this index from query_open_editors. Call query_open_editors just before: an index is a position, and changes when tabs open, close or move. To show a file by its path, open or not, use editor_open_file.",
        input_schema: r#"{"type":"object","properties":{"index":{"type":"integer","minimum":0,"description":"The tab's index from query_open_editors."}},"required":["index"]}"#,
        annotations: Annotations::WRITES_IDEMPOTENT,
        call: activate_open_editor,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "close_open_editor",
        title: "Close an editor tab",
        description: "Close the open editor tab with this index from query_open_editors, as its close button does. A tab with unsaved changes asks the person first and the answer has `closed: false`; nothing is discarded by this call. The last tab stays open. Call query_open_editors just before: an index is a position.",
        input_schema: r#"{"type":"object","properties":{"index":{"type":"integer","minimum":0,"description":"The tab's index from query_open_editors."}},"required":["index"]}"#,
        annotations: Annotations::WRITES,
        call: close_open_editor,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "query_available_file_types",
        title: "List the file types",
        description: "List the file types the editor and its plugins registered: id, extension, display_name, structure (one file, or a folder with a marker file) and creatable (false for a type that is only imported or produced by a tool). Pass the id of a creatable type to create_file_of_type.",
        input_schema: r#"{"type":"object","properties":{}}"#,
        annotations: Annotations::READ_ONLY,
        call: query_available_file_types,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "create_file_of_type",
        title: "Create a file of a type",
        description: "Create a new file, or folder-based asset, of a registered type in the open project, as the Content browser's New menu does, with the type's default content. It never replaces a file: when the name is taken, a number is added. Returns the file_path it made; editor_open_file opens it.",
        input_schema: r#"{"type":"object","properties":{"file_type_id":{"type":"string","description":"The id of a creatable type from query_available_file_types."},"folder":{"type":"string","description":"The folder to create it in, relative to the project; made when it is not there. Default: the project's root. Ignored for a type that has a directory of its own."},"name":{"type":"string","description":"The file name, without a path or extension. Default: New and the type's display name."}},"required":["file_type_id"]}"#,
        // Each call makes one more file, and none is ever replaced.
        annotations: Annotations::WRITES,
        call: create_file_of_type,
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
    use pulsar_mcp::Annotations;
    use serde_json::{json, Value};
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

    const SHARED_WITH_CHAT: [&str; 4] = [
        "query_open_editors",
        "activate_open_editor",
        "query_available_file_types",
        "create_file_of_type",
    ];

    #[test]
    fn the_catalogue_lists_the_chats_tools_and_says_what_they_do() {
        let listed = pulsar_mcp::catalog::list();
        let annotations = SHARED_WITH_CHAT.map(|name| {
            let tools: Vec<_> = listed.iter().filter(|tool| tool.name == name).collect();
            assert_eq!(tools.len(), 1, "{name}");
            assert_eq!(tools[0].source, "engine", "{name}");
            assert!(tools[0].input_schema["properties"].is_object(), "{name}");
            tools[0].annotations
        });
        assert_eq!(
            annotations,
            [
                Annotations::READ_ONLY,
                Annotations::WRITES_IDEMPOTENT,
                Annotations::READ_ONLY,
                Annotations::WRITES,
            ]
        );
    }

    #[test]
    fn the_chat_keeps_its_own_tools_and_their_approval() {
        let mut registry = agent_chat_tools::build_default_registry();
        let described = |registry: &agent_chat_tools::ToolRegistry| {
            SHARED_WITH_CHAT.map(|name| {
                let tools: Vec<_> = registry
                    .definitions()
                    .into_iter()
                    .filter(|tool| tool.name == name)
                    .collect();
                assert_eq!(tools.len(), 1, "{name}");
                tools[0].description.clone()
            })
        };
        let own = described(&registry);
        agent_chat_tools::refresh_catalog_tools(&mut registry);
        assert!(registry.contains("editor_open_file"), "the catalogue is in");
        assert_eq!(described(&registry), own);

        assert_eq!(
            agent_chat_tools::risk_for("create_file_of_type"),
            agent_chat_tools::ToolRisk::Mutating
        );
        assert!(!agent_chat_tools::is_read_only("create_file_of_type"));
    }

    /// Runs the MCP tool `name` as a server worker does, off the UI thread,
    /// while the UI thread serves its request.
    fn call_tool(
        cx: &mut TestAppContext,
        name: &'static str,
        arguments: Value,
    ) -> pulsar_mcp::ToolResult {
        let worker = std::thread::spawn(move || {
            pulsar_mcp::catalog::call(name, &arguments.to_string()).expect("the tool is there")
        });
        while !worker.is_finished() {
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        worker.join().unwrap()
    }

    fn structured(result: &pulsar_mcp::ToolResult) -> Value {
        assert!(!result.is_error, "{result:?}");
        serde_json::from_str(result.structured.as_deref().unwrap()).unwrap()
    }

    #[gpui::test]
    fn an_mcp_client_lists_and_switches_tabs(cx: &mut TestAppContext) {
        let _globals = crate::app::engine_globals();
        cx.executor().allow_parking();
        let project = tempfile::tempdir().unwrap();
        let files = ["Arena.level", "Canyon.level"].map(|file| project.path().join(file));
        let (_, tabs) = editor_with_tabs(cx, project.path(), &files);
        cx.update(ui_common::ui_call::install);

        let listed = structured(&call_tool(cx, "query_open_editors", json!({})));
        assert_eq!(listed["open_count"], 2);
        assert_eq!(listed["active_index"], 1);
        assert_eq!(
            listed["editors"][0]["file_path"].as_str(),
            files[0].to_str()
        );

        let switched = call_tool(cx, "activate_open_editor", json!({ "index": 0 }));
        assert_eq!(structured(&switched)["activated"], true);
        assert_eq!(active_file(&tabs, cx).as_deref(), Some(files[0].as_path()));
        let listed = structured(&call_tool(cx, "query_open_editors", json!({})));
        assert_eq!(listed["active_index"], 0);

        for wrong in [json!({ "index": 2 }), json!({ "index": -1 }), json!({})] {
            assert!(
                call_tool(cx, "activate_open_editor", wrong.clone()).is_error,
                "{wrong}"
            );
        }
        assert_eq!(active_file(&tabs, cx).as_deref(), Some(files[0].as_path()));

        assert!(call_tool(cx, "close_open_editor", json!({ "index": 2 })).is_error);
        let closed = call_tool(cx, "close_open_editor", json!({ "index": 1 }));
        assert_eq!(structured(&closed)["closed"], true);
        assert_eq!(tab_files(&tabs, cx), [Some(files[0].clone())]);
        assert!(
            call_tool(cx, "close_open_editor", json!({ "index": 0 })).is_error,
            "the last tab stays"
        );
        assert_eq!(tab_files(&tabs, cx), [Some(files[0].clone())]);
    }

    /// A new level is made in the open project, by the id the level editor's
    /// provider registers, and is one the loader reads.
    #[test]
    fn an_mcp_client_creates_a_level_in_the_open_project() {
        let _globals = crate::app::engine_globals();
        engine_state::EngineContext::new().set_global();
        let mut manager = plugin_manager::PluginManager::new();
        crate::register_all_builtin_editors(manager.builtin_registry_mut());
        manager.register_builtin_editors();
        plugin_manager::initialize_global(manager);
        let call = |arguments: Value| {
            pulsar_mcp::catalog::call("create_file_of_type", &arguments.to_string()).unwrap()
        };

        let project = tempfile::tempdir().unwrap();
        engine_state::set_project_path(project.path().display().to_string());
        let types = pulsar_mcp::catalog::call("query_available_file_types", "{}").unwrap();
        let types = structured(&types);
        let level = types["file_types"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file_type| file_type["id"] == "level")
            .expect("levels are registered");
        assert_eq!(level["creatable"], true);

        let arguments = json!({ "file_type_id": "level", "folder": "maps", "name": "Arena" });
        let made = structured(&call(arguments));
        let made = PathBuf::from(made["file_path"].as_str().unwrap());
        assert_eq!(made, project.path().join("maps").join("Arena.level"));
        let level: Value = serde_json::from_slice(&std::fs::read(&made).unwrap()).unwrap();
        assert!(level["objects"].is_array());

        for wrong in [
            json!({}),
            json!({ "file_type_id": "no such type" }),
            json!({ "file_type_id": "level", "folder": ".." }),
            json!({ "file_type_id": "level", "name": 3 }),
        ] {
            assert!(call(wrong.clone()).is_error, "{wrong}");
        }
    }
}
