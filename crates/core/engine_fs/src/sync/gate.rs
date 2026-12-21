//! What the filesystem layer asks before and tells after a write.
//!
//! Outside a session each question is one atomic load.

use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use super::rules::Rules;
use crate::sync_status::store;

/// A participant tried to change the project before their copy was synced.
#[derive(Debug)]
pub struct EditLocked {
    pub path: PathBuf,
}

impl std::fmt::Display for EditLocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "'{}' cannot be changed until the session has finished syncing",
            self.path.display()
        )
    }
}

impl std::error::Error for EditLocked {}

/// Whether a write was refused because the copy is not synced yet.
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

/// Refuse a change to a shared path while this copy is not synced.
pub(crate) fn check(path: &Path) -> anyhow::Result<()> {
    if !store().may_edit() && shared(path).is_some() {
        return Err(EditLocked {
            path: path.to_path_buf(),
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
