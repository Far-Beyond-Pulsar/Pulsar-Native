//! Local filesystem provider implementation: the one place the engine
//! touches the disk for a project, so `std::fs` is allowed here
//! (`architecture/std-fs-allowed.txt`).
#![allow(clippy::disallowed_methods)]

use anyhow::{Context, Result};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(windows)]
use std::time::Duration;

use super::provider_trait::{FsAccess, FsEntry, FsMetadata, FsProvider};
use crate::{events, FsChangeKind};

mod change_files;

static STAGING_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Take the exclusive lock of the file at `path`, creating it: `None` while
/// someone else holds it. Released when the file is dropped or the process ends.
pub fn try_lock_file(path: &Path) -> std::io::Result<Option<std::fs::File>> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
}

/// The device (a drive or mount) that what is at `path` on this machine is on.
#[cfg(unix)]
pub fn device(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt as _;
    Some(std::fs::metadata(path).ok()?.dev())
}

/// Standard local-disk implementation of [`FsProvider`].
///
/// # Security
///
/// When constructed with [`LocalFsProvider::with_root`] every operation is
/// validated against the root directory. Any path that resolves (via
/// `canonicalize`) outside the root is rejected — this prevents path traversal
/// attacks.
pub struct LocalFsProvider {
    /// Optional sandbox root. When `Some`, all paths are validated against it.
    root: Option<PathBuf>,
}

impl LocalFsProvider {
    /// Create a provider with **no** sandbox root.
    ///
    /// All paths accessible to the process are valid. Only use when the
    /// provider is scoped by the caller (e.g. in a restricted process).
    pub fn new() -> Self {
        Self { root: None }
    }

    /// Create a provider that restricts all operations to `root`.
    ///
    /// The root is canonicalized immediately so that symbolic-link-based
    /// escapes are detected at construction time.
    pub fn with_root(root: PathBuf) -> Result<Self> {
        // Canonicalize eagerly so we catch a missing root early.
        let root = root
            .canonicalize()
            .context("LocalFsProvider root path does not exist")?;
        Ok(Self { root: Some(root) })
    }

    /// Delete a single file without recursively removing a path that became a directory.
    pub(crate) fn remove_file_only(&self, path: &Path) -> Result<()> {
        self.check_write_allowed(path)?;
        std::fs::remove_file(path)?;
        Ok(())
    }

    // ── helpers ───────────────────────────────────────────────────────────

    /// Validate that `path` sits inside the optional root.
    ///
    /// For *read* operations the path must exist and its canonical form must
    /// start with the canonical root.
    fn check_read_allowed(&self, path: &Path) -> Result<()> {
        let Some(root) = &self.root else {
            return Ok(());
        };
        let root_canonical = root
            .canonicalize()
            .context("Failed to canonicalize sandbox root")?;
        let path_canonical = path.canonicalize().with_context(|| {
            format!(
                "Path '{}' does not exist or cannot be resolved",
                path.display()
            )
        })?;
        if !path_canonical.starts_with(&root_canonical) {
            anyhow::bail!(
                "Path '{}' resolves outside the sandbox root '{}'",
                path.display(),
                root.display(),
            );
        }
        Ok(())
    }

    /// Validate that a *write* target sits inside the root.
    ///
    /// The path itself need not exist — we walk up the ancestor chain until
    /// we find an existing path and verify *that* is inside the root.
    fn check_write_allowed(&self, path: &Path) -> Result<()> {
        let Some(root) = &self.root else {
            return Ok(());
        };
        // A relative path is resolved against the process working directory,
        // not the root, so the ancestor walk below could not vouch for it.
        if !path.is_absolute() {
            anyhow::bail!(
                "Path '{}' must be absolute to be written inside the sandbox root '{}'",
                path.display(),
                root.display(),
            );
        }
        let root_canonical = root
            .canonicalize()
            .context("Failed to canonicalize sandbox root")?;

        // If the path itself exists, use the read check.
        if path.exists() {
            return self.check_read_allowed(path);
        }

        // Walk up until we find an ancestor that exists. Without one there is
        // nothing to prove the path lies inside the root, so refuse rather
        // than assume it does.
        let Some(ancestor) = path
            .ancestors()
            .skip(1) // skip self (already checked above)
            .find(|a| a.exists())
        else {
            anyhow::bail!(
                "Path '{}' has no existing ancestor to check against the sandbox root '{}'",
                path.display(),
                root.display(),
            );
        };

        if ancestor == root.as_path() {
            return Ok(());
        }

        let ancestor_canonical = ancestor
            .canonicalize()
            .with_context(|| format!("Cannot resolve ancestor '{}'", ancestor.display()))?;
        if !ancestor_canonical.starts_with(&root_canonical) {
            anyhow::bail!(
                "Path '{}' has ancestor '{}' outside the sandbox root '{}'",
                path.display(),
                ancestor.display(),
                root.display(),
            );
        }
        Ok(())
    }

    fn create_file_exclusive(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.check_write_allowed(path)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .with_context(|| format!("Failed to exclusively create '{}'", path.display()))?;

        if let Err(error) = file.write_all(content) {
            drop(file);
            let _ = std::fs::remove_file(path);
            return Err(error).with_context(|| {
                format!("Failed to write newly created file '{}'", path.display())
            });
        }

        drop(file);
        events::emit(path.to_path_buf(), FsChangeKind::Created);
        Ok(())
    }

    fn write_file_atomically_impl(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.check_write_allowed(path)?;
        let (staged_path, mut staged_file) = create_staged(path)?;

        let result = (|| -> Result<()> {
            // The new file is as open to others, and as executable, as the old one. A
            // read-only one (Git LFS makes a file so until it is locked) stays as it
            // is, as Windows does by itself.
            #[cfg(unix)]
            if let Ok(old) = std::fs::metadata(path) {
                let permissions = old.permissions();
                anyhow::ensure!(!permissions.readonly(), "'{}' is read-only", path.display());
                staged_file.set_permissions(permissions)?;
            }
            staged_file.write_all(content).with_context(|| {
                format!("Failed to write staged file '{}'", staged_path.display())
            })?;
            staged_file.sync_all().with_context(|| {
                format!("Failed to sync staged file '{}'", staged_path.display())
            })?;
            drop(staged_file);
            replace_file(&staged_path, path, true)
                .with_context(|| format!("Failed to atomically replace '{}'", path.display()))
        })();

        if let Err(error) = result {
            let _ = std::fs::remove_file(&staged_path);
            return Err(error);
        }

        events::emit(path.to_path_buf(), FsChangeKind::Modified);
        Ok(())
    }

    /// Gives the name of the file `path` to a new one with `content`. Through a
    /// link, the file it leads to.
    fn replace_whole(&self, path: &Path, content: &[u8]) -> Result<()> {
        let is_link = std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink());
        if is_link {
            let target = std::fs::canonicalize(path)?;
            return self.write_file_atomically_impl(&target, content);
        }
        self.write_file_atomically_impl(path, content)
    }

    fn create_executable_file_exclusive(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.check_write_allowed(path)?;
        let parent = path
            .parent()
            .context("Executable file path must include a parent directory")?;
        std::fs::create_dir_all(parent)?;

        let (staged_path, mut staged_file) = loop {
            let sequence = STAGING_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = parent.join(format!(
                ".pulsar-executable.{}.{}.tmp",
                std::process::id(),
                sequence
            ));
            if staging_path_conflicts(&candidate, path) {
                continue;
            }
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.mode(0o600);
            }

            match options.open(&candidate) {
                Ok(file) => break (candidate, file),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!(
                            "Failed to create staged executable file '{}'",
                            candidate.display()
                        )
                    })
                }
            }
        };

        let result = (|| -> Result<()> {
            staged_file.write_all(content).with_context(|| {
                format!(
                    "Failed to write staged executable file '{}'",
                    staged_path.display()
                )
            })?;
            staged_file.sync_all().with_context(|| {
                format!(
                    "Failed to sync staged executable file '{}'",
                    staged_path.display()
                )
            })?;

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                staged_file
                    .set_permissions(std::fs::Permissions::from_mode(0o755))
                    .with_context(|| {
                        format!(
                            "Failed to make staged file '{}' executable",
                            staged_path.display()
                        )
                    })?;
                staged_file.sync_all().with_context(|| {
                    format!(
                        "Failed to sync executable permissions for '{}'",
                        staged_path.display()
                    )
                })?;
            }

            drop(staged_file);
            publish_new_file(&staged_path, path).with_context(|| {
                format!(
                    "Failed to exclusively publish executable file '{}'",
                    path.display()
                )
            })
        })();

        if let Err(error) = result {
            let _ = std::fs::remove_file(&staged_path);
            return Err(error);
        }

        match std::fs::remove_file(&staged_path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => tracing::warn!(
                path = %staged_path.display(),
                error = %error,
                "Failed to remove staged executable file after publication"
            ),
        }

        events::emit(path.to_path_buf(), FsChangeKind::Created);
        Ok(())
    }
}

/// An empty new file beside `path`, to be written and then to take its place.
fn create_staged(path: &Path) -> Result<(PathBuf, std::fs::File)> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let file_name = path
        .file_name()
        .context("Atomic destination must include a file name")?
        .to_string_lossy();

    loop {
        let sequence = STAGING_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(
            ".{file_name}.{}.{}.tmp",
            std::process::id(),
            sequence
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("Failed to create staged file '{}'", candidate.display())
                });
            }
        }
    }
}

/// What is at a path, without following links.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DiskStat {
    pub is_dir: bool,
    /// A symbolic link or another redirection (a Windows junction).
    pub is_link: bool,
    pub size: u64,
    pub modified_ns: u128,
}

fn disk_stat(meta: &std::fs::Metadata) -> DiskStat {
    #[cfg(windows)]
    let is_link = {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    };
    #[cfg(not(windows))]
    let is_link = meta.file_type().is_symlink();
    DiskStat {
        is_dir: meta.is_dir(),
        is_link,
        size: meta.len(),
        modified_ns: meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos()),
    }
}

/// The disk operations project sync needs. None of them emits a file event
/// (sync publishes its own, as remote changes) or checks the sandbox root
/// (sync validates its paths against the project itself).
impl LocalFsProvider {
    pub(crate) fn lstat(&self, path: &Path) -> Option<DiskStat> {
        std::fs::symlink_metadata(path).ok().map(|m| disk_stat(&m))
    }

    /// Whether there is certainly nothing at `path` (not merely unreadable).
    pub(crate) fn is_missing(&self, path: &Path) -> bool {
        matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    }

    /// The children of `dir` with their stats, in no particular order.
    pub(crate) fn scan_dir(&self, dir: &Path) -> Result<Vec<(String, DiskStat)>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            // A name that is not Unicode cannot travel.
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            // `DirEntry::metadata` does not follow links, and costs no extra
            // system call on Windows.
            let Ok(meta) = entry.metadata() else { continue };
            out.push((name, disk_stat(&meta)));
        }
        Ok(out)
    }

    /// Up to `len` bytes from `offset`.
    pub(crate) fn read_at(&self, path: &Path, offset: u64, len: usize) -> Result<Vec<u8>> {
        use std::io::{Read, Seek};
        let mut file = std::fs::File::open(path)?;
        file.seek(std::io::SeekFrom::Start(offset))?;
        let mut bytes = Vec::with_capacity(len);
        file.take(len as u64).read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// Write `bytes` at `offset`, creating the file and its folders.
    pub(crate) fn write_at(&self, path: &Path, offset: u64, bytes: &[u8]) -> Result<()> {
        use std::io::Seek;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        file.seek(std::io::SeekFrom::Start(offset))?;
        file.write_all(bytes)?;
        Ok(())
    }

    /// Create or replace a file with `bytes`, without flushing it.
    pub(crate) fn write_new(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        match std::fs::write(path, bytes) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                Ok(std::fs::write(path, bytes)?)
            }
            other => Ok(other?),
        }
    }

    /// `path` as the filesystem spells it.
    pub(crate) fn true_path(&self, path: &Path) -> Option<PathBuf> {
        std::fs::canonicalize(path).ok()
    }

    /// A file kept open for writing blocks into, created if need be.
    pub(crate) fn open_blocks(&self, path: &Path) -> Result<BlockFile> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Ok(BlockFile(
            OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?,
        ))
    }

    /// Flush an existing file to disk.
    pub(crate) fn sync_file(&self, path: &Path) -> Result<()> {
        OpenOptions::new().write(true).open(path)?.sync_all()?;
        Ok(())
    }

    /// Flush what was made, renamed or removed in a folder.
    #[cfg(unix)]
    fn sync_folder(&self, path: &Path) -> std::io::Result<()> {
        std::fs::File::open(path)?.sync_all()
    }

    /// Cut or extend an existing file to `len`, and flush it to disk.
    pub(crate) fn set_len_and_sync(&self, path: &Path, len: u64) -> Result<()> {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        file.set_len(len)?;
        file.sync_all()?;
        Ok(())
    }

    /// Atomically put the file `from` at `to`, replacing what is there. Not
    /// written through: the caller flushes the content before, and saves what
    /// records the move (written through, so ordered after it) afterwards.
    pub(crate) fn move_over(&self, from: &Path, to: &Path) -> Result<()> {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(from, to).with_context(|| format!("Failed to replace '{}'", to.display()))
    }

    /// Put a second copy of `from` at `to` (a hard link where possible).
    pub(crate) fn keep_copy(&self, from: &Path, to: &Path) -> Result<()> {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if std::fs::hard_link(from, to).is_err() {
            std::fs::copy(from, to)?;
        }
        Ok(())
    }

    pub(crate) fn remove_quietly(&self, path: &Path) -> Result<()> {
        std::fs::remove_file(path)?;
        Ok(())
    }

    /// Remove `dir` if it holds nothing.
    pub(crate) fn remove_dir_if_empty(&self, dir: &Path) -> bool {
        std::fs::remove_dir(dir).is_ok()
    }
}

#[cfg(windows)]
fn staging_path_conflicts(candidate: &Path, destination: &Path) -> bool {
    candidate
        .to_string_lossy()
        .eq_ignore_ascii_case(&destination.to_string_lossy())
}

#[cfg(not(windows))]
fn staging_path_conflicts(candidate: &Path, destination: &Path) -> bool {
    candidate == destination
}

#[cfg(unix)]
fn publish_new_file(staged_path: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::hard_link(staged_path, destination)
}

#[cfg(unix)]
fn replace_file(staged_path: &Path, destination: &Path, _through: bool) -> std::io::Result<()> {
    std::fs::rename(staged_path, destination)
}

#[cfg(windows)]
const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
#[cfg(windows)]
const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
#[cfg(windows)]
const ERROR_ACCESS_DENIED: i32 = 5;
#[cfg(windows)]
const ERROR_SHARING_VIOLATION: i32 = 32;
/// The pauses between tries to replace a held file double up to this, about a
/// second in all.
#[cfg(windows)]
const LONGEST_PAUSE: Duration = Duration::from_millis(512);

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    #[link_name = "MoveFileExW"]
    fn move_file_ex_w(existing_file_name: *const u16, new_file_name: *const u16, flags: u32)
        -> i32;
}

#[cfg(windows)]
fn publish_new_file(staged_path: &Path, destination: &Path) -> std::io::Result<()> {
    move_file_ex(staged_path, destination, false, true)
}

/// `through`: not back before it is on the disk.
#[cfg(windows)]
fn replace_file(staged_path: &Path, destination: &Path, through: bool) -> std::io::Result<()> {
    move_file_ex(staged_path, destination, true, through)
}

#[cfg(windows)]
fn move_file_ex(
    staged_path: &Path,
    destination: &Path,
    replace: bool,
    through: bool,
) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt as _;

    let staged_path = staged_path.canonicalize()?;
    let destination_parent = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    let destination_path = destination_parent.join(destination.file_name().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Destination has no file name",
        )
    })?);

    let encode_path = |path: &Path| -> std::io::Result<Vec<u16>> {
        let mut encoded: Vec<u16> = path.as_os_str().encode_wide().collect();
        if encoded.contains(&0) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Windows path contains an embedded NUL",
            ));
        }
        encoded.push(0);
        Ok(encoded)
    };
    let staged_path = encode_path(&staged_path)?;
    let destination = encode_path(&destination_path)?;

    let flag = |wanted: bool, flag: u32| if wanted { flag } else { 0 };
    let flags = flag(through, MOVEFILE_WRITE_THROUGH) | flag(replace, MOVEFILE_REPLACE_EXISTING);
    // Windows refuses to replace a file while anything has it open, a reader
    // that shares deletion too. Viewers, indexers and virus scanners hold one
    // for a moment, so a refused replacement is tried again before it is lost.
    // A read-only destination is refused with the same code and stays so.
    let mut pause = Duration::from_millis(1);
    loop {
        let result = unsafe { move_file_ex_w(staged_path.as_ptr(), destination.as_ptr(), flags) };
        if result != 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        let held = matches!(
            error.raw_os_error(),
            Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
        );
        if !(replace && held) || pause > LONGEST_PAUSE || is_read_only_file(&destination_path) {
            return Err(error);
        }
        std::thread::sleep(pause);
        pause *= 2;
    }
}

/// Whether the file at `path` has the read-only attribute. Asked only after a
/// refusal, so a replacement that works costs no extra call.
#[cfg(windows)]
fn is_read_only_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.permissions().readonly())
}

#[cfg(not(any(unix, windows)))]
fn publish_new_file(staged_path: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::hard_link(staged_path, destination)
}

#[cfg(not(any(unix, windows)))]
fn replace_file(staged_path: &Path, destination: &Path, _through: bool) -> std::io::Result<()> {
    std::fs::rename(staged_path, destination)
}

/// The files handed out to be mapped ([`FsProvider::open_disk_file`]). Writing
/// one in place would change what its readers see, and shortening it would take
/// their pages away: a new file takes its name instead, and they keep the old.
/// Windows refuses such a write itself ([`is_mapped`]); elsewhere the files are
/// remembered. One entry a file, for the session.
#[cfg(unix)]
mod handed_out {
    use std::collections::HashSet;
    use std::os::unix::fs::MetadataExt as _;
    use std::path::Path;

    static FILES: parking_lot::Mutex<Option<HashSet<(u64, u64)>>> = parking_lot::Mutex::new(None);

    pub(super) fn add(file: &std::fs::File) {
        if let Ok(meta) = file.metadata() {
            FILES
                .lock()
                .get_or_insert_with(HashSet::new)
                .insert((meta.dev(), meta.ino()));
        }
    }

    pub(super) fn contains(path: &Path) -> bool {
        let files = FILES.lock();
        files.as_ref().is_some_and(|files| {
            std::fs::metadata(path).is_ok_and(|meta| files.contains(&(meta.dev(), meta.ino())))
        })
    }
}

/// Whether `path` may be mapped, so that a write must replace it.
fn may_be_mapped(path: &Path) -> bool {
    #[cfg(unix)]
    return handed_out::contains(path);
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

/// Whether a write failed because something has the file mapped
/// (`ERROR_USER_MAPPED_FILE`).
fn is_mapped(error: &std::io::Error) -> bool {
    cfg!(windows) && error.raw_os_error() == Some(1224)
}

/// See [`LocalFsProvider::open_blocks`].
pub(crate) struct BlockFile(std::fs::File);

impl BlockFile {
    pub fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        use std::io::Seek;
        self.0.seek(std::io::SeekFrom::Start(offset))?;
        self.0.write_all(bytes)?;
        Ok(())
    }
}

impl Default for LocalFsProvider {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether the system starts this file as a program.
#[cfg(unix)]
fn is_program(_: &Path, metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    metadata.permissions().mode() & 0o111 != 0
}

/// Whether the system starts this file as a program: Windows goes by the name.
#[cfg(not(unix))]
fn is_program(path: &Path, _: &std::fs::Metadata) -> bool {
    let extension = path.extension().and_then(|extension| extension.to_str());
    extension.is_some_and(|extension| {
        ["exe", "com", "bat", "cmd"]
            .iter()
            .any(|program| extension.eq_ignore_ascii_case(program))
    })
}

impl FsProvider for LocalFsProvider {
    fn read_file(&self, path: &Path) -> Result<Vec<u8>> {
        self.check_read_allowed(path)?;
        Ok(std::fs::read(path)?)
    }

    fn read_file_prefix(&self, path: &Path, len: usize) -> Result<Vec<u8>> {
        use std::io::Read;

        self.check_read_allowed(path)?;
        let mut file = std::fs::File::open(path)?;
        let mut bytes = vec![0; len];
        let read = file.read(&mut bytes)?;
        bytes.truncate(read);
        Ok(bytes)
    }

    fn write_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.check_write_allowed(path)?;
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p)?;
        }
        if may_be_mapped(path) {
            return self.replace_whole(path, content);
        }
        let result = match std::fs::write(path, content) {
            // A reader keeps the old contents; the name gets the new file.
            Err(error) if is_mapped(&error) => {
                return self.replace_whole(path, content);
            }
            result => result.map_err(Into::into),
        };
        if result.is_ok() {
            events::emit(path.to_path_buf(), FsChangeKind::Modified);
        }
        result
    }

    fn write_file_atomically(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.replace_whole(path, content)
    }

    fn change_files(&self, write: &[(PathBuf, &[u8])], delete: &[PathBuf]) -> Result<()> {
        self.change_files_impl(write, delete)
    }

    fn create_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.create_file_exclusive(path, content)
    }

    fn create_executable_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.create_executable_file_exclusive(path, content)
    }

    fn append_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.check_write_allowed(path)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        file.write_all(content)?;
        events::emit(path.to_path_buf(), FsChangeKind::Modified);
        Ok(())
    }

    fn link(&self, from: &Path, to: &Path) -> Result<()> {
        self.check_read_allowed(from)?;
        self.check_write_allowed(to)?;
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Another volume, or a file system without hard links: a copy.
        if std::fs::hard_link(from, to).is_err() {
            std::fs::copy(from, to)?;
        }
        events::emit(to.to_path_buf(), FsChangeKind::Modified);
        Ok(())
    }

    fn copy(&self, from: &Path, to: &Path) -> Result<()> {
        self.check_read_allowed(from)?;
        self.check_write_allowed(to)?;
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if may_be_mapped(to) {
            return self.replace_whole(to, &std::fs::read(from)?);
        }
        match std::fs::copy(from, to) {
            Err(error) if is_mapped(&error) => {
                return self.replace_whole(to, &std::fs::read(from)?);
            }
            result => result?,
        };
        events::emit(to.to_path_buf(), FsChangeKind::Modified);
        Ok(())
    }

    fn open_read(&self, path: &Path) -> Result<Box<dyn super::ReadSeek>> {
        self.check_read_allowed(path)?;
        Ok(Box::new(std::fs::File::open(path)?))
    }

    fn open_read_streams(&self, _path: &Path) -> bool {
        true
    }

    fn open_disk_file(&self, path: &Path) -> Option<std::fs::File> {
        self.check_read_allowed(path).ok()?;
        let file = std::fs::File::open(path).ok()?;
        #[cfg(unix)]
        handed_out::add(&file);
        Some(file)
    }

    fn open_write_stream(&self, path: &Path) -> Result<Option<Box<dyn Write + Send>>> {
        self.check_write_allowed(path)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if may_be_mapped(path) {
            return Ok(None);
        }
        let file = match std::fs::File::create(path) {
            // Buffered, then written by `write_file`, which replaces the file.
            Err(error) if is_mapped(&error) => return Ok(None),
            file => file?,
        };
        Ok(Some(Box::new(std::io::BufWriter::new(file))))
    }

    fn delete_path(&self, path: &Path) -> Result<()> {
        self.check_write_allowed(path)?;
        if path.is_dir() {
            std::fs::remove_dir_all(path)?;
        } else {
            std::fs::remove_file(path)?;
        }
        events::emit(path.to_path_buf(), FsChangeKind::Deleted);
        Ok(())
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.check_write_allowed(from)?;
        self.check_write_allowed(to)?;
        let result = std::fs::rename(from, to).map_err(Into::into);
        if result.is_ok() {
            events::emit_move(
                from.to_path_buf(),
                to.to_path_buf(),
                events::FsEventSource::Local,
            );
        }
        result
    }

    fn list_dir(&self, path: &Path) -> Result<Vec<FsEntry>> {
        self.check_read_allowed(path)?;
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs());
            entries.push(FsEntry {
                name: entry.file_name().to_string_lossy().into_owned(),
                is_dir: meta.is_dir(),
                size: meta.len(),
                modified,
            });
        }
        Ok(entries)
    }

    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.check_write_allowed(path)?;
        let result = std::fs::create_dir_all(path).map_err(Into::into);
        if result.is_ok() {
            events::emit(path.to_path_buf(), FsChangeKind::Created);
        }
        result
    }

    fn exists(&self, path: &Path) -> Result<bool> {
        // If path escapes the root, report it as non-existent to avoid
        // leaking information about files outside the sandbox.
        if self.check_read_allowed(path).is_err() {
            return Ok(false);
        }
        Ok(path.exists())
    }

    fn metadata(&self, path: &Path) -> Result<FsMetadata> {
        self.check_read_allowed(path)?;
        let m = std::fs::metadata(path)?;
        let since_epoch = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        Ok(FsMetadata {
            is_dir: m.is_dir(),
            size: m.len(),
            modified: since_epoch.map(|d| d.as_secs()),
            modified_ns: since_epoch.map(|d| d.as_nanos()),
        })
    }

    fn canonicalize(&self, path: &Path) -> Result<PathBuf> {
        self.check_read_allowed(path)?;
        path.canonicalize()
            .with_context(|| format!("Failed to canonicalize '{}'", path.display()))
    }

    fn access(&self, path: &Path) -> Result<FsAccess> {
        self.check_read_allowed(path)?;
        let metadata = std::fs::metadata(path)?;
        let may_write = self.check_write_allowed(path).is_ok();
        if !metadata.is_file() {
            return Ok(FsAccess {
                readable: std::fs::read_dir(path).is_ok(),
                writable: may_write && !metadata.permissions().readonly(),
                executable: false,
            });
        }
        // Asked by opening it: only the system knows what each user may do.
        let opens = |options: &mut std::fs::OpenOptions| options.open(path).is_ok();
        Ok(FsAccess {
            readable: opens(std::fs::OpenOptions::new().read(true)),
            writable: may_write && opens(std::fs::OpenOptions::new().write(true)),
            executable: is_program(path, &metadata),
        })
    }

    fn is_symlink(&self, path: &Path) -> Result<bool> {
        self.check_read_allowed(path)?;
        let metadata = std::fs::symlink_metadata(path)
            .with_context(|| format!("Failed to inspect link metadata for '{}'", path.display()))?;

        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt as _;

            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
            Ok(metadata.file_type().is_symlink()
                || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
        }

        #[cfg(not(windows))]
        {
            Ok(metadata.file_type().is_symlink())
        }
    }

    fn is_remote(&self) -> bool {
        false
    }

    fn permits_local_executable_writes(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_file_is_exclusive() {
        let temp = tempfile::tempdir().expect("create temp directory");
        let provider =
            LocalFsProvider::with_root(temp.path().to_path_buf()).expect("create local provider");
        let path = temp.path().join("exclusive.txt");

        provider.create_file(&path, b"first").expect("create file");
        assert!(provider.create_file(&path, b"second").is_err());
        assert_eq!(std::fs::read(path).expect("read file"), b"first");
    }

    #[test]
    fn executable_creation_is_exclusive() {
        let temp = tempfile::tempdir().expect("create temp directory");
        let provider =
            LocalFsProvider::with_root(temp.path().to_path_buf()).expect("create local provider");
        let path = temp.path().join("pre-commit");
        std::fs::write(&path, b"existing").expect("write existing file");

        assert!(provider
            .create_executable_file(&path, b"replacement")
            .is_err());
        assert_eq!(std::fs::read(path).expect("read file"), b"existing");
        assert_eq!(
            std::fs::read_dir(temp.path())
                .expect("read temp directory")
                .count(),
            1
        );
    }

    #[test]
    fn access_is_what_the_file_allows_now() {
        let temp = tempfile::tempdir().unwrap();
        let provider = LocalFsProvider::new();
        let file = temp.path().join("notes.txt");
        std::fs::write(&file, b"x").unwrap();
        let access = |file: &Path| provider.access(file).unwrap();
        let all = FsAccess {
            writable: true,
            ..FsAccess::READ_ONLY
        };
        assert_eq!((access(&file), access(temp.path())), (all, all));
        assert!(provider.access(&temp.path().join("nothing")).is_err());

        let before = std::fs::metadata(&file).unwrap().permissions();
        let mut locked = before.clone();
        locked.set_readonly(true);
        std::fs::set_permissions(&file, locked).unwrap();
        // Some users, such as root, write to it all the same.
        let writable = OpenOptions::new().append(true).open(&file).is_ok();
        assert_eq!(access(&file).writable, writable);
        std::fs::set_permissions(&file, before).unwrap();

        let program = temp.path().join("run.bat");
        provider.create_executable_file(&program, b"x").unwrap();
        assert!(access(&program).executable);
        // Asking changed nothing.
        assert_eq!(std::fs::read(&file).unwrap(), b"x");
    }

    /// Neither by `..` nor through a link, whatever is asked.
    #[test]
    fn a_rooted_provider_shows_nothing_outside() {
        let temp = tempfile::tempdir().expect("create temp directory");
        let root = temp.path().join("root");
        std::fs::create_dir(&root).expect("create the root");
        std::fs::write(root.join("own"), b"own").expect("write a file inside");
        let outside = temp.path().join("outside");
        std::fs::create_dir(&outside).expect("create a folder outside");
        std::fs::write(outside.join("secret"), b"secret").expect("write a file outside");
        let provider = LocalFsProvider::with_root(root.clone()).expect("create local provider");

        let mut ways = vec![outside.clone(), root.join("../outside")];
        if cfg!(unix) {
            #[cfg(unix)]
            std::os::unix::fs::symlink(&outside, root.join("link")).expect("make a link");
            ways.push(root.join("link"));
        }
        for way in ways {
            let secret = way.join("secret");
            assert!(provider.read_file(&secret).is_err(), "{way:?}");
            assert!(provider.read_file_prefix(&secret, 2).is_err());
            assert!(provider.open_read(&secret).is_err());
            assert!(provider.open_disk_file(&secret).is_none());
            assert!(provider.metadata(&secret).is_err());
            assert!(provider.canonicalize(&secret).is_err());
            assert!(provider.is_symlink(&secret).is_err());
            assert!(!provider.exists(&secret).expect("an answer"));
            assert!(provider.list_dir(&way).is_err());
            let copy = root.join("copy");
            assert!(provider.copy(&secret, &copy).is_err());
            assert!(provider.link(&secret, &copy).is_err());
            assert!(!copy.exists());

            assert!(provider.write_file(&secret, b"x").is_err());
            assert!(provider.write_file_atomically(&secret, b"x").is_err());
            assert!(provider.append_file(&secret, b"x").is_err());
            assert!(provider.create_file(&way.join("new"), b"x").is_err());
            assert!(provider.open_write_stream(&secret).is_err());
            assert!(provider.create_dir_all(&way.join("new")).is_err());
            assert!(provider
                .rename(&root.join("own"), &way.join("new"))
                .is_err());
            assert!(provider.rename(&secret, &copy).is_err());
            assert!(provider.delete_path(&secret).is_err());
        }
        assert_eq!(
            std::fs::read(outside.join("secret")).expect("it is still there"),
            b"secret"
        );
        assert_eq!(std::fs::read_dir(&outside).expect("list it").count(), 1);
        assert_eq!(
            provider.read_file(&root.join("own")).expect("inside"),
            b"own"
        );
        assert_eq!(
            provider
                .read_file_prefix(&root.join("own"), 2)
                .expect("inside"),
            b"ow"
        );
        assert!(provider.exists(&root.join("own")).expect("inside"));
    }

    #[test]
    fn rooted_provider_rejects_relative_write_paths() {
        let temp = tempfile::tempdir().expect("create temp directory");
        let provider =
            LocalFsProvider::with_root(temp.path().to_path_buf()).expect("create local provider");

        assert!(provider
            .write_file(Path::new("relative.txt"), b"x")
            .is_err());
        assert!(provider.create_dir_all(Path::new("relative-dir")).is_err());
        assert_eq!(
            std::fs::read_dir(temp.path())
                .expect("read temp directory")
                .count(),
            0
        );
    }

    #[cfg(windows)]
    #[test]
    fn atomic_write_waits_for_a_reader_of_the_old_file() {
        let temp = tempfile::tempdir().expect("create temp directory");
        let provider =
            LocalFsProvider::with_root(temp.path().to_path_buf()).expect("create local provider");
        let path = temp.path().join("thumbnail.png");
        std::fs::write(&path, b"old").expect("write existing file");

        let reader = std::fs::File::open(&path).expect("open existing file");
        let closing = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            drop(reader);
        });
        provider
            .write_file_atomically(&path, b"new")
            .expect("replace file once the reader closed it");
        closing.join().expect("reader thread");

        assert_eq!(std::fs::read(&path).expect("read replaced file"), b"new");
    }

    #[cfg(windows)]
    #[test]
    fn atomic_write_over_a_read_only_file_fails_at_once() {
        let temp = tempfile::tempdir().expect("create temp directory");
        let provider =
            LocalFsProvider::with_root(temp.path().to_path_buf()).expect("create local provider");
        let path = temp.path().join("locked.toml");
        std::fs::write(&path, b"old").expect("write existing file");
        let writable = std::fs::metadata(&path).expect("metadata").permissions();
        let mut read_only = writable.clone();
        read_only.set_readonly(true);
        std::fs::set_permissions(&path, read_only).expect("make read-only");

        let started = std::time::Instant::now();
        let result = provider.write_file_atomically(&path, b"new");
        let took = started.elapsed();
        // Before the asserts, so the temporary folder can always be removed.
        std::fs::set_permissions(&path, writable).expect("make writable");

        result.expect_err("a read-only file is not replaced");
        // The pauses for a held file add up to about a second.
        assert!(took < std::time::Duration::from_millis(500), "{took:?}");
        assert_eq!(std::fs::read(&path).expect("read kept file"), b"old");
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_goes_through_a_link_and_keeps_the_permissions() {
        use std::os::unix::fs::PermissionsExt as _;
        let temp = tempfile::tempdir().expect("create temp directory");
        let provider =
            LocalFsProvider::with_root(temp.path().to_path_buf()).expect("create local provider");
        let (file, link) = (temp.path().join("run.sh"), temp.path().join("link.sh"));
        std::fs::write(&file, b"old").expect("write existing file");
        let executable = std::fs::Permissions::from_mode(0o750);
        std::fs::set_permissions(&file, executable).expect("make executable");
        std::os::unix::fs::symlink(&file, &link).expect("link to it");

        provider
            .write_file_atomically(&link, b"new")
            .expect("replace file");

        let link = std::fs::symlink_metadata(&link).expect("metadata");
        assert!(link.is_symlink());
        assert_eq!(std::fs::read(&file).expect("read replaced file"), b"new");
        let mode = std::fs::metadata(&file)
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o750);

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o440))
            .expect("make read-only");
        assert!(provider.write_file_atomically(&file, b"newer").is_err());
        assert_eq!(std::fs::read(&file).expect("read kept file"), b"new");
    }

    #[test]
    fn flushing_a_file_fails_when_there_is_none_to_flush() {
        let temp = tempfile::tempdir().expect("create temp directory");
        let provider = LocalFsProvider::new();
        let file = temp.path().join("staged");

        assert!(provider.sync_file(&file).is_err());
        assert!(!file.exists());
        std::fs::write(&file, b"x").expect("write a file");
        provider.sync_file(&file).expect("flush it");
        assert_eq!(std::fs::read(&file).expect("read it"), b"x");
    }

    #[cfg(unix)]
    #[test]
    fn flushing_a_folder_says_when_it_could_not() {
        let temp = tempfile::tempdir().expect("create temp directory");
        let provider = LocalFsProvider::new();

        let error = provider
            .sync_folder(&temp.path().join("nothing"))
            .expect_err("there is no such folder");
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        provider.sync_folder(temp.path()).expect("flush a folder");
    }

    #[test]
    fn atomic_write_replaces_existing_file_without_staging_artifacts() {
        let temp = tempfile::tempdir().expect("create temp directory");
        let provider =
            LocalFsProvider::with_root(temp.path().to_path_buf()).expect("create local provider");
        let path = temp.path().join("settings.toml");
        std::fs::write(&path, b"old").expect("write existing file");

        provider
            .write_file_atomically(&path, b"new")
            .expect("replace file");

        assert_eq!(std::fs::read(&path).expect("read replaced file"), b"new");
        let entries = std::fs::read_dir(temp.path())
            .expect("read temp directory")
            .map(|entry| entry.expect("read entry").file_name())
            .collect::<Vec<_>>();
        assert_eq!(
            entries,
            vec![path.file_name().expect("file name").to_os_string()]
        );
    }
}
