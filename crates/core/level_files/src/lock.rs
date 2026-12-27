//! One writer at a time for the objects folder of a level, among the threads of
//! this process and the other windows of this machine.
//!
//! The lock files are in the folder for temporary files, not beside the level,
//! where version control would see them. There is a fixed number of them, all
//! empty: two levels that share one only wait for each other. Windows with another
//! folder for temporary files (another user's, a sandbox's) and other machines are
//! not waited for.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::Result;
use engine_fs::providers::{try_lock_file, FsProvider as _, LocalFsProvider};
use engine_fs::virtual_fs;

/// How many lock files there are. A window rarely writes more than one level at a
/// time, so few of them meet. A guess.
const SLOTS: usize = 64;
/// How long another window may write before this one gives up: longer than a save
/// of 200,000 files, which takes minutes. Without an end, a window that hangs
/// would keep the level shut. A guess.
const PATIENCE: Duration = Duration::from_secs(600);
/// Between two looks at another window's lock: there is nothing to wait on.
const PAUSE: Duration = Duration::from_millis(20);

static HERE: [Mutex<()>; SLOTS] = [const { Mutex::new(()) }; SLOTS];

/// Nobody else writes the level while this lives.
pub(crate) struct Held {
    // Dropped in this order: a thread that waits here finds the file free.
    _others: Option<File>,
    _here: MutexGuard<'static, ()>,
}

/// Wait until nobody writes the level whose objects are in `folder`. An error
/// when another window does not come to an end.
///
/// Not from one of rayon's threads: who holds the lock needs them. Nor by who
/// holds one already.
pub(crate) fn hold(folder: &Path) -> Result<Held> {
    let slot = slot_of(folder);
    let here = HERE[slot].lock().unwrap_or_else(PoisonError::into_inner);
    Ok(Held {
        _others: hold_file(folder, &file_of(slot))?,
        _here: here,
    })
}

/// `None` where files cannot be locked: only this process waits then.
fn hold_file(folder: &Path, file: &Path) -> Result<Option<File>> {
    if let Some(parent) = file.parent() {
        // Of this machine, whatever project is open.
        if let Err(error) = LocalFsProvider::new().create_dir_all(parent) {
            tracing::debug!("No folder for the locks of levels: {error:#}");
        }
    }
    let start = Instant::now();
    loop {
        match try_lock_file(file) {
            Ok(Some(file)) => return Ok(Some(file)),
            Ok(None) => anyhow::ensure!(
                start.elapsed() < PATIENCE,
                "another window is still writing {}",
                folder.display()
            ),
            Err(error) => {
                tracing::warn!("Other windows are not kept from writing the level: {error}");
                return Ok(None);
            }
        }
        std::thread::sleep(PAUSE);
    }
}

fn slot_of(folder: &Path) -> usize {
    // However the way to it is written, it is one folder. It may not be there
    // yet, but what it is in is.
    let real = folder
        .parent()
        .and_then(|it| virtual_fs::canonicalize(it).ok());
    let real = real.zip(folder.file_name());
    let real = real.map_or_else(|| folder.to_owned(), |(parent, name)| parent.join(name));
    let name = real.to_string_lossy().to_lowercase();
    usize::from(crate::hash_of(name.as_bytes())[0]) % SLOTS
}

fn file_of(slot: usize) -> PathBuf {
    let folder = std::env::temp_dir().join("pulsar_level_locks");
    folder.join(format!("{slot}.lock"))
}

/// The lock file of the level whose objects are in `folder`, for a test that
/// is another window.
#[cfg(test)]
pub(crate) fn lock_file_of(folder: &Path) -> PathBuf {
    file_of(slot_of(folder))
}
