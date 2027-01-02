//! One shared path check: whether a path that a caller names (a tool call, for
//! instance) is in the open project.
//!
//! [`in_project`] answers for the place the path really is:
//!
//! - A relative path is one in the project. `.` and `..` are taken out first,
//!   and the path that comes back is the one that was checked: use that one.
//! - On this machine, links and junctions are followed, also for a file that is
//!   not there yet. Letter case and short names are those of the disk.
//! - A path on another drive or share than the project is refused without being
//!   opened, and so is a link that leads to one, so that asking contacts no other
//!   computer. On Windows, device paths, a drive without `\` (`C:x`) and names
//!   the system reads as another one are refused.
//! - A remote project is compared as text: its server owns its links.
//! - `plugins/` is in the project. It is read, and written only in a writable
//!   package ([`Access::Write`]).
//!
//! The check is about the moment it is made. Writing still goes through
//! [`virtual_fs`](crate::virtual_fs).

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf, Prefix};

use crate::providers::LocalFsProvider;
use crate::virtual_fs::{self, mounts, ReadOnlyMount};

/// What the caller is about to do with the path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Read, list or open.
    Read,
    /// Create, change, move or delete.
    Write,
}

/// A path that [`in_project`] accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InProject {
    /// The path to use: absolute, without `.` and `..`, otherwise as named.
    pub path: PathBuf,
    /// Where it really is below the project's folder; empty for the folder
    /// itself.
    pub relative: PathBuf,
}

/// Why [`in_project`] refused a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathRefused {
    /// It is not in the project.
    Outside { path: PathBuf, project: PathBuf },
    /// It is not a path to a file or folder that can be checked.
    Unusable { path: PathBuf, why: String },
    /// It is to be written, and is in a read-only folder under `plugins/`.
    ReadOnly(ReadOnlyMount),
}

impl std::fmt::Display for PathRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Outside { path, project } => write!(
                f,
                "'{}' is outside the open project '{}': name a path in the project, relative to it or in full",
                path.display(),
                project.display()
            ),
            Self::Unusable { path, why } => {
                write!(f, "'{}' cannot be used: {why}", path.display())
            }
            Self::ReadOnly(mount) => mount.fmt(f),
        }
    }
}

impl std::error::Error for PathRefused {}

/// Whether `named` is in the project at `project`, for reading or writing.
///
/// Asks the disk: not for a thread that draws or takes input.
pub fn in_project(project: &Path, named: &Path, access: Access) -> Result<InProject, PathRefused> {
    let outside = || PathRefused::Outside {
        path: named.to_path_buf(),
        project: project.to_path_buf(),
    };
    let unusable = |why: &str| PathRefused::Unusable {
        path: named.to_path_buf(),
        why: why.to_owned(),
    };
    if named.as_os_str().is_empty() {
        return Err(unusable("it is empty"));
    }
    let found = if virtual_fs::is_cloud_path(project) {
        in_cloud_project(project, named).ok_or_else(outside)?
    } else if virtual_fs::is_cloud_path(named) {
        return Err(outside());
    } else {
        // Full first: `..` at the start of a relative project path counts.
        let root = plain(project).map_err(unusable)?;
        let root = std::path::absolute(&root).unwrap_or(root);
        let root = lexical(&root);
        let given = plain(named).map_err(unusable)?;
        // `join` keeps an absolute path, and puts `\x` on the project's drive.
        let path = lexical(&root.join(&given));
        if path.components().any(|part| match part {
            Component::Normal(name) => !name.to_str().is_none_or(mounts::plain_name),
            _ => false,
        }) {
            return Err(unusable("a name in it means something else to the system"));
        }
        // As named, unless it had to be joined or shortened.
        let as_named = named.is_absolute()
            && !given
                .components()
                .any(|part| matches!(part, Component::CurDir | Component::ParentDir));
        let used = if as_named {
            named.to_path_buf()
        } else {
            path.clone()
        };
        let relative = if virtual_fs::is_remote() {
            below(&root, &path).ok_or_else(outside)?
        } else if let Some(relative) = below(&root, &path).filter(|_| virtual_fs::is_mounted(&path))
        {
            // A plugin's folder is not on the disk.
            relative
        } else {
            on_disk(&root, &path).map_err(|stop| match stop {
                Stop::Outside => outside(),
                Stop::Unreadable(why) => unusable(&why),
            })?
        };
        InProject {
            path: used,
            relative,
        }
    };
    if access == Access::Write {
        // Also by the project's own spelling: the path may name it another way.
        let mounted = virtual_fs::mount_of(&found.path).or_else(|| {
            virtual_fs::mount_of(&std::path::absolute(project).ok()?.join(&found.relative))
        });
        if let Some(mount) = mounted {
            return Err(PathRefused::ReadOnly(ReadOnlyMount {
                mount,
                path: found.path,
            }));
        }
    }
    Ok(found)
}

/// `\\?\C:\x` → `C:\x`, `\\?\UNC\server\share` → `\\server\share`.
pub fn strip_verbatim(path: PathBuf) -> PathBuf {
    match path.to_str() {
        Some(s) if s.starts_with(r"\\?\UNC\") => format!(r"\\{}", &s[8..]).into(),
        Some(s) if s.starts_with(r"\\?\") => s[4..].into(),
        _ => path,
    }
}

/// `path` without a verbatim prefix; an error for a path that names no file of a
/// drive or a share.
fn plain(path: &Path) -> Result<PathBuf, &'static str> {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Ok(path.to_path_buf());
    };
    match prefix.kind() {
        Prefix::Disk(_) if !path.has_root() => Err("a drive needs `\\` after it"),
        Prefix::Disk(_) => Ok(path.to_path_buf()),
        Prefix::UNC(server, _) if server != "." && server != "?" => Ok(path.to_path_buf()),
        Prefix::VerbatimDisk(_) | Prefix::VerbatimUNC(..) => Ok(strip_verbatim(path.to_path_buf())),
        _ => Err("it is a device path"),
    }
}

/// `path` with `.` and `..` taken out of its text.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            // Stops at the root: `pop` leaves it.
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// `path` below `root`, by their text; `None` when it is not.
fn below(root: &Path, path: &Path) -> Option<PathBuf> {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text.trim_end_matches('/');
    let (root, compared) = (
        mounts::comparable(&root.to_string_lossy()),
        mounts::comparable(text),
    );
    let rest = compared.strip_prefix(&root)?;
    let rest = match rest.strip_prefix('/') {
        Some(rest) => rest,
        None if rest.is_empty() => rest,
        None => return None,
    };
    // The same span of the path as written (case kept).
    Some(PathBuf::from(&text[text.len() - rest.len()..]))
}

/// The drive or share of `path`, compared like any path; empty without one.
fn place(path: &Path) -> String {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                format!("{}:", letter.to_ascii_lowercase() as char)
            }
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => format!(
                "//{}/{}",
                server.to_string_lossy().to_ascii_lowercase(),
                share.to_string_lossy().to_ascii_lowercase()
            ),
            _ => prefix.as_os_str().to_string_lossy().to_ascii_lowercase(),
        },
        _ => String::new(),
    }
}

enum Stop {
    Outside,
    Unreadable(String),
}

/// Where `path` really is below the project at `root`, both absolute and without
/// `..`.
fn on_disk(root: &Path, path: &Path) -> Result<PathBuf, Stop> {
    // The open project is the person's own: its links are followed anywhere.
    let real_root = real(root, None).map_err(|stop| {
        // A path on another drive or share is outside, whatever stopped this.
        if place(path) == place(root) {
            stop
        } else {
            Stop::Outside
        }
    })?;
    let reach = [place(root), place(&real_root)];
    if !reach.contains(&place(path)) {
        return Err(Stop::Outside);
    }
    let found = real(path, Some(&reach))?;
    below(&real_root, &found).ok_or(Stop::Outside)
}

/// The parts of `path`: its drive or share and root, and the names below.
fn split(path: &Path) -> (PathBuf, VecDeque<OsString>) {
    let mut anchor = PathBuf::new();
    let mut names = VecDeque::new();
    for part in path.components() {
        match part {
            Component::Prefix(_) | Component::RootDir => anchor.push(part),
            Component::CurDir => {}
            other => names.push_back(other.as_os_str().to_owned()),
        }
    }
    (anchor, names)
}

/// `path` with every link and junction on the way followed, and spelled as the
/// disk spells it. What is not there yet keeps its names. A link to a drive or
/// share that is not in `reach` is not followed.
fn real(path: &Path, reach: Option<&[String]>) -> Result<PathBuf, Stop> {
    let (mut at, mut names) = split(path);
    let mut links = 0;
    let mut missing = false;
    while let Some(name) = names.pop_front() {
        // From a link's target only.
        if name == OsStr::new("..") {
            at.pop();
            missing = false;
            continue;
        }
        let next = at.join(&name);
        if missing {
            at = next;
            continue;
        }
        match LocalFsProvider::link_target(&next) {
            Ok(None) => at = next,
            // A drive mounted in a folder: this machine's, left to the system.
            Ok(Some(target)) if target.to_string_lossy().starts_with(r"\\?\Volume{") => at = next,
            Ok(Some(target)) => {
                links += 1;
                if links > 40 {
                    return Err(Stop::Unreadable("its links go round".to_owned()));
                }
                let target = plain(&target).map_err(|_| Stop::Outside)?;
                let mut after = std::mem::take(&mut names);
                if target.has_root() {
                    let full = at.join(&target);
                    if reach.is_some_and(|reach| !reach.contains(&place(&full))) {
                        return Err(Stop::Outside);
                    }
                    (at, names) = split(&full);
                } else {
                    names = split(&target).1;
                }
                names.append(&mut after);
            }
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                missing = true;
                at = next;
            }
            Err(error) => return Err(Stop::Unreadable(error.to_string())),
        }
    }
    // No link is left, so this only settles the spelling.
    let mut there = at.as_path();
    let mut rest = Vec::new();
    loop {
        if let Ok(mut found) = virtual_fs::canonicalize(there) {
            found.extend(rest.iter().rev());
            return Ok(strip_verbatim(found));
        }
        let (Some(parent), Some(name)) = (there.parent(), there.file_name()) else {
            return Ok(at);
        };
        rest.push(name.to_owned());
        there = parent;
    }
}

/// [`in_project`] for a `cloud+pulsar://` project, by the text alone.
fn in_cloud_project(project: &Path, named: &Path) -> Option<InProject> {
    let normal = |text: &str| {
        let text = text.replace('\\', "/");
        let (scheme, rest) = text.split_once("://")?;
        let mut parts = Vec::new();
        for part in rest.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop()?;
                }
                part => parts.push(part),
            }
        }
        Some(format!("{scheme}://{}", parts.join("/")))
    };
    let root = normal(&project.to_string_lossy())?;
    let text = named.to_string_lossy();
    let path = if virtual_fs::is_cloud_path(named) {
        normal(&text)?
    } else if named.has_root() || matches!(named.components().next(), Some(Component::Prefix(_))) {
        return None;
    } else {
        normal(&virtual_fs::cloud_join(&root, &text.replace('\\', "/")))?
    };
    let rest = path.strip_prefix(&root)?;
    let relative = match rest.strip_prefix('/') {
        Some(rest) => rest,
        None if rest.is_empty() => rest,
        None => return None,
    };
    Some(InProject {
        relative: PathBuf::from(relative),
        path: PathBuf::from(path),
    })
}

#[cfg(test)]
#[path = "project_path_tests.rs"]
mod tests;
