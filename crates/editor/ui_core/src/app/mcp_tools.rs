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
//!
//! `editor_undo` and `editor_redo` take back and repeat the last edit of an open
//! file through what its editor handed to the host's `UndoService`
//! ([`plugin_editor_api::EditorUndo`]). The shell steps through no history of
//! its own.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use engine_fs::project_path::{in_project, Access};
use gpui::{AnyWindowHandle, App, AppContext as _, Entity, EntityId, Global, Window};
use plugin_editor_api::{DocumentId, EditorUndo, EditorUndoState, UndoService, UndoStep};
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use serde_json::{json, Value};
use ui::dock::{live_popouts, DockArea, LazyPanel, PanelView, TabPanel};
use ui_level_editor::ai_sessions::LevelLoad;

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

/// The file `editor_open_file`'s `path` names: one in the open project. With no
/// project open, only a full path names a file.
fn file_to_open(path: &str, project: Option<&Path>) -> Result<PathBuf, String> {
    match project {
        Some(root) => {
            let found = in_project(root, Path::new(path), Access::Read)
                .map_err(|refused| refused.to_string())?
                .path;
            // Spelled under the project as the editor spells it, so that an open
            // tab is found again.
            let full = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
            Ok(match found.strip_prefix(&full) {
                Ok(below) => root.join(below),
                Err(_) => found,
            })
        }
        None if Path::new(path).is_relative() => {
            Err("no project is open to resolve a relative path against".to_owned())
        }
        None => Ok(PathBuf::from(path)),
    }
}

/// How long `editor_open_file` waits for the file's editor to show it.
const LOAD_LIMIT: Duration = Duration::from_secs(60);

/// How far along the editor of an opened file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Progress {
    Loading,
    Loaded,
    Failed,
}

/// Ask `look` until the file is loaded, for up to `limit`: `Ok(false)` when it
/// is still loading then, an error when its load ended without it.
fn wait_for_load(limit: Duration, mut look: impl FnMut() -> Progress) -> Result<bool, ()> {
    let started = std::time::Instant::now();
    loop {
        match look() {
            Progress::Loaded => return Ok(true),
            Progress::Failed => return Err(()),
            Progress::Loading if started.elapsed() >= limit => return Ok(false),
            Progress::Loading => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Where the editor of `path`, just shown, stands: a tab's editor is built when
/// the tab is first drawn, and a level editor then loads its level. Not on the
/// UI thread.
fn load_progress(path: &Path) -> Progress {
    let file = path.to_path_buf();
    let built = ui_common::ui_call::call(Duration::from_secs(10), move |cx| {
        let wanted = DocumentId::for_path(&file);
        let tabs = file_tabs(cx)?;
        let mut of_file = tabs
            .iter()
            .filter(|tab| DocumentId::for_path(&tab.file) == wanted)
            .peekable();
        // An editor may name another file than the one it was opened with:
        // then there is no tab to wait for.
        Ok::<_, String>(of_file.peek().is_none() || of_file.any(|tab| tab.loaded))
    });
    // A UI thread too busy to answer is most likely building the editor.
    if !matches!(built, Ok(Ok(true))) {
        return Progress::Loading;
    }
    if !is_level(path) {
        return Progress::Loaded;
    }
    match ui_level_editor::ai_sessions::level_load(path) {
        LevelLoad::Loading => Progress::Loading,
        LevelLoad::Loaded => Progress::Loaded,
        LevelLoad::NotShown => Progress::Failed,
    }
}

fn open_file(arguments: &str) -> ToolResult {
    let arguments: Value = serde_json::from_str(arguments).unwrap_or_else(|_| json!({}));
    let Some(path) = arguments.get("path").and_then(Value::as_str) else {
        return ToolResult::error(
            "`path` is required: a file path, absolute or relative to the project",
        );
    };
    let project = engine_state::get_project_path().map(PathBuf::from);
    let path = match file_to_open(path, project.as_deref()) {
        Ok(path) => path,
        Err(message) => return ToolResult::error(message),
    };
    // A plugin's mounted class (`plugins/Gameplay/...`) is virtual: it exists to the
    // editor's file system, not necessarily to the disk.
    if !engine_fs::virtual_fs::exists(&path).unwrap_or(false) {
        return ToolResult::error(format!("{} does not exist", path.display()));
    }
    let shown = path.display().to_string();
    let file = path.clone();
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
        Ok(Ok(already_open)) => match wait_for_load(LOAD_LIMIT, || load_progress(&file)) {
            Ok(true) => ToolResult::json(&json!({
                "opened": shown,
                "already_open": already_open,
                "loaded": true,
            })),
            Ok(false) => ToolResult::json(&json!({
                "opened": shown,
                "already_open": already_open,
                "loaded": false,
                "note": "its tab is open and still loading (a minimised window loads \
                         nothing); call again to wait for it",
            })),
            Err(()) => ToolResult::error(format!(
                "{shown} has a tab, but the level could not be loaded into it; logs_query \
                     says why"
            )),
        },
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

/// A tab with a file, in the editor window or one of its pop-outs.
struct FileTab {
    file: PathBuf,
    /// The editor's panel, which is what hands over its undo; the tab's own
    /// while the editor is not loaded.
    panel: EntityId,
    loaded: bool,
    window: AnyWindowHandle,
    /// Where a person finds it: "tab <name> of a pop-out window".
    place: String,
}

/// The panel of the editor in `tab`; `None` when its editor is not loaded. A
/// tab a person opened, or one of a restored layout, wraps its editor in a
/// [`LazyPanel`].
fn editor_panel(tab: &Arc<dyn PanelView>, cx: &App) -> Option<EntityId> {
    match tab.view().downcast::<LazyPanel>() {
        Ok(lazy) => lazy
            .read(cx)
            .inner()
            .map(|editor| editor.view().entity_id()),
        Err(editor) => Some(editor.entity_id()),
    }
}

fn file_tabs(cx: &App) -> Result<Vec<FileTab>, String> {
    let target = cx
        .try_global::<OpenTarget>()
        .ok_or_else(|| "the editor window is not ready".to_owned())?;
    let mut docks = vec![(target.dock.clone(), target.window, "the main window")];
    docks.extend(live_popouts(cx).into_iter().filter_map(|popout| {
        Some((
            popout.dock_area.upgrade()?,
            popout.window,
            "a pop-out window",
        ))
    }));
    let mut found = Vec::new();
    for (dock, window, place) in docks {
        for (_, group) in dock.read(cx).tab_panels(cx) {
            for panel in group.read(cx).all_panels() {
                let Some(file) = panel.panel_file_path(cx) else {
                    continue;
                };
                let name = panel
                    .tab_name(cx)
                    .map_or_else(|| panel.panel_name(cx).to_string(), |name| name.to_string());
                let editor = editor_panel(&panel, cx);
                found.push(FileTab {
                    file,
                    panel: editor.unwrap_or_else(|| panel.view().entity_id()),
                    loaded: editor.is_some(),
                    window,
                    place: format!("tab {name} of {place}"),
                });
            }
        }
    }
    Ok(found)
}

/// What an `editor_undo` or `editor_redo` call asks for.
struct StepCall {
    step: UndoStep,
    /// The file it names; `None` for the only open one that can be stepped.
    file: Option<PathBuf>,
    /// Which editor of a file that is open in several.
    editor: Option<u64>,
    /// The revision the caller saw.
    revision: Option<u64>,
}

/// A step that was made: what it was, and the editor to ask how things stand.
struct Stepped {
    file: PathBuf,
    label: String,
    undo: Arc<dyn EditorUndo>,
}

fn is_level(file: &Path) -> bool {
    file.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(ui_level_editor::extend::is_level_file_name)
}

const LEVEL_TOOLS: &str = "level_editor_undo and level_editor_redo";

/// The files of `tabs`, each once, for a refusal to list.
fn open_files(tabs: &[FileTab]) -> String {
    let mut files: Vec<String> = tabs
        .iter()
        .map(|tab| tab.file.display().to_string())
        .collect();
    files.sort();
    files.dedup();
    if files.is_empty() {
        "no file is open".to_owned()
    } else {
        format!("open: {}", files.join(", "))
    }
}

/// The one tab `call` is about, among `tabs`. It never takes another file than
/// the one named.
fn target_tab<'a>(
    tabs: &'a [FileTab],
    call: &StepCall,
    service: &UndoService,
) -> Result<&'a FileTab, String> {
    let mut candidates: Vec<&FileTab> = match &call.file {
        Some(file) => {
            if is_level(file) {
                return Err(format!(
                    "{} is a level: use {LEVEL_TOOLS} for it. Nothing was changed.",
                    file.display()
                ));
            }
            let wanted = DocumentId::for_path(file);
            let named: Vec<&FileTab> = tabs
                .iter()
                .filter(|tab| DocumentId::for_path(&tab.file) == wanted)
                .collect();
            if named.is_empty() {
                return Err(format!(
                    "{} is not open, so nothing was changed ({}). editor_open_file opens it.",
                    file.display(),
                    open_files(tabs)
                ));
            }
            named
        }
        None => tabs
            .iter()
            .filter(|tab| service.editor(tab.panel).is_some())
            .collect(),
    };
    if let Some(editor) = call.editor {
        candidates.retain(|tab| tab.panel.as_u64() == editor);
        if candidates.is_empty() {
            return Err(format!(
                "no editor {editor} has that file open, so nothing was changed. Call without \
                 `editor` to learn which editors there are."
            ));
        }
    }
    let Some(first) = candidates.first().copied() else {
        let level = if tabs.iter().any(|tab| is_level(&tab.file)) {
            format!(" For a level, use {LEVEL_TOOLS}.")
        } else {
            String::new()
        };
        let unloaded = if tabs.iter().any(|tab| !tab.loaded) {
            " A tab that is not loaded is left out: editor_open_file shows and loads it."
        } else {
            ""
        };
        return Err(format!(
            "no open editor can be stepped by this tool, so nothing was changed ({}).{level}{unloaded}",
            open_files(tabs)
        ));
    };
    if candidates.len() == 1 {
        return Ok(first);
    }
    let file = DocumentId::for_path(&first.file);
    if candidates
        .iter()
        .any(|tab| DocumentId::for_path(&tab.file) != file)
    {
        return Err(format!(
            "several files are open, so nothing was changed. Name one with `file_path` ({}).",
            open_files(tabs)
        ));
    }
    let editors: Vec<String> = candidates
        .iter()
        .map(|tab| format!("editor {} ({})", tab.panel.as_u64(), tab.place))
        .collect();
    Err(format!(
        "{} is open in {} editors, each with its own history, so nothing was changed: {}. \
         Which one? Call again with `editor` set to its number.",
        first.file.display(),
        editors.len(),
        editors.join(", ")
    ))
}

/// What Undo and Redo would do, for a refusal to say.
fn described(state: &EditorUndoState) -> String {
    let said = |label: &Option<String>| match label {
        Some(label) => format!("\"{label}\""),
        None => "nothing".to_owned(),
    };
    format!(
        "undo would take back {}, redo would make again {}",
        said(&state.undo),
        said(&state.redo)
    )
}

/// Check `call` against the open tabs and what their editors handed over, and
/// make the step. A refusal before the step changes nothing; what the editor's
/// own step reports says whether anything was changed.
fn step_editor(call: &StepCall, service: &UndoService, cx: &mut App) -> Result<Stepped, String> {
    let tabs = file_tabs(cx)?;
    let tab = target_tab(&tabs, call, service)?;
    let file = tab.file.display().to_string();
    if !tab.loaded {
        return Err(format!(
            "the tab of {file} is not loaded, so nothing was changed. editor_open_file shows it, \
             which loads it; then call again. If it still is not, close its tab and open it again."
        ));
    }
    let Some(undo) = service.editor(tab.panel) else {
        return Err(format!(
            "the editor of {file} hands over no undo and redo to tools, so nothing was changed."
        ));
    };
    let state = undo.state(cx)?;
    let now = state.revision;
    match call.revision {
        None => {
            return Err(format!(
                "`revision` is needed, and nothing was changed. {file} is at revision {now}: {}. \
                 Call again with that revision.",
                described(&state)
            ));
        }
        Some(seen) if seen != now => {
            return Err(format!(
                "revision {seen} is old, so nothing was changed. {file} has changed since and is \
                 at revision {now}: {}.",
                described(&state)
            ));
        }
        Some(_) => {}
    }
    let Some(label) = state.label(call.step) else {
        let verb = match call.step {
            UndoStep::Undo => "undo",
            UndoStep::Redo => "redo",
        };
        return Err(format!(
            "there is nothing to {verb} in {file}; nothing was changed."
        ));
    };
    let label = label.to_owned();
    cx.update_window(tab.window, |_, window, cx| undo.step(call.step, window, cx))
        .map_err(|error| format!("could not update the window of {file}: {error}"))??;
    Ok(Stepped {
        file: tab.file.clone(),
        label,
        undo,
    })
}

fn step_tool(step: UndoStep, arguments: &str) -> ToolResult {
    let arguments = arguments_of(arguments);
    let file = match arguments.get("file_path") {
        None | Some(Value::Null) => None,
        Some(Value::String(path)) => {
            let project = engine_state::get_project_path().map(PathBuf::from);
            match file_to_open(path, project.as_deref()) {
                Ok(path) => Some(path),
                Err(message) => return ToolResult::error(message),
            }
        }
        Some(_) => return ToolResult::error("`file_path` must be a string"),
    };
    let number = |key: &str| match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| ToolResult::error(format!("`{key}` must be a whole number"))),
    };
    let (revision, editor) = match (number("revision"), number("editor")) {
        (Ok(revision), Ok(editor)) => (revision, editor),
        (Err(refusal), _) | (_, Err(refusal)) => return refusal,
    };
    let call = StepCall {
        step,
        file,
        editor,
        revision,
    };
    let stepped = ui_common::ui_call::call(Duration::from_secs(10), move |cx| {
        let manager = plugin_manager::global()
            .ok_or_else(|| "the plugin manager is not available".to_owned())?;
        let service = manager.read().editor_services().undo;
        step_editor(&call, &service, cx)
    });
    let stepped = match stepped.and_then(|stepped| stepped) {
        Ok(stepped) => stepped,
        Err(message) => return ToolResult::error(message),
    };
    let done = match step {
        UndoStep::Undo => "undone",
        UndoStep::Redo => "redone",
    };
    let file = stepped.file.display().to_string();
    // Asked in a call of its own: what the step left for later has run by then.
    let undo = stepped.undo.clone();
    let after = ui_common::ui_call::call(Duration::from_secs(10), move |cx| undo.state(cx));
    match after.and_then(|after| after) {
        Ok(state) => ToolResult::json(&json!({
            done: stepped.label,
            "file_path": file,
            "revision": state.revision,
            "undo": state.undo,
            "redo": state.redo,
        })),
        // The step is made all the same.
        Err(message) => ToolResult::json(&json!({
            done: stepped.label,
            "file_path": file,
            "note": format!("the new revision could not be read: {message}"),
        })),
    }
}

fn editor_undo(arguments: &str) -> ToolResult {
    step_tool(UndoStep::Undo, arguments)
}

fn editor_redo(arguments: &str) -> ToolResult {
    step_tool(UndoStep::Redo, arguments)
}

const STEP_SCHEMA: &str = r#"{"type":"object","properties":{"file_path":{"type":"string","description":"The open file, absolute or project-relative, as query_open_editors gives it. Without it, the only open file that can be stepped."},"revision":{"type":"integer","minimum":0,"description":"The revision of the file that you saw: from the last editor_undo or editor_redo. Leave it out to learn the current one; nothing is changed then."},"editor":{"type":"integer","minimum":0,"description":"Only for a file that is open in several editors: the number the refusal gave for one of them."}}}"#;

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "editor_undo",
        title: "Undo the last edit of an open file",
        description: "Take back the last edit of a file that is open in an editor, wherever in the file it was made, as its editor's Undo does. One call is one step. It is refused, and changes nothing, unless `revision` is the file's current one: call without it to learn the revision and what would be taken back. An editor that offers no undo to tools is refused, and so is a level: use level_editor_undo for that. The change is not saved, except what the editor writes to disk at once, as its own Undo does: a step of a variable is written right away. A part with a graph of its own that was removed and restored has lost that graph's history, so edits made in that graph before that cannot be stepped.",
        input_schema: STEP_SCHEMA,
        annotations: Annotations::DESTRUCTIVE,
        call: editor_undo,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "editor_redo",
        title: "Redo the last undone edit of an open file",
        description: "Make again the edit of an open file that was undone last, as its editor's Redo does. One call is one step, and there is nothing to redo once a new edit was made. It is refused, and changes nothing, unless `revision` is the file's current one: call without it to learn the revision and what would be made again. An editor that offers no redo to tools is refused, and so is a level: use level_editor_redo for that. The change is not saved, except what the editor writes to disk at once, as its own Undo does: a step of a variable is written right away. A part with a graph of its own that was removed and restored has lost that graph's history, so edits made in that graph before that cannot be stepped.",
        input_schema: STEP_SCHEMA,
        annotations: Annotations::DESTRUCTIVE,
        call: editor_redo,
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
        description: "Open a file in the editor that handles its type, in a tab of the main window, as double-clicking it in the Content browser does: a .class folder opens in the Blueprint editor, a .level in the level editor, a material in the shader editor. The path names a file in the open project, absolute or relative to it; a plugin's mounted files (plugins/Gameplay/classes/PlayerCharacter.class) are valid. Shows the file to the person; a file that already has a tab gets that tab activated, not a second editor. The answer comes once the file's editor is built and, for a level, once the level is loaded (`loaded`: true), so that the tools that act on it can follow; after 60 s it says `loaded`: false and the load goes on.",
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
        open_popout_with, DockChannel, LazyBuilder, LazyPanel, Panel, PanelEvent, PanelState,
        PanelView, PopoutSpec, TabPanel,
    };
    use ui::Placement;

    use super::{file_to_open, show_file, step_editor, OpenTarget, StepCall};
    use crate::app::{open_editors, PulsarApp};
    use plugin_editor_api::{EditorUndo, EditorUndoState, UndoService, UndoStep};

    #[test]
    fn an_opened_file_is_waited_for_until_it_loaded_failed_or_took_too_long() {
        use super::{wait_for_load, Progress};
        let limit = std::time::Duration::from_secs(5);
        let mut steps = [Progress::Loading, Progress::Loaded].into_iter();
        assert_eq!(wait_for_load(limit, || steps.next().unwrap()), Ok(true));
        assert_eq!(wait_for_load(limit, || Progress::Failed), Err(()));
        let none = std::time::Duration::ZERO;
        assert_eq!(wait_for_load(none, || Progress::Loading), Ok(false));
    }

    #[test]
    fn only_a_file_in_the_open_project_is_named() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let inside = root.join("maps").join("Arena.level");
        assert_eq!(
            file_to_open("maps/Arena.level", Some(root)).unwrap(),
            inside
        );
        assert_eq!(
            file_to_open(&inside.display().to_string(), Some(root)).unwrap(),
            inside
        );
        assert!(file_to_open("../Other.level", Some(root)).is_err());
        // With no project open, only a full path names a file.
        assert!(file_to_open("maps/Arena.level", None).is_err());
        assert!(file_to_open(&inside.display().to_string(), None).is_ok());
    }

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

    /// A stand-in for what an editor hands over: a list of edits, the last
    /// `undone` of which are taken back.
    #[derive(Default)]
    struct Edits {
        made: std::sync::Mutex<(Vec<String>, usize, u64)>,
    }

    impl Edits {
        fn handed(labels: &[&str]) -> Arc<dyn EditorUndo> {
            let edits = Edits::default();
            edits.made.lock().unwrap().0 = labels.iter().map(ToString::to_string).collect();
            Arc::new(edits)
        }
    }

    impl EditorUndo for Edits {
        fn state(&self, _: &mut gpui::App) -> Result<EditorUndoState, String> {
            let made = self.made.lock().unwrap();
            let applied = made.0.len() - made.1;
            Ok(EditorUndoState {
                revision: made.2,
                undo: applied.checked_sub(1).map(|at| made.0[at].clone()),
                redo: made.0.get(applied).cloned(),
            })
        }

        fn step(&self, step: UndoStep, _: &mut Window, _: &mut gpui::App) -> Result<(), String> {
            let mut made = self.made.lock().unwrap();
            made.1 = match step {
                UndoStep::Undo => made.1 + 1,
                UndoStep::Redo => made.1 - 1,
            };
            made.2 += 1;
            Ok(())
        }
    }

    /// The panel of the tab that has `file`.
    fn panel_of(tabs: &Entity<TabPanel>, file: &Path, cx: &mut TestAppContext) -> gpui::EntityId {
        cx.read(|cx| {
            tabs.read(cx)
                .all_panels()
                .iter()
                .find(|panel| panel.panel_file_path(cx).as_deref() == Some(file))
                .expect("a tab")
                .view()
                .entity_id()
        })
    }

    /// The label of the step made, or why none was.
    fn step(
        cx: &mut TestAppContext,
        service: &UndoService,
        step: UndoStep,
        file: Option<&Path>,
        editor: Option<u64>,
        revision: Option<u64>,
    ) -> Result<String, String> {
        let call = StepCall {
            step,
            file: file.map(Path::to_path_buf),
            editor,
            revision,
        };
        let stepped = cx.update(|cx| step_editor(&call, service, cx));
        cx.run_until_parked();
        stepped.map(|stepped| stepped.label)
    }

    #[gpui::test]
    fn undo_and_redo_need_the_current_revision(cx: &mut TestAppContext) {
        let _globals = crate::app::engine_globals();
        let project = tempfile::tempdir().unwrap();
        let hero = project.path().join("Hero.asset");
        let (_, tabs) = editor_with_tabs(cx, project.path(), std::slice::from_ref(&hero));
        let service = UndoService::new();
        let edits = Edits::handed(&["add a", "add b"]);
        service.register_editor(panel_of(&tabs, &hero, cx), &edits);
        let revision = |cx: &mut TestAppContext| cx.update(|cx| edits.state(cx)).unwrap().revision;

        let unnamed = step(cx, &service, UndoStep::Undo, Some(&hero), None, None);
        let refusal = unnamed.expect_err("no revision");
        assert!(
            refusal.contains("revision 0") && refusal.contains("add b"),
            "{refusal}"
        );
        let old = step(cx, &service, UndoStep::Undo, Some(&hero), None, Some(7));
        assert!(old.expect_err("old revision").contains("old"));
        assert_eq!(revision(cx), 0, "nothing was changed");

        let seen = Some(revision(cx));
        // The only open file that can be stepped need not be named.
        let undone = step(cx, &service, UndoStep::Undo, None, None, seen);
        assert_eq!(undone.as_deref(), Ok("add b"));
        let stale = step(cx, &service, UndoStep::Undo, Some(&hero), None, seen);
        assert!(stale.is_err(), "the revision moved with the step");

        let seen = Some(revision(cx));
        let redone = step(cx, &service, UndoStep::Redo, Some(&hero), None, seen);
        assert_eq!(redone.as_deref(), Ok("add b"));
        let seen = Some(revision(cx));
        let nothing = step(cx, &service, UndoStep::Redo, Some(&hero), None, seen);
        assert!(nothing
            .expect_err("nothing to redo")
            .contains("nothing to redo"));
    }

    /// A tab a person opened, or one of a restored layout, is a [`LazyPanel`]
    /// around the editor, which registers under its own id and not the tab's.
    #[gpui::test]
    fn undo_reaches_the_editor_inside_a_lazy_tab(cx: &mut TestAppContext) {
        let _globals = crate::app::engine_globals();
        let project = tempfile::tempdir().unwrap();
        let hero = project.path().join("Hero.asset");
        let other = project.path().join("Other.asset");
        let (window, tabs) = editor_with_tabs(cx, project.path(), std::slice::from_ref(&other));
        let service = UndoService::new();
        let edits = Edits::handed(&["add a"]);
        // As a plugin's editor does, it registers when it is built.
        let (registry, handed, file) = (service.clone(), edits.clone(), hero.clone());
        let builder: LazyBuilder = Arc::new(move |_, _, cx| {
            let editor = page(&file, cx);
            registry.register_editor(editor.view().entity_id(), &handed);
            Some(editor)
        });
        cx.update_window(window, |_, window, cx| {
            let state = PanelState::default().with_file(hero.to_string_lossy());
            let tab = LazyPanel::sleeping(state, builder, cx);
            tabs.update(cx, |tabs, cx| tabs.add_panel(tab, window, cx));
        })
        .unwrap();

        // No frame has run, so there is no editor yet.
        let early = step(cx, &service, UndoStep::Undo, Some(&hero), None, Some(0));
        assert!(early.expect_err("not loaded").contains("is not loaded"));

        // Drawing the tab asks for its editor, which the next frame builds.
        cx.update_window(window, |_, window, cx| {
            window.draw(cx).clear();
            window.simulate_next_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();

        let undone = step(cx, &service, UndoStep::Undo, Some(&hero), None, Some(0));
        assert_eq!(undone.as_deref(), Ok("add a"));
    }

    #[gpui::test]
    fn a_step_that_has_no_one_target_is_refused(cx: &mut TestAppContext) {
        let _globals = crate::app::engine_globals();
        let project = tempfile::tempdir().unwrap();
        let hero = project.path().join("Hero.asset");
        let plain = project.path().join("Notes.txt");
        let arena = project.path().join("Arena.level");
        let shut = project.path().join("Shut.asset");
        let (window, tabs) = editor_with_tabs(cx, project.path(), &[arena.clone(), plain.clone()]);
        let service = UndoService::new();

        let level = step(cx, &service, UndoStep::Undo, Some(&arena), None, Some(0));
        assert!(level.expect_err("a level").contains("level_editor_undo"));
        let closed = step(cx, &service, UndoStep::Undo, Some(&shut), None, Some(0));
        assert!(closed.expect_err("not open").contains("is not open"));
        let mute = step(cx, &service, UndoStep::Undo, Some(&plain), None, Some(0));
        assert!(mute
            .expect_err("hands over nothing")
            .contains("hands over no undo"));
        let none = step(cx, &service, UndoStep::Undo, None, None, Some(0));
        assert!(none
            .expect_err("nothing to take")
            .contains("level_editor_undo"));

        // The same file in a tab and in a pop-out: two editors, two histories.
        cx.update_window(window, |_, window, cx| {
            let page = page(&hero, cx);
            tabs.update(cx, |tabs, cx| tabs.add_panel(page, window, cx));
        })
        .unwrap();
        let mut second = None;
        cx.update(|cx| {
            let bounds = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.)));
            let view = page(&hero, cx);
            second = Some(view.view().entity_id());
            let spec = PopoutSpec::panel(
                view,
                WindowBounds::Windowed(bounds),
                DockChannel::default(),
                None,
            );
            open_popout_with(spec, cx).expect("pop-out");
        });
        cx.run_until_parked();
        let (first, second) = (panel_of(&tabs, &hero, cx), second.unwrap());
        let (mine, theirs) = (Edits::handed(&["first"]), Edits::handed(&["second"]));
        service.register_editor(first, &mine);
        service.register_editor(second, &theirs);

        let both = step(cx, &service, UndoStep::Undo, Some(&hero), None, Some(0));
        let both = both.expect_err("two editors");
        for editor in [first, second] {
            assert!(
                both.contains(&format!("editor {}", editor.as_u64())),
                "{both}"
            );
        }
        let chosen = step(
            cx,
            &service,
            UndoStep::Undo,
            Some(&hero),
            Some(second.as_u64()),
            Some(0),
        );
        assert_eq!(chosen.as_deref(), Ok("second"));
        assert_eq!(cx.update(|cx| mine.state(cx)).unwrap().revision, 0);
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
