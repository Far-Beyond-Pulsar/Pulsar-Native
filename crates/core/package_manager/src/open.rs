//! What opening a project needs. Nothing here uses the network. `cache` is the
//! download cache ([`crate::user_cache_dir`]); what this machine verified is
//! recorded beside it.

use std::path::{Path, PathBuf};

use engine_fs::virtual_fs::{self, PackageMount};

use crate::lock::Lock;
use crate::manifest::{Manifest, MANIFEST_FILE};
use crate::plan::agreement;
use crate::project::Files;
use crate::snapshot::join;
use crate::store::{self, Lease};
use crate::trust;
use crate::{Error, Result};

/// A locked package whose files are here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub id: String,
    pub name: String,
    pub version: String,
    /// Its folder in the store.
    pub folder: PathBuf,
    /// What is shown at `plugins/<id>/`.
    pub content: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    NoPackages,
    Ready,
    /// These are locked and not here, or their folders are not ones this
    /// machine verified: they wait for a restore.
    Missing(Vec<String>),
    /// The two files disagree (a pull, a branch switch, an edit).
    Changed(String),
}

pub fn status(cache: &Path, project: &Path) -> Result<Status> {
    // A project from before `Pulsar.toml` has no packages.
    if !virtual_fs::is_file(&project.join(pulsar_plugins::PROJECT_FILE)) {
        return Ok(Status::NoPackages);
    }
    let files = Files::read(project)?;
    let entries = files.entries()?;
    if entries.is_empty() && files.lock.is_none() {
        return Ok(Status::NoPackages);
    }
    let lock = match files.lock.as_deref().map(Lock::parse).transpose() {
        Ok(lock) => lock.unwrap_or_else(|| Lock::new(Vec::new())),
        Err(error) => return Ok(Status::Changed(error.to_string())),
    };
    if let Err(why) = agreement(&entries, &lock) {
        return Ok(Status::Changed(why));
    }
    let missing: Vec<String> = lock
        .packages
        .iter()
        .filter(|p| {
            let folder = store::root(project).join(p.folder_name());
            !trust::is_trusted(cache, &folder, &p.sha256)
        })
        .map(|p| p.id.clone())
        .collect();
    Ok(if missing.is_empty() {
        Status::Ready
    } else {
        Status::Missing(missing)
    })
}

/// The locked packages whose files are here and were verified on this machine.
/// One that is not is left out: it never stops a project from opening.
pub fn installed(cache: &Path, project: &Path) -> Result<Vec<Installed>> {
    store::check_no_links(project)?;
    let lock = Files::read(project)?.lock_or_empty();
    Ok(lock
        .packages
        .iter()
        .filter_map(|package| {
            let folder = store::root(project).join(package.folder_name());
            if !trust::is_trusted(cache, &folder, &package.sha256) {
                return None;
            }
            let manifest = virtual_fs::read_to_string(&folder.join(MANIFEST_FILE)).ok()?;
            let manifest = Manifest::parse(&manifest).ok()?;
            let content = join(&folder, &manifest.content);
            (manifest.id == package.id && virtual_fs::is_dir(&content)).then(|| Installed {
                id: manifest.id,
                name: manifest.name,
                version: package.version.clone(),
                folder,
                content,
            })
        })
        .collect())
}

/// Show the installed packages at `plugins/<id>/`. Keep the lease for as long
/// as they are shown.
pub fn mount_installed(cache: &Path, project: &Path) -> Result<Lease> {
    let installed = installed(cache, project)?;
    let folders: Vec<String> = installed
        .iter()
        .filter_map(|p| p.folder.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    let lease = Lease::take(project, &folders)?;
    let mounts: Vec<PackageMount> = installed
        .into_iter()
        .map(|p| PackageMount {
            id: p.id,
            dir: p.content,
        })
        .collect();
    virtual_fs::set_package_mounts(project, &mounts).map_err(|e| Error::Refused(e.to_string()))?;
    Ok(lease)
}
