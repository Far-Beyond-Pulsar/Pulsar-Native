//! Renaming, moving and deleting assets as MCP tools: `asset_move` and
//! `asset_delete`.
//!
//! Both do what the Files drawer does. A move is refused while an open document
//! would write an old path back, and then gives the files that name what moved
//! its new path (`utils/moves.rs`). A delete moves to the project's trash
//! (`utils/trash.rs`), after the search the drawer makes for files that still
//! use what goes. Only the open tabs are asked and told on the UI thread.

use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use engine_fs::project_path::{in_project, Access};
use engine_fs::virtual_fs;
use gpui::App;
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use pulsar_project::generated;
use serde_json::{json, Value};

use crate::asset_contents::{Bridge, Ui};
use crate::asset_search::{answer, in_task, parse, project, text};
use crate::utils::project_files::{check_free, check_name};
use crate::utils::state::HiddenFiles;
use crate::utils::trash::Deletion;
use crate::utils::{moves, open_tabs, references};

/// How long a call waits for the files to be written.
const LIMIT: Duration = Duration::from_secs(60);
/// The most items one delete takes.
const MAX_DELETE: usize = 100;
/// The most files a refusal names.
const NAMED: usize = 20;

/// What the tools act on.
struct Host<U> {
    ui: U,
    project: PathBuf,
}

/// A `true` or `false` of a call, `false` when absent. Anything else is refused: a
/// `check_only` that is not understood must not run the real thing.
fn flag(arguments: &Value, name: &str) -> Result<bool, String> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(false),
        Some(value) => value
            .as_bool()
            .ok_or_else(|| format!("`{name}` is true or false")),
    }
}

/// `path` below `base`, ignoring the case of letters.
fn below_ignoring_case(path: &Path, base: &Path) -> Option<PathBuf> {
    let lower = |part: Component| part.as_os_str().to_string_lossy().to_lowercase();
    let mut rest = path.components();
    for part in base.components() {
        if lower(rest.next()?) != lower(part) {
            return None;
        }
    }
    Some(rest.as_path().to_path_buf())
}

/// Remove `folders`, made by this call, deepest first, while they hold nothing.
fn remove_made(folders: &[PathBuf]) {
    for folder in folders {
        let empty = virtual_fs::list_dir_whole(folder).is_ok_and(|held| held.is_empty());
        if !empty || virtual_fs::delete_path(folder).is_err() {
            return;
        }
    }
}

/// What `work` queued on the writer thread, waited for up to [`LIMIT`].
fn written<R, E>(work: impl Future<Output = Result<R, E>>) -> Option<Result<R, E>> {
    smol::block_on(smol::future::or(async { Some(work.await) }, async {
        smol::Timer::after(LIMIT).await;
        None
    }))
}

/// Let the saves and copies asked for before land, so none of them writes an
/// old path back after it.
fn settle(paths: Vec<PathBuf>) -> Result<(), String> {
    match written(editor_task_queue::writes::write_to(
        paths,
        "Wait for saves",
        || (),
    )) {
        Some(Ok(())) => Ok(()),
        _ => Err("files are still being saved; nothing was changed, ask again".into()),
    }
}

impl<U: Ui> Host<U> {
    fn relative(&self, path: &Path) -> String {
        let path = path.strip_prefix(&self.project).unwrap_or(path);
        path.to_string_lossy().replace('\\', "/")
    }

    fn all_relative(&self, paths: &[PathBuf]) -> Vec<String> {
        paths.iter().map(|path| self.relative(path)).collect()
    }

    /// `given` as a path of the project that may be renamed, moved, deleted or
    /// written to: what the drawer shows and lets a person change.
    fn changeable(&self, given: &str) -> Result<PathBuf, String> {
        let found = in_project(&self.project, Path::new(given), Access::Write)
            .map_err(|refused| refused.to_string())?;
        if found.relative.as_os_str().is_empty() {
            return Err("name a file or folder in the project, not the project itself".into());
        }
        // `relative` is where the path really is, with links followed. A link is
        // renamed or deleted itself, as in the drawer, so it keeps its name; any
        // other path takes the disk's spelling.
        let relative = match below_ignoring_case(&found.path, &self.project) {
            Some(named)
                if !below_ignoring_case(&named, &found.relative)
                    .is_some_and(|rest| rest.as_os_str().is_empty()) =>
            {
                named
            }
            None if virtual_fs::is_symlink(&found.path).unwrap_or(false) => {
                return Err(format!(
                    "{given} is a link: name it by its path in the project"
                ));
            }
            _ => found.relative,
        };
        let hidden = HiddenFiles::current();
        let mut path = self.project.clone();
        let mut parts = relative.components().peekable();
        while let Some(part) = parts.next() {
            path.push(part);
            let folder = parts.peek().is_some() || virtual_fs::is_dir(&path);
            if hidden.contains(&part.as_os_str().to_string_lossy(), folder) {
                return Err(format!(
                    "{given} is hidden (the trash, the editor's own files, the objects of a split level or a file made from an asset): the Files drawer does not change it"
                ));
            }
            let made = if folder {
                generated::is_generated_folder(&self.project, &path)
            } else {
                virtual_fs::is_file(&path) && generated::is_generated_source(&path)
            };
            if made {
                return Err(format!("the engine generates {given}; it is not changed"));
            }
        }
        Ok(path)
    }

    /// `given`, which has to be there.
    fn existing(&self, given: &str) -> Result<PathBuf, String> {
        let path = self.changeable(given)?;
        if !virtual_fs::exists(&path).unwrap_or(false) {
            return Err(format!("{given} does not exist"));
        }
        Ok(path)
    }

    /// Where `asset_move` is to put something: the checked folder, and the name
    /// as given, so that a rename can change only the case of letters.
    fn destination(&self, given: &str) -> Result<PathBuf, String> {
        let checked = self.changeable(given)?;
        let name = Path::new(given)
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| format!("{given} names no file"))?;
        check_name(name)?;
        let folder = checked.parent().ok_or("No parent directory")?;
        Ok(folder.join(name))
    }

    fn move_asset(&self, arguments: &Value) -> Result<Value, String> {
        let given = text(arguments, "path").ok_or("`path` is required")?;
        let to = text(arguments, "to").ok_or("`to` is required")?;
        let check_only = flag(arguments, "check_only")?;
        let from = self.existing(given)?;
        let to = self.destination(to)?;
        movable(&from, &to)?;

        // A save that waits could name `from` only once it has landed.
        settle(vec![self.project.clone()])?;
        let root = self.project.clone();
        let planned = vec![(from.clone(), to.clone())];
        let (found, unsaved) = in_task("Find what uses the moved files", move || {
            moves::find(&root, &planned)
        })?
        .map_err(|error| {
            format!("what uses {given} could not be searched, so nothing was moved: {error:#}")
        })?;
        let after = |files: &[PathBuf]| -> Vec<String> {
            files
                .iter()
                .map(|file| match file.strip_prefix(&from) {
                    Ok(rest) if rest.as_os_str().is_empty() => self.relative(&to),
                    Ok(rest) => self.relative(&to.join(rest)),
                    Err(_) => self.relative(file),
                })
                .collect()
        };
        let users = after(&found.users);
        let by_hand = after(&found.by_hand);
        if !check_only {
            settle(vec![from.clone(), to.clone()])?;
        }

        let moved = (from.clone(), to.clone());
        // In one step on the UI thread, so that no tab opens in between. The
        // new paths are queued there too: a caller that gives up does not
        // leave a move without them.
        let update = self
            .ui
            .run(move |cx: &mut App| -> Result<Option<_>, String> {
                let (from, to) = moved;
                movable(&from, &to)?;
                let refused = open_tabs::rename_refused(&from, &to, cx)
                    .or_else(|| moves::held_back(&found, &unsaved, cx));
                if let Some(reason) = refused {
                    return Err(reason);
                }
                if check_only {
                    return Ok(None);
                }
                let folder = to.parent().ok_or("No parent directory")?;
                let made: Vec<PathBuf> = folder
                    .ancestors()
                    .take_while(|folder| !virtual_fs::exists(folder).unwrap_or(true))
                    .map(Path::to_path_buf)
                    .collect();
                let renamed = virtual_fs::create_dir_all(folder)
                    .map_err(anyhow::Error::from)
                    .and_then(|()| level_files::rename(&from, &to));
                if let Err(error) = renamed {
                    remove_made(&made);
                    return Err(format!("it could not be moved: {error:#}"));
                }
                open_tabs::renamed(&from, &to, cx);
                Ok(Some(moves::update(found, vec![(from, to)])))
            })??;

        let mut answer = json!({
            "from": self.relative(&from),
            "to": self.relative(&to),
            "updated": users,
            "failed": [],
            "by_hand": by_hand,
        });
        let Some(update) = update else {
            answer["check_only"] = json!(true);
            return Ok(answer);
        };
        match written(update) {
            Some(Ok(updated)) => {
                answer["updated"] = json!(self.all_relative(&updated.changed));
                answer["failed"] = updated
                    .failed
                    .iter()
                    .map(|(path, error)| json!({"path": self.relative(path), "error": error}))
                    .collect();
            }
            Some(Err(error)) => {
                return Err(format!(
                    "it was moved, but writing the new path into {} failed: {error}; change them by hand",
                    users.join(", ")
                ));
            }
            None => {
                answer["note"] = json!(
                    "moved; the files in `updated` are still being written (tasks_list shows it)"
                );
            }
        }
        Ok(answer)
    }

    fn delete(&self, arguments: &Value) -> Result<Value, String> {
        let given: Vec<&str> = arguments
            .get("paths")
            .and_then(Value::as_array)
            .and_then(|paths| paths.iter().map(Value::as_str).collect())
            .ok_or("`paths` is required: an array of files or folders of the project")?;
        if given.is_empty() || given.len() > MAX_DELETE {
            return Err(format!("`paths` takes 1 to {MAX_DELETE} items"));
        }
        let check_only = flag(arguments, "check_only")?;
        let force = flag(arguments, "force")?;
        let mut targets = Vec::new();
        for given in given {
            let path = self.existing(given)?;
            if !targets.contains(&path) {
                targets.push(path);
            }
        }

        settle(vec![self.project.clone()])?;
        let (root, searched) = (self.project.clone(), targets.clone());
        let found = in_task("Find references", move || {
            references::search(&root, &searched)
        })
        .and_then(|found| found.map_err(|error| format!("{error:#}")));
        let searched = found.is_ok();
        let (used_by, unchecked) = match found {
            Ok(found) => (
                self.all_relative(&found.used_by),
                self.all_relative(&found.unchecked),
            ),
            Err(_) if force => (Vec::new(), Vec::new()),
            Err(error) => {
                return Err(format!(
                    "what uses these could not be searched, so nothing was deleted: {error}. `force` deletes them without the search"
                ));
            }
        };
        if !used_by.is_empty() && !force {
            let mut named = used_by[..used_by.len().min(NAMED)].join(", ");
            if used_by.len() > NAMED {
                named = format!("{named} and {} more", used_by.len() - NAMED);
            }
            return Err(format!(
                "nothing was deleted: {} files still use these ({named}). Change them first, or pass `force` to delete anyway",
                used_by.len()
            ));
        }
        if !check_only {
            settle(targets.clone())?;
        }

        let root = self.project.clone();
        let (deleted, trash) = self.ui.run(move |cx: &mut App| -> Result<_, String> {
            for path in &targets {
                if let Some(reason) = open_tabs::delete_refused(path, cx) {
                    return Err(format!("nothing was deleted (nor may it be): {reason}"));
                }
            }
            if check_only {
                return Ok((targets, None));
            }
            let (deletion, failures) = Deletion::apply(&root, &targets);
            if let Some((path, error)) = failures.first() {
                let failed = format!(
                    "{} could not be moved to the trash: {error}",
                    path.display()
                );
                let kept = deletion.and_then(|mut deletion| {
                    let (_, left) = deletion.restore();
                    open_tabs::deleted(&deletion.deleted(), cx);
                    (!left.is_empty()).then(|| deletion.folder().to_path_buf())
                });
                return Err(match kept {
                    Some(folder) => format!(
                        "{failed}. Some of the others could not be put back and are in {}",
                        folder.display()
                    ),
                    None => format!("{failed}. Nothing was deleted"),
                });
            }
            let deletion = deletion.ok_or("nothing was deleted")?;
            let deleted = deletion.deleted();
            open_tabs::deleted(&deleted, cx);
            Ok((deleted, Some(deletion.folder().to_path_buf())))
        })??;

        let mut answer = json!({
            "deleted": self.all_relative(&deleted),
            "used_by": used_by,
            "unchecked": unchecked,
        });
        if !searched {
            answer["searched"] = json!(false);
        }
        match trash {
            Some(folder) => answer["trash"] = json!(self.relative(&folder)),
            None => answer["check_only"] = json!(true),
        }
        Ok(answer)
    }
}

/// Why `from` cannot become `to`, before any tab is asked.
fn movable(from: &Path, to: &Path) -> Result<(), String> {
    if from == to {
        return Err("`to` is where it already is".into());
    }
    if to.starts_with(from) {
        return Err("a folder cannot be moved into itself".into());
    }
    check_free(from, to)?;
    if level_files::objects_beside(from).is_some() {
        check_free(
            &level_files::objects_folder(from),
            &level_files::objects_folder(to),
        )?;
    }
    let above = to
        .ancestors()
        .skip(1)
        .find(|folder| virtual_fs::exists(folder).unwrap_or(false));
    if above.is_some_and(|folder| !virtual_fs::is_dir(folder)) {
        return Err("a folder of `to` is a file".into());
    }
    Ok(())
}

fn host() -> Result<Host<Bridge>, String> {
    Ok(Host {
        ui: Bridge,
        project: project()?,
    })
}

fn move_tool(arguments: &str) -> ToolResult {
    answer(host().and_then(|host| host.move_asset(&parse(arguments))))
}

fn delete_tool(arguments: &str) -> ToolResult {
    answer(host().and_then(|host| host.delete(&parse(arguments))))
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "asset_move",
        title: "Rename or move an asset",
        description: "Rename or move a file or folder of the project, as the Files drawer does, and give the saved files that name it its new path. `to` is the whole new path, name included; missing folders are made and nothing is replaced. Refused while an editor that does not follow its file has it open, or while an open document that uses it would save the old path back. A level that uses it and has no unsaved changes does not refuse: it is loaded again with the new path, and its undo history is lost (with unsaved changes it refuses: save it first). `updated` are the files that got the new path, `failed` those that could not be written, and `by_hand` those that have to be changed by hand. Rewriting closed files cannot be undone; moving it back does the same the other way. Names a script builds while the game runs are not seen. `check_only` answers the same and changes nothing.",
        input_schema: r#"{"type":"object","properties":{"path":{"type":"string","description":"The file or folder, absolute or relative to the project."},"to":{"type":"string","description":"Its new path, absolute or relative to the project."},"check_only":{"type":"boolean","description":"Only say what would change."}},"required":["path","to"]}"#,
        annotations: Annotations::DESTRUCTIVE,
        call: move_tool,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "asset_delete",
        title: "Delete assets to the project's trash",
        description: "Move files or folders of the project to its trash (.pulsar/trash), as the Files drawer's delete does. Nothing is removed for good, and emptying the trash is the person's. Refused while an editor has one of them open, and, without `force`, while other saved files use them. Unsaved edits are not seen. `trash` is where they are now, at their paths from the project; moving them back restores them. `check_only` answers the same and changes nothing.",
        input_schema: r#"{"type":"object","properties":{"paths":{"type":"array","items":{"type":"string"},"minItems":1,"maxItems":100,"description":"The files or folders, absolute or relative to the project."},"force":{"type":"boolean","description":"Delete although other files use them, or could not be searched."},"check_only":{"type":"boolean","description":"Only say what would be deleted and what uses it."}},"required":["paths"]}"#,
        annotations: Annotations::DESTRUCTIVE,
        call: delete_tool,
    }
}

#[cfg(test)]
#[path = "asset_changes_tests.rs"]
mod tests;
