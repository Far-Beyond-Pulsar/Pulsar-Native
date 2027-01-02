//! `WorkspaceEdit`: parsing it and applying it, language-neutral.
//!
//! Rename, code actions, refactors and `workspace/applyEdit` all end in a
//! `WorkspaceEdit`. [`apply_workspace_edit`] plans every step first (`plan`:
//! text edits are computed against the current text of the file, the open
//! buffer when an editor has it, so a bad edit refuses the whole change before
//! anything is written), then commits in order:
//!
//! * a file an editor has open is edited **in the buffer**, as one undo group
//!   per edit step, also after an earlier step renamed it (the editor
//!   implements [`BufferEdits`]);
//! * any other file is read and written through the filesystem library;
//! * create, rename and delete operations go through it too, and the editor is
//!   told of each rename and delete ([`BufferEdits::renamed`],
//!   [`BufferEdits::deleted`]). A rename that would replace an open file with
//!   unsaved changes, or a create that would empty an open file, is refused.

mod plan;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_fs::virtual_fs;
use gpui::{App, Global};
use serde_json::Value;

use crate::error::{EditError, FileAction};
use crate::path_utils::{path_key, uri_to_path};
use crate::{LspError, Result};
use plan::Step;

/// One text edit: zero-based line, UTF-16 column (LSP positions).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspTextEdit {
    pub start: (u32, u32),
    pub end: (u32, u32),
    pub new_text: String,
}

impl LspTextEdit {
    fn parse(value: &Value) -> Option<Self> {
        let range = value.get("range")?;
        let position = |value: &Value| -> Option<(u32, u32)> {
            Some((
                value.get("line")?.as_u64()? as u32,
                value.get("character")?.as_u64()? as u32,
            ))
        };
        Some(Self {
            start: position(range.get("start")?)?,
            end: position(range.get("end")?)?,
            new_text: value.get("newText")?.as_str()?.to_owned(),
        })
    }
}

/// One step of a `WorkspaceEdit`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileChange {
    Edit {
        path: PathBuf,
        edits: Vec<LspTextEdit>,
    },
    Create {
        path: PathBuf,
        overwrite: bool,
        ignore_if_exists: bool,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
        overwrite: bool,
        ignore_if_exists: bool,
    },
    Delete {
        path: PathBuf,
        ignore_if_not_exists: bool,
    },
}

/// A `WorkspaceEdit` as ordered steps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceEdit {
    pub changes: Vec<FileChange>,
}

impl WorkspaceEdit {
    /// Parse the LSP value: `documentChanges` (text-document edits and
    /// resource operations, in order) when present, else `changes`.
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut changes = Vec::new();
        let option = |op: &Value, name: &str| {
            op.get("options")
                .and_then(|options| options.get(name))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        };
        if let Some(document_changes) = value.get("documentChanges").and_then(Value::as_array) {
            for change in document_changes {
                match change.get("kind").and_then(Value::as_str) {
                    Some("create") => changes.push(FileChange::Create {
                        path: uri_of(change, "uri")?,
                        overwrite: option(change, "overwrite"),
                        ignore_if_exists: option(change, "ignoreIfExists"),
                    }),
                    Some("rename") => changes.push(FileChange::Rename {
                        from: uri_of(change, "oldUri")?,
                        to: uri_of(change, "newUri")?,
                        overwrite: option(change, "overwrite"),
                        ignore_if_exists: option(change, "ignoreIfExists"),
                    }),
                    Some("delete") => changes.push(FileChange::Delete {
                        path: uri_of(change, "uri")?,
                        ignore_if_not_exists: option(change, "ignoreIfNotExists"),
                    }),
                    Some(other) => {
                        return Err(EditError::UnknownOperation {
                            operation: other.to_owned(),
                        }
                        .into())
                    }
                    None => {
                        let uri = change
                            .get("textDocument")
                            .and_then(|document| document.get("uri"))
                            .and_then(Value::as_str)
                            .ok_or(EditError::MissingField {
                                field: "textDocument.uri",
                            })?;
                        changes.push(FileChange::Edit {
                            path: uri_to_path(uri),
                            edits: parse_edits(change.get("edits"))?,
                        });
                    }
                }
            }
        } else if let Some(map) = value.get("changes").and_then(Value::as_object) {
            for (uri, edits) in map {
                changes.push(FileChange::Edit {
                    path: uri_to_path(uri),
                    edits: parse_edits(Some(edits))?,
                });
            }
        }
        Ok(Self { changes })
    }

    /// The files this edit touches, once each.
    pub fn files(&self) -> Vec<PathBuf> {
        let mut seen = std::collections::HashSet::new();
        let mut files = Vec::new();
        for change in &self.changes {
            let paths: Vec<&PathBuf> = match change {
                FileChange::Edit { path, .. }
                | FileChange::Create { path, .. }
                | FileChange::Delete { path, .. } => vec![path],
                FileChange::Rename { from, to, .. } => vec![from, to],
            };
            for path in paths {
                if seen.insert(path_key(path)) {
                    files.push(path.clone());
                }
            }
        }
        files
    }
}

fn uri_of(change: &Value, field: &'static str) -> Result<PathBuf> {
    change
        .get(field)
        .and_then(Value::as_str)
        .map(uri_to_path)
        .ok_or_else(|| EditError::MissingField { field }.into())
}

fn parse_edits(value: Option<&Value>) -> Result<Vec<LspTextEdit>> {
    value
        .and_then(Value::as_array)
        .ok_or(EditError::EditsNotList)?
        .iter()
        .map(|edit| {
            LspTextEdit::parse(edit).ok_or_else(|| {
                EditError::MalformedEdit {
                    edit: edit.to_string(),
                }
                .into()
            })
        })
        .collect()
}

/// Byte offset of `(line, utf16 column)` in `text`, or an error when the
/// position is outside it. A column past the end of its line clamps to the
/// line's end, as the protocol asks of servers' stale positions.
fn offset_of(
    text: &str,
    line_starts: &[usize],
    (line, column): (u32, u32),
) -> std::result::Result<usize, EditError> {
    let line = line as usize;
    let Some(&start) = line_starts.get(line) else {
        // The position just past the last line terminator is a (virtual)
        // empty line; anything further is out of range.
        return if line == line_starts.len() {
            Ok(text.len())
        } else {
            Err(EditError::LineOutOfRange { line: line as u32 })
        };
    };
    let end = line_starts.get(line + 1).copied().unwrap_or(text.len());
    let content = &text[start..end];
    let mut remaining = column as usize;
    let mut offset = 0;
    for ch in content.chars() {
        if ch == '\n' || ch == '\r' {
            break;
        }
        let units = ch.len_utf16();
        if remaining < units {
            break;
        }
        remaining -= units;
        offset += ch.len_utf8();
    }
    Ok(start + offset)
}

fn line_starts(text: &str) -> Vec<usize> {
    let bytes = text.as_bytes();
    let mut starts = vec![0];
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => starts.push(i + 1),
            b'\r' => {
                if bytes.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
                starts.push(i + 1);
            }
            _ => {}
        }
        i += 1;
    }
    starts
}

/// `text` with `edits` applied. Edits are against the original text, must
/// not overlap, and inserts at one position keep their order.
pub fn apply_text_edits(text: &str, edits: &[LspTextEdit]) -> Result<String> {
    let starts = line_starts(text);
    let mut resolved: Vec<(usize, usize, &str)> = Vec::with_capacity(edits.len());
    for edit in edits {
        let start = offset_of(text, &starts, edit.start)?;
        let end = offset_of(text, &starts, edit.end)?;
        if end < start {
            return Err(EditError::ReversedRange {
                start: edit.start,
                end: edit.end,
            }
            .into());
        }
        resolved.push((start, end, edit.new_text.as_str()));
    }
    // Stable: inserts at the same position stay in array order.
    resolved.sort_by_key(|(start, _, _)| *start);
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, end, new_text) in resolved {
        if start < at {
            return Err(EditError::Overlap.into());
        }
        out.push_str(&text[at..start]);
        out.push_str(new_text);
        at = end;
    }
    out.push_str(&text[at..]);
    Ok(out)
}

/// The editor's side: the buffers it has open. `C` is whatever context the
/// host passes (GPUI's `App`).
///
/// Paths are spelled as the edit spells them: compare them by [`path_key`]. A
/// folder's may end with a slash.
pub trait BufferEdits<C> {
    /// The text of `path` when an editor has it open.
    fn text(&self, path: &Path, cx: &mut C) -> Option<String>;
    /// A file an editor has open that is `path` or, when that is a folder, in
    /// it. A host that does not implement this answers for `path` itself only.
    fn open_in(&self, path: &Path, cx: &mut C) -> Option<PathBuf> {
        self.text(path, cx).map(|_| path.to_path_buf())
    }
    /// Apply `edits` to the open buffer of `path` as one undo group.
    fn apply(&self, path: &Path, edits: &[LspTextEdit], cx: &mut C) -> Result<(), String>;
    /// `from` is now `to` on disk. For a folder these are the folder's paths,
    /// and every file under it moved along. A buffer that follows is found by
    /// its new name from here on: later steps of the same edit ask for it.
    fn renamed(&self, _from: &Path, _to: &Path, _cx: &mut C) {}
    /// `path`, a file or a folder with all that was in it, is gone from disk:
    /// deleted, or about to be replaced by a rename onto it.
    /// A buffer that closes is no longer found by that name when this returns:
    /// the file renamed onto it is told of next.
    fn deleted(&self, _path: &Path, _cx: &mut C) {}
}

/// The files a plan changes, for the caller's report.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Applied {
    pub edited_buffers: Vec<PathBuf>,
    pub written_files: Vec<PathBuf>,
    pub resource_operations: usize,
}

/// Apply `edit`. Every step is planned (and so validated) before the first
/// is committed.
pub fn apply_workspace_edit<C>(
    edit: &WorkspaceEdit,
    buffers: Option<&dyn BufferEdits<C>>,
    cx: &mut C,
) -> Result<Applied> {
    let mut applied = Applied::default();
    for step in plan::plan(edit, buffers, cx)? {
        commit(step, buffers, cx, &mut applied)?;
    }
    Ok(applied)
}

fn commit<C>(
    step: Step,
    buffers: Option<&dyn BufferEdits<C>>,
    cx: &mut C,
    applied: &mut Applied,
) -> Result<()> {
    match step {
        Step::Buffer { path, edits, text } => {
            // A host that did not follow a rename has no buffer under the new
            // name: the file gets the text the buffer would have.
            let Some(host) = buffers.filter(|host| host.text(&path, cx).is_some()) else {
                return write(path, &text, applied);
            };
            host.apply(&path, &edits, cx).map_err(|message| {
                LspError::from(EditError::Buffer {
                    path: path.clone(),
                    message,
                })
            })?;
            if !applied.edited_buffers.contains(&path) {
                applied.edited_buffers.push(path);
            }
        }
        Step::Write { path, text } => write(path, &text, applied)?,
        Step::Create { path } => {
            create_parent(&path)?;
            virtual_fs::write_file_atomically(&path, b"")
                .map_err(|source| LspError::file(FileAction::Create, &path, source))?;
            applied.resource_operations += 1;
        }
        Step::Rename { from, to, replace } => {
            if replace {
                virtual_fs::delete_path(&to)
                    .map_err(|source| LspError::file(FileAction::Replace, &to, source))?;
                if let Some(host) = buffers {
                    host.deleted(&to, cx);
                }
            }
            create_parent(&to)?;
            virtual_fs::rename(&from, &to)
                .map_err(|source| LspError::file(FileAction::Rename, &from, source))?;
            if let Some(host) = buffers {
                host.renamed(&from, &to, cx);
            }
            applied.resource_operations += 1;
        }
        Step::Delete { path } => {
            virtual_fs::delete_path(&path)
                .map_err(|source| LspError::file(FileAction::Delete, &path, source))?;
            if let Some(host) = buffers {
                host.deleted(&path, cx);
            }
            applied.resource_operations += 1;
        }
    }
    Ok(())
}

fn write(path: PathBuf, text: &str, applied: &mut Applied) -> Result<()> {
    virtual_fs::write_file_atomically(&path, text.as_bytes())
        .map_err(|source| LspError::file(FileAction::Write, &path, source))?;
    if !applied.written_files.contains(&path) {
        applied.written_files.push(path);
    }
    Ok(())
}

fn create_parent(path: &Path) -> Result<()> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    virtual_fs::create_dir_all(parent)
        .map_err(|source| LspError::file(FileAction::Create, parent, source))
}

/// The editor's buffers as a GPUI global, set by whoever owns the editors
/// (the code editor). Without one, edits go to disk.
#[derive(Clone)]
pub struct EditHost(pub Arc<dyn BufferEdits<App>>);

impl Global for EditHost {}

/// Apply `edit` against the editor buffers registered as the [`EditHost`].
pub fn apply_workspace_edit_in_app(edit: &WorkspaceEdit, cx: &mut App) -> Result<Applied> {
    let host = cx.try_global::<EditHost>().map(|host| host.0.clone());
    apply_workspace_edit(edit, host.as_deref(), cx)
}
