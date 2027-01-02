//! Finding assets as MCP tools: `asset_list` and `asset_references`.
//!
//! An asset is what the Files drawer shows as one item: a file, or a folder
//! that is one thing (a class). `asset_list` reads the project's file index, as
//! the drawer does, and `asset_references` asks what the drawer's References
//! view asks. Neither needs the UI thread.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use engine_fs::project_path::{in_project, Access};
use engine_fs::{virtual_fs, FileIndexQuery, IndexedFile};
use plugin_editor_api::{FileStructure, FileTypeDefinition};
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use pulsar_project::generated;
use serde_json::{json, Value};

use crate::utils::cloud_join;
use crate::utils::state::{FolderReader, HiddenFiles};

/// How many items an answer holds when the call names no `limit`.
const PAGE: usize = 100;
/// The most one answer holds.
const MAX_PAGE: usize = 500;
/// How long a call waits for the search for references.
const LIMIT: Duration = Duration::from_secs(60);

pub(crate) fn text<'a>(arguments: &'a Value, name: &str) -> Option<&'a str> {
    arguments
        .get(name)
        .and_then(Value::as_str)
        .filter(|given| !given.is_empty())
}

/// `offset` and `limit` of a call.
fn page(arguments: &Value) -> Result<(usize, usize), String> {
    let number = |name: &str| {
        arguments
            .get(name)
            .and_then(Value::as_u64)
            .and_then(|given| usize::try_from(given).ok())
    };
    let limit = match arguments.get("limit") {
        None | Some(Value::Null) => PAGE,
        Some(_) => number("limit")
            .filter(|limit| *limit >= 1)
            .ok_or("`limit` is a whole number, at least 1")?
            .min(MAX_PAGE),
    };
    Ok((number("offset").unwrap_or(0), limit))
}

/// `path` below the project, checked, with `/`; empty for the project itself.
fn checked(project: &Path, path: &str) -> Result<String, String> {
    let found = in_project(project, Path::new(path), Access::Read)
        .map_err(|refused| refused.to_string())?;
    Ok(found.relative.to_string_lossy().replace('\\', "/"))
}

/// Everything below `folder`, from the file index, or from the files themselves
/// for a project that has none (a remote one).
fn entries(project: &Path, folder: &str) -> Result<Vec<IndexedFile>, String> {
    if let Ok(Some(index)) = engine_fs::open_project_file_index(project) {
        let found = index.query(&FileIndexQuery {
            folder: Some(folder.to_owned()),
            include_directories: true,
            ..Default::default()
        });
        match found {
            Ok(found) => return Ok(found),
            Err(error) => tracing::warn!("asset_list: the file index did not answer: {error:#}"),
        }
    }
    let manifest = virtual_fs::manifest(project)
        .map_err(|error| format!("the project cannot be listed: {error}"))?;
    let below = format!("{folder}/");
    let mut found: Vec<IndexedFile> = manifest
        .into_iter()
        .map(|entry| (entry.path.replace('\\', "/"), entry))
        .filter(|(path, _)| folder.is_empty() || path.starts_with(&below))
        .map(|(path, entry)| {
            let name = path.rsplit('/').next().unwrap_or_default().to_owned();
            IndexedFile {
                extension: Path::new(&name)
                    .extension()
                    .map(|ext| ext.to_string_lossy().to_ascii_lowercase()),
                name,
                path,
                file_type_id: None,
                is_dir: entry.is_dir,
                size: entry.size,
                created: None,
                modified: entry.modified.and_then(|secs| i64::try_from(secs).ok()),
            }
        })
        .collect();
    found.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(found)
}

/// The paths of `entries` that `markers` name, and the folders that hold them.
fn marked<'a>(
    entries: &[IndexedFile],
    markers: impl Iterator<Item = &'a str>,
) -> (HashSet<String>, HashSet<String>) {
    let markers: HashSet<String> = markers.map(str::to_ascii_lowercase).collect();
    let paths: HashSet<String> = entries
        .iter()
        .filter(|entry| !entry.is_dir && markers.contains(&entry.name.to_ascii_lowercase()))
        .map(|entry| entry.path.clone())
        .collect();
    let folders = paths
        .iter()
        .filter_map(|path| path.rsplit_once('/').map(|(folder, _)| folder.to_owned()))
        .collect();
    (paths, folders)
}

/// The parts of `path` below `folder`, as `(path up to here, name)`.
fn steps<'a>(folder: &str, path: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
    let from = if folder.is_empty() {
        0
    } else {
        folder.len() + 1
    };
    let mut start = from.min(path.len());
    std::iter::from_fn(move || {
        if start >= path.len() {
            return None;
        }
        let end = path[start..].find('/').map_or(path.len(), |at| start + at);
        let step = (&path[..end], &path[start..end]);
        start = end + 1;
        Some(step)
    })
}

fn list(project: &Path, types: &[FileTypeDefinition], arguments: &Value) -> Result<Value, String> {
    let folder = match text(arguments, "folder") {
        Some(given) => {
            let folder = checked(project, given)?;
            if !virtual_fs::is_dir(&cloud_join(project, &folder)) {
                return Err(format!("{given} is not a folder of the project"));
            }
            folder
        }
        None => String::new(),
    };
    let wanted_type = text(arguments, "type");
    if let Some(wanted) = wanted_type {
        if !types.iter().any(|known| known.id.as_str() == wanted) {
            let mut known: Vec<&str> = types.iter().map(|known| known.id.as_str()).collect();
            known.sort_unstable();
            return Err(format!(
                "no file type `{wanted}`; the types are: {}",
                known.join(", ")
            ));
        }
    }
    let wanted_extension = text(arguments, "extension")
        .map(|given| given.trim_start_matches('.').to_ascii_lowercase());
    let wanted_name = text(arguments, "name").map(str::to_lowercase);
    let (offset, limit) = page(arguments)?;

    // What the engine generates is not shown, whether it is named or not.
    let entries = if generated::is_generated_folder(project, &cloud_join(project, &folder)) {
        Vec::new()
    } else {
        entries(project, &folder)?
    };
    let (marker_paths, _) = marked(
        &entries,
        types.iter().filter_map(|known| match &known.structure {
            FileStructure::FolderBased { marker_file, .. } => Some(marker_file.as_str()),
            FileStructure::Standalone => None,
        }),
    );
    let languages = pulsar_language::LanguageRegistry::current();
    let (_, class_dirs) = marked(&entries, languages.class_markers());
    let reader = FolderReader::new(project.to_path_buf(), types.to_vec());
    let hidden = HiddenFiles::current();

    // Folders that are one asset, or hidden: nothing below them is listed.
    let mut closed: HashSet<String> = HashSet::new();
    let mut total = 0;
    let mut assets: Vec<Value> = Vec::new();
    // In path order, so a folder comes before what is in it.
    for entry in entries {
        if entry.path == folder {
            continue;
        }
        let inside = steps(&folder, &entry.path)
            .any(|(path, _)| path.len() < entry.path.len() && closed.contains(path));
        if inside
            || steps(&folder, &entry.path).any(|(path, name)| {
                hidden.contains(name, entry.is_dir || path.len() < entry.path.len())
            })
        {
            continue;
        }
        // The name says whether a file matches, before anything is built for it.
        // A folder is judged after it is closed below.
        let unwanted = wanted_extension.as_deref().is_some_and(|wanted| {
            !entry
                .name
                .rsplit_once('.')
                .is_some_and(|(_, found)| found.eq_ignore_ascii_case(wanted))
        }) || wanted_name
            .as_deref()
            .is_some_and(|wanted| !entry.name.to_lowercase().contains(wanted));
        if unwanted && !entry.is_dir {
            continue;
        }
        let full = cloud_join(project, &entry.path);
        if entry.is_dir && generated::is_generated_folder(project, &full) {
            closed.insert(entry.path.clone());
            continue;
        }
        let item = reader.item_from_index_entry(project, entry.clone(), &marker_paths, &class_dirs);
        if entry.is_dir {
            if item.is_folder {
                continue;
            }
            closed.insert(entry.path.clone());
        }
        let file_type = item.file_type_def.as_ref().map(|known| known.id.as_str());
        if unwanted
            || wanted_type.is_some_and(|wanted| file_type != Some(wanted))
            // Reads the file, so it comes after the filters.
            || (!entry.is_dir && generated::is_generated_source(&full))
        {
            continue;
        }
        total += 1;
        if total <= offset || assets.len() >= limit {
            continue;
        }
        let mut asset = json!({
            "path": entry.path,
            "type": file_type,
            "folder_asset": entry.is_dir,
        });
        if let Some(language) = item.class_language {
            asset["class_language"] = json!(language);
        }
        if !entry.is_dir {
            asset["size"] = json!(entry.size);
        }
        if let Some(since) = item
            .modified
            .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        {
            asset["modified"] = json!(since.as_secs());
        }
        if item.read_only_mount.is_some() {
            asset["read_only"] = json!(true);
        }
        assets.push(asset);
    }
    let mut answer = json!({"total": total, "offset": offset, "assets": assets});
    let end = offset.saturating_add(limit);
    if end < total {
        answer["next_offset"] = json!(end);
    }
    Ok(answer)
}

/// `work` as an editor task, so the person sees what is reading the project,
/// waited for up to [`LIMIT`].
pub(crate) fn in_task<R: Send + 'static>(
    title: &'static str,
    work: impl FnOnce() -> R + Send + 'static,
) -> Result<R, String> {
    let (tx, rx) = smol::channel::bounded(1);
    editor_task_queue::global().submit(
        editor_task_queue::TaskDescription::new(
            title,
            "fs",
            editor_task_queue::TaskDuration::Short,
        ),
        move |ctx| {
            ctx.set_phase("Reading the project's files");
            let _ = tx.send_blocking(work());
            Ok(())
        },
    );
    let answered = smol::block_on(smol::future::or(async { Some(rx.recv().await) }, async {
        smol::Timer::after(LIMIT).await;
        None
    }));
    match answered {
        Some(Ok(found)) => Ok(found),
        Some(Err(_)) => Err(format!("the \"{title}\" task did not finish")),
        None => Err(format!(
            "the project is still being read after {LIMIT:?}; ask again when the \"{title}\" task is done"
        )),
    }
}

fn references(project: &Path, arguments: &Value) -> Result<Value, String> {
    let given = text(arguments, "path").ok_or("`path` is required")?;
    let relative = checked(project, given)?;
    if relative.is_empty() {
        return Err("name a file or folder in the project, not the project itself".into());
    }
    let target = cloud_join(project, &relative);
    if !virtual_fs::exists(&target).unwrap_or(false) {
        return Err(format!("{given} does not exist"));
    }
    let (offset, limit) = page(arguments)?;
    let root = project.to_path_buf();
    let found = in_task("Find references", move || {
        crate::utils::references::search(&root, &[target])
    })?
    .map_err(|error| format!("the search failed: {error:#}"))?;
    let mut more = false;
    let mut part = |files: Vec<PathBuf>| {
        more |= files.len() > offset.saturating_add(limit);
        let paths: Vec<String> = files
            .iter()
            .skip(offset)
            .take(limit)
            .map(|path| {
                let path = path.strip_prefix(project).unwrap_or(path);
                path.to_string_lossy().replace('\\', "/")
            })
            .collect();
        json!({"total": files.len(), "paths": paths})
    };
    let mut answer = json!({
        "path": relative,
        "used_by": part(found.used_by),
        "uses": part(found.uses),
        "unchecked": part(found.unchecked),
        "offset": offset,
    });
    if more {
        answer["next_offset"] = json!(offset.saturating_add(limit));
    }
    Ok(answer)
}

pub(crate) fn project() -> Result<PathBuf, String> {
    engine_state::get_project_path()
        .map(PathBuf::from)
        .ok_or_else(|| "no project is open".to_string())
}

pub(crate) fn parse(arguments: &str) -> Value {
    serde_json::from_str(arguments).unwrap_or_else(|_| json!({}))
}

pub(crate) fn answer(result: Result<Value, String>) -> ToolResult {
    match result {
        Ok(value) => ToolResult::json(&value),
        Err(message) => ToolResult::error(message),
    }
}

fn list_tool(arguments: &str) -> ToolResult {
    answer(project().and_then(|project| {
        let types: Vec<FileTypeDefinition> = plugin_manager::global()
            .map(|manager| {
                let manager = manager.read();
                manager
                    .file_type_registry()
                    .get_all_file_types()
                    .into_iter()
                    .cloned()
                    .collect()
            })
            .ok_or("the editor is still starting")?;
        list(&project, &types, &parse(arguments))
    }))
}

fn references_tool(arguments: &str) -> ToolResult {
    answer(project().and_then(|project| references(&project, &parse(arguments))))
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "asset_list",
        title: "List and search the project's assets",
        description: "The assets of the open project, as the Files drawer shows them without hidden files: each file, and each folder that is one asset (a class). Plain folders are not listed. What plugins provide under plugins/ is included and marked `read_only`. Filters combine. Answers come in pages: `total` counts all that match and `next_offset` says where to go on. To look inside a folder asset, name it as `folder`.",
        input_schema: r#"{"type":"object","properties":{"folder":{"type":"string","description":"Only what is below this folder, absolute or relative to the project."},"name":{"type":"string","description":"Only names that contain this, ignoring case."},"type":{"type":"string","description":"Only this file type id, as the `type` of an answer gives it."},"extension":{"type":"string","description":"Only this extension, such as png."},"offset":{"type":"integer","minimum":0,"description":"From an earlier answer's next_offset."},"limit":{"type":"integer","minimum":1,"maximum":500,"description":"How many to return; 100 when omitted."}}}"#,
        annotations: Annotations::READ_ONLY,
        call: list_tool,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "asset_references",
        title: "Find what uses an asset, and what it uses",
        description: "For a file or folder of the project: `used_by`, the saved project files that name it by id, path or (a placed class) class name, and `uses`, the files it names. `unchecked` are files that could not be read, so they may use it too. Not searched: unsaved edits, names built while the game runs, binary formats no plugin can read, build output, and files under plugins/ (so `uses` is empty for a target there). Files generated from an asset do not count as users. A long answer comes in pages: `next_offset`.",
        input_schema: r#"{"type":"object","properties":{"path":{"type":"string","description":"The file or folder, absolute or relative to the project."},"offset":{"type":"integer","minimum":0,"description":"From an earlier answer's next_offset."},"limit":{"type":"integer","minimum":1,"maximum":500,"description":"How many of each list to return; 100 when omitted."}},"required":["path"]}"#,
        annotations: Annotations::READ_ONLY,
        call: references_tool,
    }
}

#[cfg(test)]
#[path = "asset_search_tests.rs"]
mod tests;
