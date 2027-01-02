//! What opening a project needs. Nothing here uses the network. `cache` is the
//! download cache ([`crate::user_cache_dir`]); what this machine verified is
//! recorded beside it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use engine_fs::virtual_fs::{self, PackageMount};

use package_interface::CodePackage;

use crate::code;
use crate::id::GitHubRepo;
use crate::local;
use crate::lock::{Lock, LOCK_FILE};
use crate::manifest::{Declared, Manifest, Sample, MANIFEST_FILE};
use crate::plan::agreement;
use crate::project::{local_entries, published, Asked, Files};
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
    /// A `path` package: its content can be changed at `plugins/<id>/`.
    pub writable: bool,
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
    let locals = local_entries(&files.descriptor)?;
    if entries.is_empty() && locals.is_empty() && files.lock.is_none() {
        return Ok(Status::NoPackages);
    }
    let lock = match files.lock.as_deref().map(Lock::parse).transpose() {
        Ok(lock) => lock.unwrap_or_else(|| Lock::new(Vec::new())),
        Err(error) => return Ok(Status::Changed(error.to_string())),
    };
    if let Err(why) = agreement(&entries, &locals, &lock) {
        return Ok(Status::Changed(why));
    }
    let missing: Vec<String> = lock
        .packages
        .iter()
        .filter(|p| match &p.path {
            Some(path) => local::read(project, &p.id, path).is_err(),
            None => !trust::is_trusted(cache, &p.dir(project), p),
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
    let files = Files::read(project)?;
    let lock = files.lock_or_empty();
    let listed = local_entries(&files.descriptor)?;
    Ok(lock
        .packages
        .iter()
        .filter_map(|package| {
            let folder = package.dir(project);
            if let Some(path) = &package.path {
                // Only what `Pulsar.toml` itself lists is writable.
                if listed.get(&package.id) != Some(path) {
                    return None;
                }
                let (manifest, content) = local::read(project, &package.id, path).ok()?;
                return virtual_fs::is_dir(&content).then(|| Installed {
                    id: manifest.id,
                    name: manifest.name,
                    version: manifest.version.to_string(),
                    folder,
                    content,
                    writable: true,
                });
            }
            if !trust::is_trusted(cache, &folder, package) {
                return None;
            }
            let manifest = virtual_fs::read_to_string(&folder.join(MANIFEST_FILE)).ok()?;
            let manifest = Manifest::parse_downloaded(&manifest).ok()?;
            // A package of plugins alone shows nothing: its whole folder, code
            // included, is not content.
            if manifest.content.is_empty() {
                return None;
            }
            let content = join(&folder, &manifest.content);
            (manifest.id == package.id && virtual_fs::is_dir(&content)).then(|| Installed {
                id: manifest.id,
                name: manifest.name,
                version: package.version.clone(),
                folder,
                content,
                writable: false,
            })
        })
        .collect())
}

/// The installed packages that have plugins. Nothing of them is run.
pub fn code_packages(cache: &Path, project: &Path) -> Result<Vec<CodePackage>> {
    if !virtual_fs::is_file(&project.join(LOCK_FILE)) {
        return Ok(Vec::new());
    }
    store::check_no_links(project)?;
    let lock = Files::read(project)?.lock_or_empty();
    let mut found = Vec::new();
    for package in lock.packages.iter().filter(|p| p.path.is_none()) {
        let folder = package.dir(project);
        if !trust::is_trusted(cache, &folder, package) {
            continue;
        }
        let Some(declared) = virtual_fs::read_to_string(&folder.join(MANIFEST_FILE))
            .ok()
            .and_then(|text| Declared::parse(&text).ok())
            .filter(|d| d.manifest.id == package.id && !d.plugins.is_empty())
        else {
            continue;
        };
        let files = store::files(&folder, crate::content::Limits::default().files)?;
        let names: BTreeSet<&str> = files.iter().map(|(name, _, _)| name.as_str()).collect();
        let code = code::read(&declared, &names, &mut |name| {
            let path = join(&folder, name);
            virtual_fs::read_file(&path).map_err(|e| crate::project::disk_error(&path, e))
        })?;
        let manifest = &declared.manifest;
        let data = Some(manifest.content.clone())
            .filter(|content| !content.is_empty())
            .into_iter()
            .chain(manifest.samples.iter().map(|sample| sample.path.clone()))
            .collect();
        found.push(CodePackage {
            id: package.id.clone(),
            version: package.version.clone(),
            github: GitHubRepo::parse(&package.github)?.to_string(),
            commit: package.commit.clone(),
            sha256: package.sha256.clone(),
            relative: format!("{}/{}", crate::STORE_DIR, package.folder_name()),
            folder,
            plugins: declared.plugins,
            crates: code.roots.into_iter().collect(),
            locked_crates: package.crates.clone(),
            engine: declared.manifest.engine,
            data,
        });
    }
    Ok(found)
}

/// Show the installed packages at `plugins/<id>/`. Keep the lease for as long
/// as they are shown.
pub fn mount_installed(cache: &Path, project: &Path) -> Result<Lease> {
    let installed = installed(cache, project)?;
    let folders: Vec<String> = installed
        .iter()
        .filter(|p| !p.writable)
        .filter_map(|p| p.folder.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    let lease = Lease::take(project, &folders)?;
    let mounts: Vec<PackageMount> = installed
        .into_iter()
        .map(|p| PackageMount {
            id: p.id,
            dir: p.content,
            writable: p.writable,
        })
        .collect();
    virtual_fs::set_package_mounts(project, &mounts).map_err(|e| Error::Refused(e.to_string()))?;
    Ok(lease)
}

/// Whether what is shown at `plugins/` differs from the packages that are
/// installed: the two files changed under the editor (a pull, a branch
/// switch) and name other versions that are all here already. Blocks.
pub fn shown_is_stale(cache: &Path, project: &Path) -> Result<bool> {
    if virtual_fs::is_remote() || !virtual_fs::is_file(&project.join(pulsar_plugins::PROJECT_FILE))
    {
        return Ok(false);
    }
    let installed = installed(cache, project)?;
    let shown = virtual_fs::package_mounts(project);
    Ok(installed.len() != shown.len()
        || installed.iter().any(|package| {
            let content = virtual_fs::canonicalize(&package.content).ok();
            !shown
                .iter()
                .any(|mount| mount.id == package.id && Some(&mount.dir) == content.as_ref())
        }))
}

/// The lease of the packages the open project shows.
static SHOWN: Mutex<Option<Lease>> = Mutex::new(None);

/// [`mount_installed`] for the project the editor has open, keeping its lease
/// until the next call. Call it when a project opens and after its packages
/// change. A project with no lock has nothing looked at or written. Blocks.
pub fn mount_project_packages(cache: &Path, project: &Path) -> Result<()> {
    let mut shown = SHOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if virtual_fs::is_remote() {
        return Ok(());
    }
    if !virtual_fs::is_file(&project.join(LOCK_FILE)) {
        if !virtual_fs::package_mounts(project).is_empty() {
            virtual_fs::set_package_mounts(project, &[])
                .map_err(|e| Error::Refused(e.to_string()))?;
        }
        *shown = None;
        return Ok(());
    }
    *shown = Some(mount_installed(cache, project)?);
    Ok(())
}

/// The largest file of a package that is read to show it.
const MAX_SHOWN: usize = 64 * 1024;

/// A package of the project, as its two files and its store say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackageInfo {
    pub id: String,
    /// The id while its files are not here.
    pub name: String,
    /// The locked version; `None` when it is listed and not locked.
    pub version: Option<String>,
    /// `owner/repository`; empty for a `path` package.
    pub repository: String,
    /// The folder of the project a `path` package is.
    pub local: Option<String>,
    /// A `path` package copied from a published one, which it can return to.
    pub published: bool,
    pub folder: Option<String>,
    /// 0 when it is not locked.
    pub bytes: u64,
    pub license: String,
    pub description: String,
    /// The packages it needs, and those that need it.
    pub requires: Vec<String>,
    pub needed_by: Vec<String>,
    /// Listed in `Pulsar.toml`, and not only brought in by another.
    pub listed: bool,
    /// Listed at a commit, so no update is offered.
    pub pinned: bool,
    /// Its files are here and were verified on this machine.
    pub downloaded: bool,
    /// What can be copied into the project; known once downloaded.
    pub samples: Vec<Sample>,
    /// Its `README.md`, once downloaded.
    pub readme: Option<String>,
    /// The `pulsar-plugin.toml` and `Cargo.toml` of its first plugin, once
    /// downloaded.
    pub plugin_files: Option<(String, Option<String>)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Overview {
    /// Sorted by id.
    pub packages: Vec<PackageInfo>,
    /// Why `Pulsar.toml` and `Pulsar.lock` disagree, when they do.
    pub disagreement: Option<String>,
}

/// Everything the project's packages are, without the network. Blocks: it
/// looks at every file of the store.
pub fn overview(cache: &Path, project: &Path) -> Result<Overview> {
    if !virtual_fs::is_file(&project.join(pulsar_plugins::PROJECT_FILE)) {
        return Ok(Overview::default());
    }
    store::check_no_links(project)?;
    let files = Files::read(project)?;
    let entries = files.entries()?;
    let locals = local_entries(&files.descriptor)?;
    let (lock, unreadable) = match files.lock.as_deref().map(Lock::parse).transpose() {
        Ok(lock) => (lock.unwrap_or_else(|| Lock::new(Vec::new())), None),
        Err(error) => (Lock::new(Vec::new()), Some(error.to_string())),
    };
    let disagreement = unreadable.or_else(|| agreement(&entries, &locals, &lock).err());
    let ids: BTreeSet<&str> = entries
        .keys()
        .map(String::as_str)
        .chain(locals.keys().map(String::as_str))
        .chain(lock.packages.iter().map(|p| p.id.as_str()))
        .collect();
    let packages = ids
        .into_iter()
        .map(|id| {
            let locked = lock.get(id);
            let entry = entries.get(id);
            let local = locals
                .get(id)
                .cloned()
                .or_else(|| locked.and_then(|p| p.path.clone()));
            let folder = locked.map(|p| p.dir(project));
            let (downloaded, manifest) = match &local {
                Some(path) => {
                    let read = local::read(project, id, path).ok().map(|(m, _)| m);
                    (read.is_some(), read)
                }
                None => {
                    let downloaded = locked
                        .zip(folder.as_deref())
                        .is_some_and(|(p, folder)| trust::is_trusted(cache, folder, p));
                    let manifest = folder.as_ref().filter(|_| downloaded).and_then(|folder| {
                        let text = virtual_fs::read_to_string(&folder.join(MANIFEST_FILE)).ok()?;
                        Manifest::parse_downloaded(&text).ok()
                    });
                    (downloaded, manifest)
                }
            };
            // Of the package's own folder, once it is here.
            let files_in = match &local {
                Some(path) => Some(project.join(path)),
                None => folder.clone(),
            }
            .filter(|_| downloaded);
            let text = |name: &str| {
                let path = files_in.as_ref()?.join(name);
                virtual_fs::read_to_string(&path)
                    .ok()
                    .filter(|text| text.len() <= MAX_SHOWN)
            };
            let plugin_files = text(MANIFEST_FILE)
                .and_then(|manifest| Declared::parse(&manifest).ok())
                .and_then(|declared| {
                    let plugin = declared.plugins.first()?;
                    let descriptor = text(&format!("{plugin}/pulsar-plugin.toml"))?;
                    Some((descriptor, text(&format!("{plugin}/Cargo.toml"))))
                });
            let readme = text("README.md");
            let (repository, source_folder) = match (locked, entry) {
                (Some(p), _) => (p.github.clone(), p.folder.clone()),
                (None, Some(e)) => (e.source.repo.to_string(), e.source.folder.clone()),
                (None, None) => (String::new(), None),
            };
            PackageInfo {
                id: id.to_owned(),
                name: manifest
                    .as_ref()
                    .map_or_else(|| id.to_owned(), |m| m.name.clone()),
                version: locked.map(|p| p.version.clone()),
                repository,
                local: local,
                published: locals.contains_key(id)
                    && published(&files.descriptor, id).ok().flatten().is_some(),
                folder: source_folder,
                bytes: locked.map_or(0, |p| p.bytes),
                license: manifest
                    .as_ref()
                    .map_or_else(String::new, |m| m.license.clone()),
                samples: manifest
                    .as_ref()
                    .map_or_else(Vec::new, |m| m.samples.clone()),
                description: manifest.map_or_else(String::new, |m| m.description),
                requires: locked.map_or_else(Vec::new, |p| p.requires.clone()),
                needed_by: lock
                    .packages
                    .iter()
                    .filter(|p| p.requires.iter().any(|r| r == id))
                    .map(|p| p.id.clone())
                    .collect(),
                listed: entry.is_some() || locals.contains_key(id),
                pinned: entry.is_some_and(|e| matches!(e.asked, Asked::Rev(_))),
                downloaded,
                readme,
                plugin_files,
            }
        })
        .collect();
    Ok(Overview {
        packages,
        disagreement,
    })
}
