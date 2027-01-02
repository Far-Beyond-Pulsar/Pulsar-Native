//! The planning half of applying a `WorkspaceEdit`: every step is checked
//! against the files as the steps before it leave them, and nothing is
//! written. Nothing has moved yet while a plan is made, so a path the edit
//! names is first traced back to where that file is now ([`Planner::trace`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;

use super::{apply_text_edits, BufferEdits, FileChange, LspTextEdit, WorkspaceEdit};
use crate::error::{EditError, FileAction};
use crate::path_utils::path_key;
use crate::{LspError, Result};

/// One step to commit. Paths are the names the files have once the steps
/// before it are done.
pub(super) enum Step {
    /// Edit an open buffer. `text` is what it holds afterwards.
    Buffer {
        path: PathBuf,
        edits: Vec<LspTextEdit>,
        text: String,
    },
    Write {
        path: PathBuf,
        text: String,
    },
    Create {
        path: PathBuf,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
        /// Something else is at `to` and goes first.
        replace: bool,
    },
    Delete {
        path: PathBuf,
    },
}

/// Plan `edit`, or say why it cannot be applied as a whole.
pub(super) fn plan<C>(
    edit: &WorkspaceEdit,
    buffers: Option<&dyn BufferEdits<C>>,
    cx: &mut C,
) -> Result<Vec<Step>> {
    let mut planner = Planner {
        buffers,
        cx,
        texts: HashMap::new(),
        moves: Vec::new(),
        steps: Vec::new(),
    };
    for change in &edit.changes {
        match change {
            FileChange::Edit { path, edits } => planner.edit(path, edits)?,
            FileChange::Create {
                path,
                overwrite,
                ignore_if_exists,
            } => planner.create(path, *overwrite, *ignore_if_exists)?,
            FileChange::Rename {
                from,
                to,
                overwrite,
                ignore_if_exists,
            } => planner.rename(from, to, *overwrite, *ignore_if_exists)?,
            FileChange::Delete {
                path,
                ignore_if_not_exists,
            } => planner.delete(path, *ignore_if_not_exists)?,
        }
    }
    Ok(planner.steps)
}

/// The text a file holds after the steps planned so far.
#[derive(Clone)]
struct Staged {
    text: String,
    /// It is an open buffer's, so edits go there and not to disk.
    in_buffer: bool,
}

/// What a planned step does to the names of files. A folder's entry stands
/// for everything under it.
enum Move {
    Created(PathBuf),
    Renamed { from: PathBuf, to: PathBuf },
    Deleted(PathBuf),
}

/// Where a path of the plan comes from.
struct Trace {
    /// Where the file is until the plan is committed. `None` when the plan
    /// creates it, deletes it or moves it away.
    origin: Option<PathBuf>,
    /// The plan puts a file at the path or below it, so it will exist.
    made: bool,
}

struct Planner<'a, C> {
    buffers: Option<&'a dyn BufferEdits<C>>,
    cx: &'a mut C,
    /// The files with a planned text, by the [`file_key`] they have by now.
    texts: HashMap<String, Staged>,
    /// In the order they will happen.
    moves: Vec<Move>,
    steps: Vec<Step>,
}

impl<C> Planner<'_, C> {
    fn edit(&mut self, path: &Path, edits: &[LspTextEdit]) -> Result<()> {
        let staged = self.staged(path)?;
        let text = apply_text_edits(&staged.text, edits)?;
        self.texts.insert(
            file_key(path),
            Staged {
                text: text.clone(),
                in_buffer: staged.in_buffer,
            },
        );
        let path = path.to_path_buf();
        self.steps.push(if staged.in_buffer {
            Step::Buffer {
                path,
                edits: edits.to_vec(),
                text,
            }
        } else {
            Step::Write { path, text }
        });
        Ok(())
    }

    fn create(&mut self, path: &Path, overwrite: bool, ignore_if_exists: bool) -> Result<()> {
        if self.exists(path) {
            if !overwrite {
                return if ignore_if_exists {
                    Ok(())
                } else {
                    Err(EditError::AlreadyExists {
                        path: path.to_path_buf(),
                    }
                    .into())
                };
            }
            // Emptying the file on disk would leave the editor showing, and
            // later saving, the old text.
            if self.open_text(path).is_some() {
                return Err(EditError::OpenWouldBeEmptied {
                    path: path.to_path_buf(),
                }
                .into());
            }
        }
        self.texts.insert(
            file_key(path),
            Staged {
                text: String::new(),
                in_buffer: false,
            },
        );
        self.moves.push(Move::Created(path.to_path_buf()));
        self.steps.push(Step::Create {
            path: path.to_path_buf(),
        });
        Ok(())
    }

    fn rename(
        &mut self,
        from: &Path,
        to: &Path,
        overwrite: bool,
        ignore_if_exists: bool,
    ) -> Result<()> {
        // Another spelling of the file's own name is not a file in the way.
        let replace = !self.same_file(from, to) && self.exists(to);
        if replace && !overwrite {
            return if ignore_if_exists {
                Ok(())
            } else {
                Err(EditError::AlreadyExists {
                    path: to.to_path_buf(),
                }
                .into())
            };
        }
        if !self.exists(from) {
            return Err(EditError::DoesNotExist {
                path: from.to_path_buf(),
            }
            .into());
        }
        if from == to {
            return Ok(());
        }
        let (from_key, to_key) = (file_key(from), file_key(to));
        if from_key != to_key && (is_within(&to_key, &from_key) || is_within(&from_key, &to_key)) {
            return Err(EditError::NestedMove {
                from: from.to_path_buf(),
                to: to.to_path_buf(),
            }
            .into());
        }
        if replace {
            if let Some(unsaved) = self.unsaved(to) {
                return Err(EditError::UnsavedChanges { path: unsaved }.into());
            }
            self.forget(to);
        }
        let texts = std::mem::take(&mut self.texts);
        self.texts = texts
            .into_iter()
            .map(|(key, staged)| match below(&key, &from_key) {
                Some(rest) => (format!("{to_key}{rest}"), staged),
                None => (key, staged),
            })
            .collect();
        self.moves.push(Move::Renamed {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
        });
        self.steps.push(Step::Rename {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
            replace,
        });
        Ok(())
    }

    fn delete(&mut self, path: &Path, ignore_if_not_exists: bool) -> Result<()> {
        if !self.exists(path) {
            return if ignore_if_not_exists {
                Ok(())
            } else {
                Err(EditError::DoesNotExist {
                    path: path.to_path_buf(),
                }
                .into())
            };
        }
        self.forget(path);
        self.steps.push(Step::Delete {
            path: path.to_path_buf(),
        });
        Ok(())
    }

    /// `path` and everything under it is gone from here on.
    fn forget(&mut self, path: &Path) {
        let gone = file_key(path);
        self.texts.retain(|key, _| !is_within(key, &gone));
        self.moves.push(Move::Deleted(path.to_path_buf()));
    }

    /// Follow `path`, a name after the steps planned so far, back through
    /// them to the name the file has now.
    fn trace(&self, path: &Path) -> Trace {
        let mut at = path.to_path_buf();
        let mut made = false;
        for step in self.moves.iter().rev() {
            let key = file_key(&at);
            match step {
                Move::Created(file) => {
                    let file = file_key(file);
                    made |= is_within(&file, &key);
                    if file == key {
                        return Trace { origin: None, made };
                    }
                }
                Move::Renamed { from, to } => {
                    let to_key = file_key(to);
                    made |= is_within(&to_key, &key);
                    if is_within(&key, &to_key) {
                        at = rebase(&at, to, from);
                    } else if is_within(&key, &file_key(from)) {
                        return Trace { origin: None, made };
                    }
                }
                Move::Deleted(gone) => {
                    if is_within(&key, &file_key(gone)) {
                        return Trace { origin: None, made };
                    }
                }
            }
        }
        Trace {
            origin: Some(at),
            made,
        }
    }

    fn exists(&self, path: &Path) -> bool {
        let trace = self.trace(path);
        trace.made
            || trace
                .origin
                .is_some_and(|origin| virtual_fs::exists(&origin).unwrap_or(false))
    }

    /// Whether `from` and `to` are two spellings of one file: always when they
    /// share a key, and on a disk that ignores case where the key does not
    /// (macOS) when both lead to the same place.
    fn same_file(&self, from: &Path, to: &Path) -> bool {
        if file_key(from) == file_key(to) {
            return true;
        }
        let folded = |path: &Path| path.to_string_lossy().to_lowercase();
        if folded(from) != folded(to) {
            return false;
        }
        let place = |path: &Path| virtual_fs::canonicalize(&self.trace(path).origin?).ok();
        place(from).is_some_and(|from| Some(from) == place(to))
    }

    /// The text of `path` when an editor has it open, with the edits planned
    /// for it.
    fn open_text(&mut self, path: &Path) -> Option<String> {
        if let Some(staged) = self.texts.get(&file_key(path)) {
            return staged.in_buffer.then(|| staged.text.clone());
        }
        let origin = self.trace(path).origin?;
        self.buffers?.text(&origin, self.cx)
    }

    /// The text of `path` that the next edit applies to.
    fn staged(&mut self, path: &Path) -> Result<Staged> {
        if let Some(staged) = self.texts.get(&file_key(path)) {
            return Ok(staged.clone());
        }
        if let Some(text) = self.open_text(path) {
            return Ok(Staged {
                text,
                in_buffer: true,
            });
        }
        let origin = self.trace(path).origin.ok_or_else(|| {
            LspError::from(EditError::DeletedOrMoved {
                path: path.to_path_buf(),
            })
        })?;
        let text = virtual_fs::read_to_string(&origin)
            .map_err(|source| LspError::file(FileAction::Read, path, source))?;
        Ok(Staged {
            text,
            in_buffer: false,
        })
    }

    /// The first file at or under `path` that an editor holds with a text
    /// other than the one on disk.
    fn unsaved(&mut self, path: &Path) -> Option<PathBuf> {
        let origin = self.trace(path).origin?;
        if virtual_fs::is_dir(&origin) {
            let entries = virtual_fs::list_dir(&origin).unwrap_or_default();
            return entries
                .into_iter()
                .find_map(|entry| self.unsaved(&path.join(entry.name)));
        }
        let text = self.open_text(path)?;
        let saved = virtual_fs::read_to_string(&origin).ok();
        (saved.as_deref() != Some(text.as_str())).then(|| path.to_path_buf())
    }
}

/// [`path_key`], the same with and without a trailing slash (a folder's URI
/// may have one).
fn file_key(path: &Path) -> String {
    path_key(path).trim_end_matches('/').to_string()
}

/// What follows `folder` in `key`: empty for the folder itself, `/...` for
/// what is under it, `None` for anything else.
fn below<'k>(key: &'k str, folder: &str) -> Option<&'k str> {
    key.strip_prefix(folder)
        .filter(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn is_within(key: &str, folder: &str) -> bool {
    below(key, folder).is_some()
}

/// `path`, which is at or under `old`, moved to the same place under `new`.
/// By components: the spelling of `old` in `path` may differ in case.
fn rebase(path: &Path, old: &Path, new: &Path) -> PathBuf {
    let mut moved = new.to_path_buf();
    moved.extend(path.components().skip(old.components().count()));
    moved
}
