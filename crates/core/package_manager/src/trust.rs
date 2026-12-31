//! Which folders of a store this machine wrote or verified itself.
//!
//! A cloned project can bring its own `.pulsar/packages` folder, and its own
//! `Pulsar.lock` with a hash that fits it, so the two prove nothing together.
//! A folder is shown only when a record **outside the project** says that
//! this machine checked it against git, and nothing in it was written since.
//! The record names the repository and the commit too: a lock that says the
//! same files are from another place is not believed, since that is what a
//! person is shown when they decide about a package's code.
//! Checking that reads names, sizes and times, not the files.

use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;
use sha2::{Digest, Sha256};

use crate::content::Limits;
use crate::id::GitHubRepo;
use crate::lock::LockedPackage;
use crate::project::disk_error;
use crate::snapshot::hex;
use crate::{store, Result};

/// Beside the download cache, below the per-user app data.
const RECORDS: &str = "package_records";

/// The record of one folder, named by where the folder is: the same files at
/// another path are another folder.
fn record_path(cache: &Path, folder: &Path) -> Option<PathBuf> {
    if virtual_fs::is_symlink(folder).unwrap_or(true) {
        return None;
    }
    let real = virtual_fs::canonicalize(folder).ok()?;
    let name = hex(Sha256::digest(real.to_string_lossy().as_bytes()).as_slice());
    Some(cache.with_file_name(RECORDS).join(name))
}

/// Where `package` says its files are from, the hash of them, and that of the
/// names, sizes and times they have now in `folder`.
fn state(folder: &Path, package: &LockedPackage) -> Option<String> {
    let repository = GitHubRepo::parse(&package.github).ok()?;
    let mut files = store::files(folder, Limits::default().files).ok()?;
    files.sort();
    let mut hasher = Sha256::new();
    for (name, size, modified) in files {
        hasher.update(name.as_bytes());
        hasher.update([0]);
        hasher.update(size.to_le_bytes());
        hasher.update(modified?.to_le_bytes());
    }
    Some(format!(
        "{}\n{}\n{} {} {}\n",
        package.sha256,
        hex(hasher.finalize().as_slice()),
        repository.to_string().to_ascii_lowercase(),
        package.commit,
        package.folder.as_deref().unwrap_or_default()
    ))
}

/// Whether this machine found the files of `folder` to be the ones `package`
/// names, from where it says, and they are still the files it looked at.
pub(crate) fn is_trusted(cache: &Path, folder: &Path, package: &LockedPackage) -> bool {
    record_path(cache, folder)
        .and_then(|record| virtual_fs::read_to_string(&record).ok())
        .is_some_and(|recorded| state(folder, package).is_some_and(|now| now == recorded))
}

/// Only call for a folder whose files were just compared with git's.
pub(crate) fn record(cache: &Path, folder: &Path, package: &LockedPackage) -> Result<()> {
    let (Some(path), Some(state)) = (record_path(cache, folder), state(folder, package)) else {
        return Err(disk_error(folder, "cannot be looked at"));
    };
    virtual_fs::write_file_atomically(&path, state.as_bytes()).map_err(|e| disk_error(&path, e))
}
