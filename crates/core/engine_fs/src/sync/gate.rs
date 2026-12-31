//! What the filesystem layer asks before and tells after a write.
//!
//! Outside a session each question is one atomic load.

use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use super::rules::Rules;
use crate::sync_status::store;

/// A participant tried to change the project before their copy was synced, or
/// while the host lets them only look.
#[derive(Debug)]
pub struct EditLocked {
    pub path: PathBuf,
    view_only: bool,
}

impl std::fmt::Display for EditLocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let why = if self.view_only {
            ": the host lets you look at this project, but not change it"
        } else {
            " until the session has finished syncing"
        };
        write!(f, "'{}' cannot be changed{why}", self.path.display())
    }
}

impl std::error::Error for EditLocked {}

/// Whether a write was refused because this copy may not be changed now.
pub fn is_edit_locked(error: &anyhow::Error) -> bool {
    error.chain().any(|e| e.is::<EditLocked>())
}

/// `path` without `.` and `..`, absolute.
fn lexical(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// The project-relative form of `path` if the session shares it.
pub(crate) fn shared(path: &Path) -> Option<String> {
    static RULES: OnceLock<Rules> = OnceLock::new();
    if !store().is_active() {
        return None;
    }
    let relative = store().relative(&lexical(path))?;
    let ignored = !relative.is_empty()
        && RULES
            .get_or_init(|| Rules::new(""))
            .ignored(&relative, false);
    (!ignored).then_some(relative)
}

/// Refuse a change to a shared path while this copy may not be edited.
pub(crate) fn check(path: &Path) -> anyhow::Result<()> {
    if !store().may_edit() && shared(path).is_some() {
        return Err(EditLocked {
            path: path.to_path_buf(),
            view_only: store().is_synced() && store().is_view_only(),
        }
        .into());
    }
    Ok(())
}

/// For a writer that cannot go through [`crate::virtual_fs`] (a database
/// file): `write` runs only if the session allows changing `path`, and a change
/// is reported so it reaches the others.
pub fn external_write<T>(
    path: &Path,
    write: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    check(path)?;
    let out = write()?;
    written(path);
    Ok(out)
}

/// `path` was changed.
pub(crate) fn written(path: &Path) {
    if let Some(relative) = shared(path) {
        store().note_write(&relative);
    }
}
