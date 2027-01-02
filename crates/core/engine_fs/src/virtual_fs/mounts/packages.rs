//! Package folders: `<project>/plugins/<id>/`, the files of a directory on
//! disk, mounted and removed while the project is open. A folder is read-only
//! unless its mount says it is [`writable`](PackageMount::writable): a package
//! being written in this project.
//!
//! Unlike a plugin's folder, which every mounted project gets from the
//! enabled plugins, a package folder belongs to one project and is added by
//! whoever manages that project's packages ([`set_package_mounts`]).
//!
//! **Nothing outside the directory is reachable through a mount.** A path is
//! refused when it has a `..` component or (on Windows) a `:` or a name the
//! system reads as another one, and when its canonical form, every symbolic
//! link and junction followed, is not inside the mounted directory. Listings
//! leave links out altogether, so a walk cannot go round in one.
//!
//! **A writable folder is inside its project.** A write names a path under
//! `plugins/<id>/`; every part of it that exists must be itself (no link or
//! junction anywhere, a dangling one included), and the folder must still be
//! where it was mounted. Files are replaced atomically, so a hard link is
//! replaced and not written through. While it is mounted, project listings
//! leave the real directory out, so that each file of it is in the project
//! once, at `plugins/<id>/`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;

use crate::providers::{FsEntry, FsMetadata, FsProvider, LocalFsProvider, ReadSeek};
use crate::{events, FsChangeKind};

use super::projects::{comparable, projects};
use super::*;

/// One package folder shown at `<project>/plugins/<id>/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageMount {
    /// The package id (`acme.dialogue`): the folder's name under `plugins/`.
    pub id: String,
    /// The directory on disk whose files it shows (the package's content
    /// folder). It must not change while it is mounted.
    pub dir: PathBuf,
    /// Whether writes to `plugins/<id>/` change `dir`. Only for a directory
    /// inside the project (a `path` package); downloaded files never.
    pub writable: bool,
}

/// Why [`set_package_mounts`] changed nothing.
#[derive(Debug)]
pub enum PackageMountError {
    /// Not usable as one folder name, or starts with a dot, or is `pulsar`,
    /// `pulsar.*` or [`PACKAGE_LIST_NAME`].
    InvalidId(String),
    /// Two entries of the call with the same id (ASCII case ignored).
    DuplicateId(String),
    /// An installed plugin's folder has this name.
    TakenByPlugin(String),
    /// `dir` is missing or is not a directory.
    NotAFolder { id: String, dir: PathBuf },
    /// A writable `dir` that is not inside the project.
    OutsideProject { id: String, dir: PathBuf },
}

impl std::fmt::Display for PackageMountError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidId(id) => write!(f, "`{id}` cannot be a package's folder name"),
            Self::DuplicateId(id) => write!(f, "two packages have the id `{id}`"),
            Self::TakenByPlugin(id) => {
                write!(f, "`{PLUGINS_FOLDER}/{id}` is an installed plugin's folder")
            }
            Self::NotAFolder { id, dir } => write!(
                f,
                "package `{id}`: {} is not a directory on disk",
                dir.display()
            ),
            Self::OutsideProject { id, dir } => write!(
                f,
                "package `{id}`: {} is not inside the project, so it cannot be writable",
                dir.display()
            ),
        }
    }
}

impl std::error::Error for PackageMountError {}

/// The file name, in a packaged game's `plugins/`, of the list of package
/// folders the game serves, one id per line.
pub const PACKAGE_LIST_NAME: &str = "packages.list";

/// The package folders of one project, by id.
pub(super) type Packages = Arc<BTreeMap<String, Arc<DirectoryFolder>>>;

/// Whether `id` can name a package folder.
pub(super) fn valid_package_id(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    valid_segment(id)
        && id.trim() == id
        && lower != ENGINE_FOLDER
        && !lower.starts_with("pulsar.")
        && lower != PACKAGE_LIST_NAME
}

/// Make `mounts` the whole set of package folders of the project at
/// `project`: what is new appears, what is left out goes, and an id that now
/// names another directory shows that one. `&[]` removes all. Mounts the
/// project. All or nothing: on an error nothing changes. A writable mount on a
/// remote project is mounted read-only.
///
/// Each folder that appears, goes or changes is reported as a file event on
/// `plugins/<id>`. Canonicalizes the directories: blocking disk calls.
pub fn set_package_mounts(
    project: &Path,
    mounts: &[PackageMount],
) -> Result<(), PackageMountError> {
    // Package files are on this machine whatever serves the project.
    let disk = LocalFsProvider::new();
    let taken = folder_segments();
    let mut fresh = BTreeMap::new();
    let mut ids = BTreeSet::new();
    for mount in mounts {
        let id = &mount.id;
        if !valid_package_id(id) {
            return Err(PackageMountError::InvalidId(id.clone()));
        }
        if !ids.insert(id.to_ascii_lowercase()) {
            return Err(PackageMountError::DuplicateId(id.clone()));
        }
        if taken
            .iter()
            .any(|(owner, name)| owner.eq_ignore_ascii_case(id) || name.eq_ignore_ascii_case(id))
        {
            return Err(PackageMountError::TakenByPlugin(id.clone()));
        }
        let root = disk
            .canonicalize(&mount.dir)
            .ok()
            .filter(|root| disk.metadata(root).is_ok_and(|meta| meta.is_dir))
            .ok_or_else(|| PackageMountError::NotAFolder {
                id: id.clone(),
                dir: mount.dir.clone(),
            })?;
        let writable = if mount.writable {
            let inside = disk
                .canonicalize(project)
                .ok()
                .and_then(|project| below(&project, &root))
                .ok_or_else(|| PackageMountError::OutsideProject {
                    id: id.clone(),
                    dir: mount.dir.clone(),
                })?;
            (!super::super::base_provider().is_remote()).then_some(inside)
        } else {
            None
        };
        fresh.insert(id.clone(), Arc::new(DirectoryFolder { root, writable }));
    }

    mount_project(project);
    let key = comparable(&project.to_string_lossy());
    let fresh: Packages = Arc::new(fresh);
    let (old, root) = {
        let mut list = projects().write();
        let Some(known) = list.iter_mut().find(|p| p.is(&key)) else {
            return Ok(());
        };
        (
            std::mem::replace(&mut known.packages, Arc::clone(&fresh)),
            known.path.clone(),
        )
    };
    // Out of the lock: the events' handlers read the VFS.
    let folder = root.join(PLUGINS_FOLDER);
    for (id, now) in fresh.iter() {
        match old.get(id) {
            None => events::emit(folder.join(id), FsChangeKind::Created),
            Some(before) if before.root != now.root || before.writable != now.writable => {
                events::emit(folder.join(id), FsChangeKind::Modified)
            }
            Some(_) => {}
        }
    }
    for id in old.keys().filter(|id| !fresh.contains_key(*id)) {
        events::emit(folder.join(id), FsChangeKind::Deleted);
    }
    // What a writable folder hides (or showed until now) leaves (or joins) the
    // listing of the folder around it.
    for (id, now) in old.iter().chain(fresh.iter()) {
        let Some(inside) = &now.writable else {
            continue;
        };
        let unchanged = old.get(id).map(|f| &f.writable) == fresh.get(id).map(|f| &f.writable);
        if let Some((around, _)) = inside.rsplit_once('/').filter(|_| !unchanged) {
            events::emit(root.join(around), FsChangeKind::Modified);
        }
    }
    Ok(())
}

/// The package folders of the project at `project`, sorted by id (`dir` is
/// the canonical directory).
pub fn package_mounts(project: &Path) -> Vec<PackageMount> {
    packages_of(project)
        .iter()
        .map(|(id, folder)| PackageMount {
            id: id.clone(),
            dir: folder.root.clone(),
            writable: folder.writable.is_some(),
        })
        .collect()
}

pub(super) fn packages_of(project: &Path) -> Packages {
    let key = comparable(&project.to_string_lossy());
    projects()
        .read()
        .iter()
        .find(|p| p.is(&key))
        .map(|p| Arc::clone(&p.packages))
        .unwrap_or_default()
}

/// Every file of every package folder of the project at `project`, as
/// project paths (`plugins/<id>/...`), for the packager to read through
/// [`virtual_fs`](super::super).
pub fn package_files(project: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let tree = tree();
    for (id, folder) in packages_of(project).iter() {
        // A plugin installed since the mount has the name: its folder is what
        // `plugins/<id>` shows, so these files are not there to be read.
        if tree
            .folders
            .keys()
            .any(|name| name.eq_ignore_ascii_case(id))
        {
            continue;
        }
        out.extend(
            folder
                .manifest(project, "")
                .into_iter()
                .filter(|entry| !entry.is_dir)
                .map(|entry| format!("{PLUGINS_FOLDER}/{id}/{}", entry.path)),
        );
    }
    out.sort();
    out
}

/// `dir` relative to `project`, both canonical, `/` separated; `None` unless
/// it is strictly inside.
fn below(project: &Path, dir: &Path) -> Option<String> {
    let text = |path: &Path| {
        let text = path.to_string_lossy().replace('\\', "/");
        text.trim_end_matches('/').to_owned()
    };
    let (project, dir) = (text(project), text(dir));
    let rest = dir.strip_prefix(&project)?.strip_prefix('/')?;
    (!rest.is_empty()).then(|| rest.to_owned())
}

/// A directory on disk as a folder source.
pub(super) struct DirectoryFolder {
    /// Canonical.
    pub(super) root: PathBuf,
    /// For a writable folder: the directory, relative to its project.
    pub(super) writable: Option<String>,
}

/// Whether `name` is one directory entry, read by the system as written.
pub(crate) fn plain_name(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
        return false;
    }
    if cfg!(windows) {
        // A drive or stream prefix; a trailing dot or space is dropped by the
        // system, which makes `.. ` another spelling of `..`; a device name
        // opens the device.
        let stem = name.split('.').next().unwrap_or("").trim_end();
        let stem = stem.to_ascii_uppercase();
        let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || ["COM", "LPT"].iter().any(|prefix| {
                stem.strip_prefix(prefix)
                    .is_some_and(|n| n.len() == 1 && n.chars().all(|c| c.is_ascii_digit()))
            });
        if name.contains(':') || name.ends_with(['.', ' ']) || device {
            return false;
        }
    }
    true
}

impl DirectoryFolder {
    /// The canonical path of `path` inside the folder, when it exists and
    /// does not lead out of the folder.
    fn resolve(&self, path: &str) -> Result<PathBuf> {
        let mut real = self.root.clone();
        for name in path.split('/').filter(|name| !name.is_empty()) {
            if !plain_name(name) {
                return Err(not_found_inner(path));
            }
            real.push(name);
        }
        LocalFsProvider::new()
            .canonicalize(&real)
            .ok()
            .filter(|canonical| canonical.starts_with(&self.root))
            .ok_or_else(|| not_found_inner(path))
    }
}

impl DirectoryFolder {
    /// Where a write to `inner` (not the folder itself) goes. `None` when the
    /// folder is read-only; an error when the path could leave the folder.
    pub(super) fn write_target(&self, project: &Path, inner: &str) -> Option<Result<PathBuf>> {
        let relative = self.writable.as_deref()?;
        Some(self.checked_target(project, relative, inner))
    }

    fn checked_target(&self, project: &Path, relative: &str, inner: &str) -> Result<PathBuf> {
        let disk = LocalFsProvider::new();
        let refused =
            || anyhow::anyhow!("'{inner}' cannot be written: it would leave the package folder");
        let same = |a: &Path, b: &Path| {
            comparable(&a.to_string_lossy()) == comparable(&b.to_string_lossy())
        };
        let mut real = relative
            .split('/')
            .fold(project.to_path_buf(), |path, part| path.join(part));
        // The folder may have been swapped for a junction since it was mounted.
        if !disk
            .canonicalize(&real)
            .is_ok_and(|path| same(&path, &self.root))
        {
            return Err(refused());
        }
        let mut canonical = self.root.clone();
        let mut exists = true;
        let mut parts = 0;
        for name in inner.split('/').filter(|name| !name.is_empty()) {
            if !plain_name(name) {
                return Err(refused());
            }
            parts += 1;
            real.push(name);
            canonical.push(name);
            if !exists {
                continue;
            }
            // `Ok` for anything that is there, a link that leads nowhere
            // included; writing through one would create its target.
            match disk.is_symlink(&real) {
                Ok(link) => {
                    if link
                        && !disk
                            .canonicalize(&real)
                            .is_ok_and(|path| same(&path, &canonical))
                    {
                        return Err(refused());
                    }
                }
                Err(_) => exists = false,
            }
        }
        if parts == 0 {
            return Err(refused());
        }
        Ok(real)
    }
}

impl FolderSource for DirectoryFolder {
    fn read_file(&self, _project: &Path, path: &str) -> Result<Vec<u8>> {
        LocalFsProvider::new().read_file(&self.resolve(path)?)
    }

    fn list_dir(&self, _project: &Path, path: &str) -> Result<Vec<FsEntry>> {
        let disk = LocalFsProvider::new();
        let real = self.resolve(path)?;
        let mut entries = disk.list_dir(&real)?;
        // A link's canonical path is its target's, not its own. (Asking for
        // the reparse attribute instead would also hide the placeholder files
        // of a folder that a cloud drive syncs.)
        entries.retain(|entry| {
            let own = real.join(&entry.name);
            plain_name(&entry.name) && disk.canonicalize(&own).is_ok_and(|path| path == own)
        });
        Ok(entries)
    }

    fn metadata(&self, _project: &Path, path: &str) -> Option<FsMetadata> {
        LocalFsProvider::new()
            .metadata(&self.resolve(path).ok()?)
            .ok()
    }

    fn open_read(&self, _project: &Path, path: &str) -> Result<Box<dyn ReadSeek>> {
        LocalFsProvider::new().open_read(&self.resolve(path)?)
    }

    fn open_read_streams(&self, _project: &Path, _path: &str) -> bool {
        true
    }

    fn open_disk_file(&self, _project: &Path, path: &str) -> Option<std::fs::File> {
        LocalFsProvider::new().open_disk_file(&self.resolve(path).ok()?)
    }
}
