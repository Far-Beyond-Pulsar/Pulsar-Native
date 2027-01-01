//! The contents of asset files as MCP tools: `asset_content_types`,
//! `asset_content_describe`, `asset_content_read` and `asset_content_write`.
//!
//! A file type's owner supplies what the tools need to know about it
//! (`AssetContentRegistration`). A file that an editor has open is read and
//! changed through the document the editor handed to the host's undo service,
//! never behind it; any other file is read and saved through `engine_fs`.

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use engine_fs::project_path::{in_project, Access};
use engine_fs::virtual_fs;
use gpui::App;
use plugin_editor_api::asset_contents::{AssetCheck, AssetContentRegistration};
use plugin_editor_api::{DocumentId, FileTypeId, OpenContents, OpenContentsState, UndoService};
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use serde_json::{json, Value};

/// How long a call waits for the UI thread, and for its file to be written.
const LIMIT: Duration = Duration::from_secs(10);
/// The largest file the tools take.
const MAX_FILE: usize = 4 * 1024 * 1024;
/// The most text one `asset_content_read` answers with.
const PAGE: usize = 64 * 1024;

/// The way to the UI thread.
pub(crate) trait Ui {
    fn run<R: Send + 'static>(
        &self,
        work: impl FnOnce(&mut App) -> R + Send + 'static,
    ) -> Result<R, String>;
}

pub(crate) struct Bridge;

impl Ui for Bridge {
    fn run<R: Send + 'static>(
        &self,
        work: impl FnOnce(&mut App) -> R + Send + 'static,
    ) -> Result<R, String> {
        ui_common::ui_call::call(LIMIT, work)
    }
}

/// What the tools act on.
struct Host<U> {
    ui: U,
    project: PathBuf,
    undo: UndoService,
    /// The registration for a file, by the type its name says it is.
    of_file: fn(&Path) -> Option<&'static AssetContentRegistration>,
    /// How long a write waits to start: [`LIMIT`].
    limit: Duration,
}

/// An editor's document that has the named file open.
struct Open {
    document: Arc<dyn OpenContents>,
    state: OpenContentsState,
}

/// A named file.
struct Named {
    path: PathBuf,
    relative: String,
    registration: &'static AssetContentRegistration,
}

fn argument<'a>(arguments: &'a Value, name: &str) -> Result<&'a str, String> {
    arguments
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("`{name}` is required"))
}

/// What stands for the contents a caller saw.
fn revision(text: &str) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn size_limit(bytes: u64) -> Result<(), String> {
    if bytes > MAX_FILE as u64 {
        return Err(format!(
            "the file is {bytes} bytes; these tools take files up to {MAX_FILE}"
        ));
    }
    Ok(())
}

fn file_text(path: &Path) -> Result<String, String> {
    let meta = virtual_fs::metadata(path)
        .map_err(|error| format!("{} cannot be read: {error}", path.display()))?;
    size_limit(meta.size)?;
    virtual_fs::read_to_string(path).map_err(|error| error.to_string())
}

impl<U: Ui> Host<U> {
    fn named(&self, arguments: &Value, access: Access) -> Result<Named, String> {
        let given = argument(arguments, "path")?;
        let found = in_project(&self.project, Path::new(given), access)
            .map_err(|refused| refused.to_string())?;
        // The checked place, in the project's own spelling, which is how an
        // editor opens files.
        let path = self.project.join(&found.relative);
        if !virtual_fs::is_file(&path) {
            return Err(format!("{} is not a file", path.display()));
        }
        let registration = (self.of_file)(&path).ok_or_else(|| {
            format!(
                "nothing says how to read or write {}; asset_content_types lists the types that can be",
                path.display()
            )
        })?;
        Ok(Named {
            relative: found.relative.to_string_lossy().replace('\\', "/"),
            path,
            registration,
        })
    }

    /// The editor's document for `path`, when one has it open.
    fn open(&self, path: &Path) -> Result<Option<Open>, String> {
        let mut documents = self.undo.contents(&DocumentId::for_path(path));
        if documents.len() > 1 {
            return Err(format!(
                "{} editors have {} open; close all but one",
                documents.len(),
                path.display()
            ));
        }
        let Some(document) = documents.pop() else {
            return Ok(None);
        };
        let asked = document.clone();
        let state = self.ui.run(move |cx| asked.state(cx))??;
        Ok(Some(Open { document, state }))
    }

    fn read(&self, arguments: &Value) -> Result<Value, String> {
        let named = self.named(arguments, Access::Read)?;
        let offset = arguments.get("offset").and_then(Value::as_u64).unwrap_or(0);
        let (text, open, unsaved, cannot_undo) = match self.open(&named.path)? {
            Some(open) => (
                open.state.text,
                true,
                open.state.unsaved,
                open.state.cannot_undo,
            ),
            None => (file_text(&named.path)?, false, false, false),
        };
        size_limit(text.len() as u64)?;
        let mut start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(text.len());
        while !text.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = start.saturating_add(PAGE).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let mut answer = json!({
            "path": named.relative,
            "type": named.registration.file_type,
            "revision": revision(&text),
            "open": open,
            "unsaved": unsaved,
            "total_bytes": text.len(),
            "truncated": start > 0 || end < text.len(),
            "contents": &text[start..end],
        });
        if end < text.len() {
            answer["next_offset"] = json!(end);
        }
        if cannot_undo {
            answer["undoable"] = json!(false);
        }
        Ok(answer)
    }

    fn write(&self, arguments: &Value) -> Result<Value, String> {
        let named = self.named(arguments, Access::Write)?;
        let seen = argument(arguments, "revision")?;
        let contents = argument(arguments, "contents")?;
        size_limit(contents.len() as u64)?;
        let open = self.open(&named.path)?;
        let current = match &open {
            Some(open) => open.state.text.clone(),
            None => file_text(&named.path)?,
        };
        if revision(&current) != seen {
            return Err(format!(
                "{} changed since revision {seen}; nothing was written. Read it again",
                named.relative
            ));
        }
        let checked = (named.registration.check)(&AssetCheck {
            project_root: &self.project,
            path: &named.path,
            current: &current,
            contents,
        })
        .map_err(|error| format!("{error}. Nothing was written"))?;

        let mut answer = json!({
            "path": named.relative,
            "open": open.is_some(),
            "warnings": checked.warnings,
        });
        let written = match open {
            Some(open) => {
                let text = checked.text;
                let state = self.ui.run(move |cx| {
                    open.document.replace(&current, &text, cx)?;
                    open.document.state(cx)
                })??;
                answer["unsaved"] = json!(state.unsaved);
                answer["undoable"] = json!(!state.cannot_undo);
                answer["note"] = json!(if state.cannot_undo {
                    "the change is in the open editor and not saved; it cannot be undone there"
                } else {
                    "the change is in the open editor and not saved: the person saves or undoes it there"
                });
                state.text
            }
            None => {
                self.save(&named, current, checked.text.clone())?;
                let saved = named.registration.saved;
                if let Err(error) = self.ui.run(move |cx| saved(cx)) {
                    answer["note"] = json!(format!("saved; open editors were not told: {error}"));
                }
                answer["unsaved"] = json!(false);
                checked.text
            }
        };
        answer["revision"] = json!(revision(&written));
        Ok(answer)
    }

    /// Put `text` in the file, in order with the editor's other writes, if it
    /// still holds `current` and nothing has opened it meanwhile.
    fn save(&self, named: &Named, current: String, text: String) -> Result<(), String> {
        let path = named.path.clone();
        let undo = self.undo.clone();
        // Set once: by the job when it starts to write, or by this call when it
        // gives up, so that a call that gave up never writes later.
        let claimed = Arc::new(AtomicBool::new(false));
        let claim = claimed.clone();
        let written = editor_task_queue::writes::write_to(
            vec![path.clone()],
            format!("Writing {}", named.relative),
            move || {
                if !undo.contents(&DocumentId::for_path(&path)).is_empty() {
                    return Err("an editor opened the file meanwhile".to_string());
                }
                if file_text(&path)? != current {
                    return Err("the file changed meanwhile".to_string());
                }
                if claim.swap(true, Ordering::SeqCst) {
                    return Err("the call gave up waiting".to_string());
                }
                virtual_fs::save_file(&path, text.as_bytes()).map_err(|error| error.to_string())
            },
        );
        let mut written = std::pin::pin!(written);
        let limit = self.limit;
        let answered = smol::block_on(smol::future::or(
            async { Some((&mut written).await) },
            async move {
                smol::Timer::after(limit).await;
                None
            },
        ));
        let answered = match answered {
            Some(answered) => answered,
            None if !claimed.swap(true, Ordering::SeqCst) => {
                return Err(format!(
                    "the write did not start within {limit:?}; nothing was written"
                ));
            }
            // It is writing: only its result says what the file holds.
            None => smol::block_on(written),
        };
        match answered {
            Ok(result) => {
                result.map_err(|error| format!("{error}; nothing was written. Read it again"))
            }
            Err(_) => Err("the write failed; read the file to see what it holds".to_string()),
        }
    }
}

// ── The tools ───────────────────────────────────────────────────────────────

fn registered() -> impl Iterator<Item = &'static AssetContentRegistration> {
    pulsar_plugins::registered::<AssetContentRegistration>()
}

fn of_file(path: &Path) -> Option<&'static AssetContentRegistration> {
    let file_type = plugin_manager::file_type_for_path(path)?;
    registered().find(|registration| registration.file_type == file_type.as_str())
}

fn host() -> Result<Host<Bridge>, String> {
    let project = engine_state::get_project_path()
        .map(PathBuf::from)
        .ok_or("no project is open")?;
    let undo = plugin_manager::global()
        .map(|manager| manager.read().editor_services().undo)
        .ok_or("the editor is still starting")?;
    Ok(Host {
        ui: Bridge,
        project,
        undo,
        of_file,
        limit: LIMIT,
    })
}

fn parse(arguments: &str) -> Value {
    serde_json::from_str(arguments).unwrap_or_else(|_| json!({}))
}

fn answer(result: Result<Value, String>) -> ToolResult {
    match result {
        Ok(value) => ToolResult::json(&value),
        Err(message) => ToolResult::error(message),
    }
}

/// The name and extension the file type was registered with.
fn named_type(file_type: &str) -> (String, String) {
    let found = plugin_manager::global().and_then(|manager| {
        let manager = manager.read();
        manager
            .file_type_registry()
            .get_file_type(&FileTypeId::new(file_type))
            .map(|found| (found.display_name.clone(), found.extension.clone()))
    });
    found.unwrap_or_else(|| (file_type.to_string(), String::new()))
}

fn types(_: &str) -> ToolResult {
    let mut types: Vec<Value> = registered()
        .map(|registration| {
            let (name, extension) = named_type(registration.file_type);
            json!({"type": registration.file_type, "name": name, "extension": extension})
        })
        .collect();
    types.sort_by(|a, b| a["type"].as_str().cmp(&b["type"].as_str()));
    ToolResult::json(&json!({"count": types.len(), "types": types}))
}

fn describe(arguments: &str) -> ToolResult {
    let arguments = parse(arguments);
    answer(argument(&arguments, "type").and_then(|wanted| {
        let registration = registered()
            .find(|registration| registration.file_type == wanted)
            .ok_or_else(|| format!("no type `{wanted}`; asset_content_types lists them"))?;
        Ok(json!({"type": wanted, "format": (registration.describe)()}))
    }))
}

fn read(arguments: &str) -> ToolResult {
    answer(host().and_then(|host| host.read(&parse(arguments))))
}

fn write(arguments: &str) -> ToolResult {
    answer(host().and_then(|host| host.write(&parse(arguments))))
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "asset_content_types",
        title: "List the file types whose contents can be read and written",
        description: "The asset file types that asset_content_read and asset_content_write take.",
        input_schema: r#"{"type":"object","properties":{}}"#,
        annotations: Annotations::READ_ONLY,
        call: types,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "asset_content_describe",
        title: "Describe a file type's format",
        description: "The format of one type from asset_content_types: its fields and what each may hold. Call before writing a file of the type.",
        input_schema: r#"{"type":"object","properties":{"type":{"type":"string","description":"A type id from asset_content_types."}},"required":["type"]}"#,
        annotations: Annotations::READ_ONLY,
        call: describe,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "asset_content_read",
        title: "Read an asset file's contents",
        description: "The text of an asset file of the project, with the revision to pass to asset_content_write. A file open in an editor is read from the editor, unsaved edits included. Long contents come in parts: `truncated` says so and `next_offset` where to go on.",
        input_schema: r#"{"type":"object","properties":{"path":{"type":"string","description":"The file, absolute or relative to the project."},"offset":{"type":"integer","minimum":0,"description":"Byte to start at, from an earlier answer's next_offset."}},"required":["path"]}"#,
        annotations: Annotations::READ_ONLY,
        call: read,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "asset_content_write",
        title: "Replace an asset file's contents",
        description: "Replace the whole contents of an existing asset file, after checking them by the type's rules. A file open in an editor is changed there, unsaved, and the person can undo it unless the answer says `undoable`: false. A file that is not open is saved to disk, which cannot be undone. Refused, with nothing changed, when the file differs from `revision` or the contents are wrong.",
        input_schema: r#"{"type":"object","properties":{"path":{"type":"string","description":"The file, absolute or relative to the project."},"revision":{"type":"string","description":"The revision asset_content_read gave for the contents being replaced."},"contents":{"type":"string","description":"The whole new text, in the format asset_content_describe gives."}},"required":["path","revision","contents"]}"#,
        annotations: Annotations::DESTRUCTIVE,
        call: write,
    }
}

#[cfg(test)]
#[path = "asset_contents_tests.rs"]
mod tests;
