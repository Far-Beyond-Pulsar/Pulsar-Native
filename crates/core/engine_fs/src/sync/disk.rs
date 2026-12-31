//! The project folder as sync touches it: every path checked against the
//! project, links never followed, and nothing overwritten or deleted without a
//! copy kept in `.pulsar/trash/sync/`.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use anyhow::{bail, Result};

use super::rules::check_path;
use crate::disk_budget::{self, Budget};
use crate::events::{self, FsChangeKind};
use crate::providers::local::{DiskStat, LocalFsProvider};

/// What sync keeps aside: one folder per session run.
pub const TRASH_BUDGET: Budget = Budget {
    max_bytes: 4 * 1024 * 1024 * 1024,
    max_entries: 32,
    keep_newest: 1,
    min_idle: Duration::from_secs(60 * 60),
};

/// The name under which an empty folder is shared: a folder with nothing in
/// it is carried as an empty file of this name inside it, which exists only
/// while the folder is empty and is never written to disk.
pub const EMPTY_FOLDER: &str = ".pulsar-empty-folder";

/// The folder a marker path stands for.
pub(super) fn marked_folder(path: &str) -> Option<&str> {
    path.strip_suffix(EMPTY_FOLDER)?.strip_suffix('/')
}

pub struct ProjectDisk {
    root: PathBuf,
    pub(crate) fs: LocalFsProvider,
    /// This run's folder in the trash.
    trash: PathBuf,
    /// Files put in place that [`Self::take_installed`] has not handed out.
    installed: Mutex<Vec<PathBuf>>,
}

impl ProjectDisk {
    pub fn new(root: &Path, now_ms: u64) -> Self {
        let trash = root.join(".pulsar/trash/sync");
        disk_budget::enforce(&trash, &TRASH_BUDGET);
        Self {
            root: root.to_path_buf(),
            fs: LocalFsProvider::new(),
            trash: trash.join(now_ms.to_string()),
            installed: Mutex::default(),
        }
    }

    /// Hold the trash to [`TRASH_BUDGET`].
    pub fn trim_trash(&self) {
        if let Some(all) = self.trash.parent() {
            disk_budget::enforce(all, &TRASH_BUDGET);
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `.pulsar/<rest>`.
    pub fn data(&self, rest: &str) -> PathBuf {
        self.root.join(".pulsar").join(rest)
    }

    pub fn absolute(&self, path: &str) -> PathBuf {
        let mut full = self.root.clone();
        full.extend(path.split('/'));
        full
    }

    /// The absolute path of `path`, refused if it is malformed or passes
    /// through a link (which could lead outside the project).
    pub fn safe(&self, path: &str) -> Result<PathBuf> {
        if let Err(why) = check_path(path) {
            bail!("refusing path {path:?}: {why}");
        }
        let mut full = self.root.clone();
        for component in path.split('/') {
            full.push(component);
            match self.fs.lstat(&full) {
                Some(stat) if stat.is_link => {
                    bail!("refusing path {path:?}: it passes through a link")
                }
                Some(_) => {}
                None => break,
            }
        }
        Ok(self.absolute(path))
    }

    /// Whether `full` is a plain folder with nothing in it.
    pub fn is_empty_folder(&self, full: &Path) -> bool {
        self.fs.lstat(full).is_some_and(|s| s.is_dir && !s.is_link)
            && self
                .fs
                .scan_dir(full)
                .is_ok_and(|children| children.is_empty())
    }

    /// The stat of the file at `path`; `None` when there is no plain file.
    pub fn file_stat(&self, path: &str) -> Option<DiskStat> {
        let full = self.safe(path).ok()?;
        if marked_folder(path).is_some() {
            let empty = self.is_empty_folder(full.parent()?);
            return empty.then_some(DiskStat {
                is_dir: false,
                is_link: false,
                size: 0,
                modified_ns: 0,
            });
        }
        self.fs.lstat(&full).filter(|s| !s.is_dir && !s.is_link)
    }

    pub fn read_at(&self, path: &str, offset: u64, len: usize) -> Result<Vec<u8>> {
        if marked_folder(path).is_some() {
            return Ok(Vec::new());
        }
        self.fs.read_at(&self.safe(path)?, offset, len)
    }

    pub(crate) fn fs_open(&self, path: &str) -> Result<Box<dyn crate::providers::ReadSeek>> {
        if marked_folder(path).is_some() {
            self.safe(path)?;
            return Ok(Box::new(std::io::Cursor::new(Vec::new())));
        }
        crate::providers::FsProvider::open_read(&self.fs, &self.safe(path)?)
    }

    fn trash_slot(&self, path: &str) -> PathBuf {
        let mut slot = self.trash.join(path);
        let mut n = 1;
        while self.fs.lstat(&slot).is_some() {
            n += 1;
            slot = self.trash.join(format!("{path}~{n}"));
        }
        slot
    }

    /// `path` as it is spelled on disk, when the filesystem finds it (or a
    /// folder on the way) under other letters than asked for.
    pub fn spelled_otherwise(&self, path: &str) -> Option<String> {
        let parts: Vec<&str> = path.split('/').collect();
        let (there, full) = (1..=parts.len()).rev().find_map(|n| {
            let full = self.absolute(&parts[..n].join("/"));
            self.fs.lstat(&full).map(|_| (n, full))
        })?;
        let real = self.fs.true_path(&full)?;
        let mut names: Vec<String> = real
            .components()
            .rev()
            .take(there)
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        names.reverse();
        if names.iter().zip(&parts).all(|(a, b)| a == b) {
            return None;
        }
        names.extend(parts[there..].iter().map(|p| (*p).to_owned()));
        Some(names.join("/"))
    }

    /// Refuse `path` when what is found there is spelled differently. `known`:
    /// the session already holds a file at exactly `path`.
    pub fn check_case(&self, path: &str, known: bool) -> Result<()> {
        anyhow::ensure!(
            known || self.spelled_otherwise(path).is_none(),
            "differs only by case from a file here"
        );
        Ok(())
    }

    /// Give a folder another spelling.
    pub fn rename_folder(&self, from: &str, to: &str) -> Result<()> {
        self.fs.move_over(&self.absolute(from), &self.absolute(to))
    }

    /// Move the verified file `staged` to `path`. What was there stays in the
    /// trash; there is no moment without a file at `path`.
    pub fn install(&self, staged: &Path, path: &str) -> Result<()> {
        let target = self.safe(path)?;
        if marked_folder(path).is_some() {
            let folder = target.parent().unwrap_or(&self.root);
            if self.fs.lstat(folder).is_none() {
                crate::providers::FsProvider::create_dir_all(&self.fs, folder)?;
                events::emit_remote(folder.to_path_buf(), FsChangeKind::Created);
            }
            anyhow::ensure!(
                self.fs.lstat(folder).is_some_and(|s| s.is_dir),
                "{path}: not a folder here"
            );
            return self.fs.remove_quietly(staged);
        }
        let existed = self.fs.lstat(&target).is_some_and(|s| !s.is_dir);
        if existed {
            self.fs.keep_copy(&target, &self.trash_slot(path))?;
        }
        self.fs.move_over(staged, &target)?;
        let kind = if existed {
            FsChangeKind::Modified
        } else {
            FsChangeKind::Created
        };
        events::emit_remote(target.clone(), kind);
        self.installed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(target);
        Ok(())
    }

    /// The files put in place since the last call.
    pub fn take_installed(&self) -> Vec<PathBuf> {
        std::mem::take(
            &mut *self
                .installed
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    /// Replace `path` with `bytes`.
    pub fn write(&self, path: &str, bytes: &[u8], staging: &Path) -> Result<()> {
        self.fs.write_at(staging, 0, bytes)?;
        self.fs.set_len_and_sync(staging, bytes.len() as u64)?;
        self.install(staging, path)
    }

    /// Remove `folder` and its parents as far as they are empty.
    fn drop_emptied(&self, folder: Option<&Path>) {
        let mut parent = folder;
        while let Some(dir) = parent.filter(|d| *d != self.root) {
            if !self.fs.remove_dir_if_empty(dir) {
                break;
            }
            parent = dir.parent();
        }
    }

    /// Move the file at `path` to the trash and drop the folders it empties.
    pub fn delete(&self, path: &str) -> Result<()> {
        let target = self.safe(path)?;
        if marked_folder(path).is_some() {
            // Only a folder that is still empty goes.
            let Some(folder) = target.parent().filter(|f| self.is_empty_folder(f)) else {
                return Ok(());
            };
            self.drop_emptied(Some(folder));
            events::emit_remote(folder.to_path_buf(), FsChangeKind::Deleted);
            return Ok(());
        }
        // Nothing under exactly this name (another spelling is another file).
        if !self.fs.lstat(&target).is_some_and(|s| !s.is_dir)
            || self.check_case(path, false).is_err()
        {
            return Ok(());
        }
        let slot = self.trash_slot(path);
        self.fs.keep_copy(&target, &slot)?;
        self.fs.remove_quietly(&target)?;
        self.drop_emptied(target.parent());
        events::emit_remote(target, FsChangeKind::Deleted);
        Ok(())
    }
}
