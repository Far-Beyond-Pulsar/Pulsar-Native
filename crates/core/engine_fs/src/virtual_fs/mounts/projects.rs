//! Mounted projects, and locating a path inside the plugin folders.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use anyhow::Result;
use parking_lot::RwLock;

use super::packages::{packages_of, DirectoryFolder};
use super::*;

/// A project root: every spelling of it that was asked for, as compared
/// against paths (forward slashes, no trailing slash, lower case on Windows),
/// and the path as it was first given.
pub(super) struct ProjectRoot {
    /// The spellings it is known by: the ones it was mounted by and the
    /// canonical one (long names for a Windows 8.3 path, links resolved).
    pub(super) keys: Vec<String>,
    pub(super) path: PathBuf,
    /// Its package folders ([`set_package_mounts`]).
    pub(super) packages: Packages,
}

impl ProjectRoot {
    pub(super) fn is(&self, key: &str) -> bool {
        self.keys.iter().any(|known| known == key)
    }

    /// How much of `text` (a comparable path) is left below this root, under
    /// whichever spelling it uses: `""` for the root itself.
    fn below<'a>(&self, text: &'a str) -> Option<&'a str> {
        self.keys.iter().find_map(|key| {
            let rest = text.strip_prefix(key.as_str())?;
            if rest.is_empty() {
                Some(rest)
            } else {
                rest.strip_prefix('/')
            }
        })
    }
}

pub(super) fn comparable(path: &str) -> String {
    let text = path.replace('\\', "/");
    // A canonical Windows path is verbatim (`\\?\C:\...`, `\\?\UNC\host\...`):
    // the same folder as the path without the prefix.
    let text = if let Some(rest) = text.strip_prefix("//?/UNC/") {
        format!("//{rest}")
    } else {
        text.strip_prefix("//?/").map(str::to_owned).unwrap_or(text)
    };
    let text = text.trim_end_matches('/');
    if cfg!(windows) {
        text.to_ascii_lowercase()
    } else {
        text.to_owned()
    }
}

pub(super) fn projects() -> &'static RwLock<Vec<ProjectRoot>> {
    &table().projects
}

/// The canonical spelling of `root`, compared like any other; `None` when the
/// provider has none (a remote project, a folder that is not there). This asks
/// the disk, so only mounting and unmounting call it.
fn canonical_key(root: &Path) -> Option<String> {
    let canonical = super::super::base_provider().canonicalize(root).ok()?;
    Some(comparable(&canonical.to_string_lossy()))
}

/// Give the project at `root` its `plugins/` folder. Idempotent and cheap
/// after the first call with a spelling; reports an on-disk `plugins/` folder
/// once.
///
/// One folder has several spellings (a Windows 8.3 short path, a link), and
/// the file index asks by the canonical one: both are remembered here, so that
/// looking a path up never touches the disk.
pub fn mount_project(root: &Path) {
    let key = comparable(&root.to_string_lossy());
    if key.is_empty() || projects().read().iter().any(|p| p.is(&key)) {
        return;
    }
    let canonical = canonical_key(root).filter(|canonical| *canonical != key);
    {
        let mut list = projects().write();
        if list.iter().any(|p| p.is(&key)) {
            return;
        }
        // Another spelling of a mounted project, or a project mounted by
        // another spelling of this one's canonical path.
        let known = list
            .iter_mut()
            .find(|p| p.is(canonical.as_deref().unwrap_or(&key)));
        if let Some(known) = known {
            known.keys.push(key);
            return;
        }
        list.push(ProjectRoot {
            keys: std::iter::once(key).chain(canonical).collect(),
            path: root.to_path_buf(),
            packages: Packages::default(),
        });
    }
    for problem in mount_problems(root) {
        tracing::error!("{problem}");
    }
}

/// Take the `plugins/` folder away from the project at `root` (closing it),
/// whichever spelling it was mounted by.
pub fn unmount_project(root: &Path) {
    let mut key = comparable(&root.to_string_lossy());
    if !projects().read().iter().any(|p| p.is(&key)) {
        let Some(canonical) = canonical_key(root) else {
            return;
        };
        key = canonical;
    }
    projects().write().retain(|known| !known.is(&key));
}

/// `path` relative to the mounted project that `root` names, when the two may
/// spell that project differently (`""` for the project itself). Touches no
/// disk, so it also answers for a file that is gone or virtual.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn path_in_project(root: &Path, path: &Path) -> Option<String> {
    let root = comparable(&root.to_string_lossy());
    let text = comparable(&path.to_string_lossy());
    let length = {
        let roots = projects().read();
        roots.iter().find(|p| p.is(&root))?.below(&text)?.len()
    };
    // The same span of the path as written (case kept).
    let original = path.to_string_lossy().replace('\\', "/");
    let original = original.trim_end_matches('/');
    Some(original[original.len() - length..].to_owned())
}

/// What is wrong with how the project at `root` meets the plugin folders: a
/// `plugins/` folder on disk, which the virtual one shadows (in a packaged
/// game it is the snapshot, and no problem).
pub fn mount_problems(root: &Path) -> Vec<String> {
    if PACKAGED.load(Ordering::Acquire) {
        return Vec::new();
    }
    let base = super::super::base_provider();
    if !base.exists(&root.join(PLUGINS_FOLDER)).unwrap_or(false) {
        return Vec::new();
    }
    vec![format!(
        "The project '{}' has a '{PLUGINS_FOLDER}/' folder on disk. '{PLUGINS_FOLDER}/' is where the engine and the plugins provide their files, read-only, so the folder on disk is hidden: move what it holds elsewhere in the project and delete it",
        root.display()
    )]
}

/// Where a path falls relative to the plugin and package folders.
pub(super) enum Located {
    /// Not under any `plugins/`: the active provider's.
    Outside,
    /// A mounted project's root folder (its listing gains `plugins/`).
    ProjectRoot(Packages),
    /// `<project>/plugins`: one folder per providing plugin and per package.
    PluginsFolder {
        project: PathBuf,
        packages: Packages,
    },
    /// Inside the folder `owner` of `project`, at `inner` (empty for the
    /// folder itself); `source` is `None` when no enabled plugin or mounted
    /// package provides it, or `inner` would leave the folder.
    Folder {
        project: PathBuf,
        owner: String,
        inner: String,
        source: Option<Arc<dyn FolderSource>>,
        /// The folder, when it is a writable package's.
        writable: Option<Arc<DirectoryFolder>>,
    },
}

/// The folder `segment` names: by its visible name, else by the plugin's id
/// (the legacy alias); either without regard to case.
fn resolve_segment<'a>(tree: &'a Tree, segment: &str) -> Option<(&'a String, &'a Folder)> {
    tree.folders
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(segment))
        .or_else(|| {
            tree.folders
                .iter()
                .find(|(_, folder)| folder.id.eq_ignore_ascii_case(segment))
        })
}

/// `inner` with its empty and `.` components dropped, so that no source joins
/// an absolute path; `None` when it would leave its folder (`..`, or on
/// Windows a drive prefix).
fn checked_inner(inner: &str) -> Option<String> {
    let mut parts = Vec::new();
    for part in inner.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            _ if cfg!(windows) && part.contains(':') => return None,
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// A project-relative path with its plugin folder spelled as shown:
/// `plugins/pulsar.default_pipelines/X` (the id, a legacy alias) becomes
/// `plugins/Default Pipelines/X`; any other path, and a folder no enabled
/// plugin provides, is returned as it was.
pub fn canonical_mount_path(relative: &str) -> String {
    let text = relative.replace('\\', "/");
    let Some(rest) = text
        .strip_prefix(PLUGINS_FOLDER)
        .and_then(|rest| rest.strip_prefix('/'))
    else {
        return relative.to_owned();
    };
    let (segment, inner) = rest.split_once('/').unwrap_or((rest, ""));
    let tree = tree();
    match resolve_segment(&tree, segment) {
        Some((name, _)) if inner.is_empty() => format!("{PLUGINS_FOLDER}/{name}"),
        Some((name, _)) => format!("{PLUGINS_FOLDER}/{name}/{inner}"),
        None => relative.to_owned(),
    }
}

/// The id of the plugin (`pulsar` for the engine) whose folder `segment` names,
/// by visible name or id.
pub fn mount_owner_id(segment: &str) -> Option<String> {
    let tree = tree();
    resolve_segment(&tree, segment).map(|(_, folder)| folder.id.clone())
}

pub(super) fn locate(path: &Path) -> Located {
    let text = comparable(&path.to_string_lossy());
    let original = path.to_string_lossy().replace('\\', "/");
    let original = original.trim_end_matches('/');
    // Match the project under the lock, then let go before asking the tree,
    // whose building calls plugins.
    let found = {
        let roots = projects().read();
        roots.iter().find_map(|root| {
            let rest = root.below(&text)?;
            Some((
                root.path.clone(),
                rest.to_owned(),
                Arc::clone(&root.packages),
            ))
        })
    };
    let Some((project, rest, packages)) = found else {
        return Located::Outside;
    };
    if rest.is_empty() {
        return Located::ProjectRoot(packages);
    }
    if rest == PLUGINS_FOLDER {
        return Located::PluginsFolder { project, packages };
    }
    if !rest.starts_with("plugins/") {
        return Located::Outside;
    }
    // The same span of the path as written (case kept).
    let rest_original = &original[original.len() - rest.len()..];
    let after = &rest_original[PLUGINS_FOLDER.len() + 1..];
    let (owner, inner) = after.split_once('/').unwrap_or((after, ""));
    let tree = tree();
    let mut writable = None;
    let (owner, source): (String, Option<Arc<dyn FolderSource>>) =
        match resolve_segment(&tree, owner) {
            Some((name, folder)) => (name.clone(), Some(Arc::clone(&folder.source))),
            None => match packages
                .iter()
                .find(|(id, _)| id.eq_ignore_ascii_case(owner))
            {
                Some((id, folder)) => {
                    writable = folder.writable.is_some().then(|| Arc::clone(folder));
                    (id.clone(), Some(folder.clone() as Arc<dyn FolderSource>))
                }
                None => (owner.to_owned(), None),
            },
        };
    let inner = checked_inner(inner);
    Located::Folder {
        project,
        owner,
        source: source.filter(|_| inner.is_some()),
        writable: writable.filter(|_| inner.is_some()),
        inner: inner.unwrap_or_default(),
    }
}

/// Where a changing operation on a path goes.
pub(super) enum Target {
    /// The path itself, with the active provider.
    Base,
    /// A file of a writable package, at this path on disk.
    Package(PathBuf),
}

/// Where a write to `path` goes; refused in a plugin's folder, a read-only
/// package and for the folders themselves.
pub(super) fn write_target(path: &Path) -> Result<Target> {
    match locate(path) {
        Located::Outside | Located::ProjectRoot(_) => Ok(Target::Base),
        Located::Folder {
            project,
            inner,
            writable: Some(folder),
            ..
        } if !inner.is_empty() => match folder.write_target(&project, &inner) {
            Some(real) => real.map(Target::Package),
            None => Err(read_only(path)),
        },
        _ => Err(read_only(path)),
    }
}

fn read_only(path: &Path) -> anyhow::Error {
    refuse(path)
        .err()
        .unwrap_or_else(|| anyhow::anyhow!("'{}' cannot be written", path.display()))
}

/// The writable package directories below `path`, relative to it, compared
/// like any path: what a listing of `path` leaves out.
pub(super) fn hidden_below(path: &Path) -> Vec<String> {
    let roots = projects().read();
    if roots
        .iter()
        .all(|root| root.packages.values().all(|f| f.writable.is_none()))
    {
        return Vec::new();
    }
    let text = comparable(&path.to_string_lossy());
    let Some((root, rest)) = roots
        .iter()
        .find_map(|root| Some((root, root.below(&text)?)))
    else {
        return Vec::new();
    };
    root.packages
        .values()
        .filter_map(|folder| folder.writable.as_deref())
        .filter_map(|inside| {
            let inside = comparable(inside);
            if rest.is_empty() {
                return Some(inside);
            }
            inside
                .strip_prefix(rest)?
                .strip_prefix('/')
                .map(str::to_owned)
        })
        .collect()
}

/// The `plugins/<id>/` path of a file in the real directory of a writable
/// package (the directory itself included), spelled from `path`'s project.
pub fn package_alias(path: &Path) -> Option<PathBuf> {
    let text = comparable(&path.to_string_lossy());
    let original = path.to_string_lossy().replace('\\', "/");
    let original = original.trim_end_matches('/');
    let roots = projects().read();
    let (root, rest) = roots
        .iter()
        .find_map(|root| Some((root, root.below(&text)?)))?;
    root.packages.iter().find_map(|(id, folder)| {
        let inside = comparable(folder.writable.as_deref()?);
        let after = rest.strip_prefix(&inside)?;
        if !after.is_empty() && !after.starts_with('/') {
            return None;
        }
        let project = &original[..original.len() - rest.len()];
        // The same span of the path as written (case kept).
        let tail = &original[original.len() - after.len()..];
        Some(PathBuf::from(format!(
            "{project}{PLUGINS_FOLDER}/{id}{tail}"
        )))
    })
}

/// A path inside a package's folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InPackage {
    pub id: String,
    /// Below `plugins/<id>/`; empty for the folder itself.
    pub inner: String,
    pub writable: bool,
}

/// Which package folder `path` (a `plugins/...` path) is in.
pub fn in_package(path: &Path) -> Option<InPackage> {
    match locate(path) {
        Located::Folder {
            project,
            owner,
            inner,
            ..
        } => packages_of(&project).get(&owner).map(|folder| InPackage {
            id: owner,
            inner,
            writable: folder.writable.is_some(),
        }),
        _ => None,
    }
}

/// A write into the plugin folders: what every changing VFS operation on a
/// path under `<project>/plugins/` fails with (inside the `anyhow::Error`;
/// test with [`is_read_only`]). Only the folder's owner changes it, through
/// its [`PluginFolder`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadOnlyMount {
    /// The folder, as a project path (`plugins/pulsar.lights`, `plugins`).
    pub mount: String,
    pub path: PathBuf,
}

impl std::fmt::Display for ReadOnlyMount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "'{}' is inside '{}', which only its plugin can change (a package's files change with the package): copy the file into the project to change it",
            self.path.display(),
            self.mount
        )
    }
}

impl std::error::Error for ReadOnlyMount {}

/// Whether `error` is a write refused by a plugin folder.
pub fn is_read_only(error: &anyhow::Error) -> bool {
    error.downcast_ref::<ReadOnlyMount>().is_some()
}

pub(super) fn refuse(path: &Path) -> Result<()> {
    let mount = match locate(path) {
        Located::Outside | Located::ProjectRoot(_) => return Ok(()),
        Located::PluginsFolder { .. } => PLUGINS_FOLDER.to_owned(),
        Located::Folder { owner, .. } => format!("{PLUGINS_FOLDER}/{owner}"),
    };
    Err(anyhow::Error::new(ReadOnlyMount {
        mount,
        path: path.to_path_buf(),
    }))
}

pub(super) fn not_found(path: &Path) -> anyhow::Error {
    anyhow::Error::new(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        format!("'{}' is not in its plugin folder", path.display()),
    ))
}

/// The read-only folder a project path is in, if any:
/// `Some("plugins/pulsar.lights")`. For the file drawer's and the editors'
/// read-only state; a writable package's folder is not one.
pub fn mount_of(path: &Path) -> Option<String> {
    match locate(path) {
        Located::Folder {
            writable: Some(_), ..
        } => None,
        _ => any_mount_of(path),
    }
}

/// Whether `path` is inside the project's virtual `plugins/` folder, writable
/// or not.
pub fn is_mounted(path: &Path) -> bool {
    any_mount_of(path).is_some()
}

fn any_mount_of(path: &Path) -> Option<String> {
    match locate(path) {
        Located::Outside | Located::ProjectRoot(_) => None,
        Located::PluginsFolder { .. } => Some(PLUGINS_FOLDER.to_owned()),
        Located::Folder { owner, .. } => Some(format!("{PLUGINS_FOLDER}/{owner}")),
    }
}

/// Whether `path` is one of a plugin's samples: inside an `examples` folder
/// under the project's `plugins/`. Searches for the project's own content
/// (its classes, the sources it can import) leave these out.
pub fn is_plugin_examples_path(project_root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(project_root) else {
        return false;
    };
    let mut components = relative.components();
    if components.next().and_then(|part| part.as_os_str().to_str()) != Some(PLUGINS_FOLDER) {
        return false;
    }
    components.any(|part| part.as_os_str().to_str() == Some("examples"))
}
