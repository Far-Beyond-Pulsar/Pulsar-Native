//! The file of a level in one file that is open in the editor: what it held when the editor
//! last read or wrote it, so that a save writes over nothing another program put there.
//!
//! Kept beside the world the level is open in, as `split_files` keeps those of a split level.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use level_files::{FileVersion, SavedOneFile};
use pulsar_scenedb::World;

/// Why a level is not saved over its file.
pub(crate) const CHANGED_BY_OTHERS: &str =
    "Another program or window changed the level's file. The Problems panel lets you choose \
     between the two, and Save As under another name keeps both.";

#[derive(Default)]
struct Open(Mutex<Handle>);

/// The file of one level, from when it opens until another one does. A save that began before
/// that still has its own level's.
pub(crate) type Handle = Arc<Mutex<Known>>;

#[derive(Debug, Default)]
pub(crate) struct Known {
    path: PathBuf,
    /// `None` when nothing is known of it: a save does not compare.
    version: Option<FileVersion>,
}

fn lock(file: &Handle) -> MutexGuard<'_, Known> {
    file.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `world` has the level `path` now, whose file held `version`.
pub(super) fn opened(world: &World, path: &Path, version: Option<FileVersion>) {
    let known = Known {
        path: path.to_owned(),
        version,
    };
    let open = world.extension::<Open>();
    *open.0.lock().unwrap_or_else(PoisonError::into_inner) = Arc::new(Mutex::new(known));
}

/// The file of the level open in `world`.
pub(crate) fn of(world: &World) -> Handle {
    let open = world.extension::<Open>();
    let file = open.0.lock().unwrap_or_else(PoisonError::into_inner);
    file.clone()
}

/// What is known of `path`; `None` when that is not the open level's file.
pub(crate) fn known(file: &Handle, path: &Path) -> Option<FileVersion> {
    let known = lock(file);
    known.version.clone().filter(|_| known.path == path)
}

/// The file at `path` is `version` now, for who saves the level there.
fn know(file: &Handle, path: &Path, version: FileVersion) {
    *lock(file) = Known {
        path: path.to_owned(),
        version: Some(version),
    };
}

/// Write `text` to `path`. `in_place`: it is the level's own file, and is not written over when
/// it was split or changed meanwhile. `file` is `None` for a copy.
pub(super) fn save(
    file: Option<&Handle>,
    path: &Path,
    text: &[u8],
    in_place: bool,
) -> Result<(), String> {
    let failed = |error| format!("Failed to write {}: {error:#}", path.display());
    let version = if in_place {
        let known = file.and_then(|file| known(file, path));
        match level_files::save_one_file(path, text, known.as_ref()).map_err(failed)? {
            SavedOneFile::Saved(version) => version,
            SavedOneFile::Split => return Err(super::level_io::SPLIT_BY_OTHERS.into()),
            SavedOneFile::Changed(_) => return Err(CHANGED_BY_OTHERS.into()),
        }
    } else {
        level_files::write_one_file(path, text).map_err(failed)?
    };
    if let Some(file) = file {
        know(file, path, version);
    }
    Ok(())
}

/// Whether another program changed the file `path` of the open level. Reads it. A file that is
/// gone is no change: the next save writes it again.
pub(crate) fn is_changed(file: &Handle, path: &Path) -> Result<bool, String> {
    let Some(known) = known(file, path) else {
        return Ok(false);
    };
    let now = level_files::file_version(path)
        .map_err(|error| format!("Failed to read the level's file: {error:#}"))?;
    Ok(now.is_some_and(|now| now != known))
}

/// Have the next save write over what the file `path` holds now. A later change is asked about
/// again.
pub(crate) fn keep_editors(file: &Handle, path: &Path) -> Result<(), String> {
    let now = level_files::file_version(path)
        .map_err(|error| format!("Failed to read the level's file: {error:#}"))?;
    // Not while nothing is known of it: it is another level's by now.
    if let Some(now) = now.filter(|_| known(file, path).is_some()) {
        know(file, path, now);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder where the file goes: the write fails as the file is put in place.
    #[test]
    fn a_write_that_fails_says_which_file_and_why() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("taken.level");
        std::fs::create_dir(&path).unwrap();
        let error = save(None, &path, b"{}", false).unwrap_err();
        assert!(error.contains("taken.level"), "{error}");
        assert!(error.contains("os error"), "{error}");
    }
}
