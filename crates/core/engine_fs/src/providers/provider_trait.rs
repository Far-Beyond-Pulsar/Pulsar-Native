//! Filesystem provider abstraction
//!
//! The `FsProvider` trait decouples the engine from any single filesystem
//! backend, letting the same editor code work transparently against a local
//! disk *or* a remote `pulsar-studio` server.

use anyhow::Result;
use std::path::{Path, PathBuf};

/// Directories that hold build output, VCS metadata or tool caches, never
/// assets: a project manifest skips them and the file index never holds
/// anything inside one. A cargo build writes tens of thousands of files under
/// `target/`; following them is what froze the editor during a build.
pub const UNINDEXED_DIRS: &[&str] = &[
    "target",
    ".git",
    ".svn",
    ".hg",
    "node_modules",
    ".cache",
    ".gradle",
];

/// What the engine generates in a project, as `(folder, folder in it)`: a
/// mirror of the engine and its plugins, the crates of the game, and the files
/// of its packages. An asset copied
/// there has the id of its original, and an id two files claim finds neither.
const GENERATED_DIRS: &[(&str, &str)] = &[
    (".pulsar", "sdk"),
    (".pulsar", "build"),
    // The fetched packages, shown under `plugins/`: indexed once, there.
    (".pulsar", "packages"),
    // Copies of the whole project made before an engine upgrade.
    (".pulsar", "backups"),
];

/// Whether `dir` is a directory a project manifest leaves out: one of
/// [`UNINDEXED_DIRS`] by its name, or one the project's build generates.
pub fn is_unindexed(dir: &Path) -> bool {
    let name = |path: &Path| path.file_name().map(|n| n.to_string_lossy().into_owned());
    let Some(own) = name(dir) else {
        return false;
    };
    is_unindexed_dir(&own)
        || dir
            .parent()
            .and_then(name)
            .is_some_and(|parent| GENERATED_DIRS.contains(&(parent.as_str(), own.as_str())))
}

/// Whether a directory named `name` is one of [`UNINDEXED_DIRS`].
pub fn is_unindexed_dir(name: &str) -> bool {
    UNINDEXED_DIRS.contains(&name)
}

// ── Data types ─────────────────────────────────────────────────────────────────

/// A single entry returned by [`FsProvider::list_dir`].
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FsEntry {
    /// Filename without any parent path components.
    pub name: String,
    /// Whether this entry is a directory.
    pub is_dir: bool,
    /// Size in bytes; `0` for directories.
    pub size: u64,
    /// Last-modified time as a Unix timestamp (seconds since epoch).
    pub modified: Option<u64>,
}

/// Lightweight metadata for a single path.
#[derive(Debug, Clone)]
pub struct FsMetadata {
    pub is_dir: bool,
    pub size: u64,
    /// Last modified, in whole seconds since the Unix epoch.
    pub modified: Option<u64>,
    /// Last modified in nanoseconds since the Unix epoch, when the provider
    /// knows it that precisely (the local disk does): for change detection
    /// that must see two writes within one second.
    pub modified_ns: Option<u128>,
}

impl FsMetadata {
    /// The modification time at the best precision known, in nanoseconds
    /// since the Unix epoch.
    pub fn modified_nanos(&self) -> Option<u128> {
        self.modified_ns
            .or_else(|| self.modified.map(|secs| u128::from(secs) * 1_000_000_000))
    }
}

/// What this program may do with a file or folder ([`FsProvider::access`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FsAccess {
    pub readable: bool,
    pub writable: bool,
    /// Whether the system would start the file as a program. Never of a folder.
    pub executable: bool,
}

impl FsAccess {
    pub const READ_ONLY: Self = Self {
        readable: true,
        writable: false,
        executable: false,
    };
}

/// Flat file manifest entry (for whole-project tree scans).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ManifestEntry {
    /// Path relative to the project workspace root, using forward slashes.
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<u64>,
}

/// A readable, seekable stream over one file ([`FsProvider::open_read`]).
pub trait ReadSeek: std::io::Read + std::io::Seek + Send {}

impl<T: std::io::Read + std::io::Seek + Send> ReadSeek for T {}

/// A stream that writes one file ([`crate::virtual_fs::open_write`]). What
/// was written becomes the file when [`finish`](Self::finish) returns `Ok`; a
/// writer dropped without it may leave nothing (a buffering provider) or a
/// partial file (a local one), so callers finish every writer they open.
pub struct FsWriter {
    inner: WriterInner,
}

enum WriterInner {
    /// Writes straight to an open file.
    Direct(Box<dyn std::io::Write + Send>),
    /// Writes a staging file that `commit` puts in place at the end.
    Staged {
        stream: Box<dyn std::io::Write + Send>,
        commit: Box<dyn FnOnce() -> Result<()> + Send>,
    },
    /// Collects the bytes and hands them to `commit` at the end.
    Buffered {
        bytes: Vec<u8>,
        commit: Box<dyn FnOnce(Vec<u8>) -> Result<()> + Send>,
    },
}

impl FsWriter {
    /// A writer over an open stream (a local file).
    pub fn direct(stream: Box<dyn std::io::Write + Send>) -> Self {
        Self {
            inner: WriterInner::Direct(stream),
        }
    }

    /// A writer into a staging file that `commit` moves into place.
    pub fn staged(
        stream: Box<dyn std::io::Write + Send>,
        commit: impl FnOnce() -> Result<()> + Send + 'static,
    ) -> Self {
        Self {
            inner: WriterInner::Staged {
                stream,
                commit: Box::new(commit),
            },
        }
    }

    /// A writer that collects the bytes and stores them with `commit`.
    pub fn buffered(commit: impl FnOnce(Vec<u8>) -> Result<()> + Send + 'static) -> Self {
        Self {
            inner: WriterInner::Buffered {
                bytes: Vec::new(),
                commit: Box::new(commit),
            },
        }
    }

    /// Flush and store the file.
    pub fn finish(self) -> Result<()> {
        match self.inner {
            WriterInner::Direct(mut stream) => Ok(stream.flush()?),
            WriterInner::Staged { mut stream, commit } => {
                stream.flush()?;
                drop(stream);
                commit()
            }
            WriterInner::Buffered { bytes, commit } => commit(bytes),
        }
    }
}

impl std::io::Write for FsWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match &mut self.inner {
            WriterInner::Direct(stream) | WriterInner::Staged { stream, .. } => stream.write(buf),
            WriterInner::Buffered { bytes, .. } => {
                bytes.extend_from_slice(buf);
                Ok(buf.len())
            }
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match &mut self.inner {
            WriterInner::Direct(stream) | WriterInner::Staged { stream, .. } => stream.flush(),
            WriterInner::Buffered { .. } => Ok(()),
        }
    }
}

// ── Trait ──────────────────────────────────────────────────────────────────────

/// Backend-agnostic filesystem interface.
///
/// All operations are **synchronous** so they can be called from any context
/// without requiring an async runtime. Implementations must be
/// `Send + Sync + 'static` so they can live in the
/// [`crate::virtual_fs`] global.
pub trait FsProvider: Send + Sync + 'static {
    // ── Core I/O ─────────────────────────────────────────────────────────────

    /// Read the full contents of a file.
    fn read_file(&self, path: &Path) -> Result<Vec<u8>>;

    /// Read up to `len` bytes from the beginning of a file.
    ///
    /// Providers with ranged reads should override this. The fallback keeps
    /// older providers compatible, while local providers avoid loading large
    /// payloads when an asset header is sufficient.
    fn read_file_prefix(&self, path: &Path, len: usize) -> Result<Vec<u8>> {
        let mut bytes = self.read_file(path)?;
        bytes.truncate(len);
        Ok(bytes)
    }

    /// Overwrite (or create) a file with `content`.
    fn write_file(&self, path: &Path, content: &[u8]) -> Result<()>;

    /// Atomically replace `path` with `content`.
    ///
    /// Providers that cannot guarantee same-filesystem atomic replacement must
    /// reject this operation instead of falling back to a partial write.
    fn write_file_atomically(&self, path: &Path, _content: &[u8]) -> Result<()> {
        anyhow::bail!(
            "Filesystem provider '{}' does not support atomic writes at '{}'",
            self.label(),
            path.display()
        )
    }

    /// Replace each file of `write` atomically with its content, then remove those
    /// of `delete` that are there.
    ///
    /// If it stops anywhere, by a loss of power too, each file is as it was or as
    /// it is to be. Once it is back, whatever is changed after it cannot be on the
    /// disk without all of this. A provider for local files keeps to that as far as
    /// the file system does: on Windows, a file that was removed can come back after
    /// a loss of power anywhere but on a local NTFS disk. After an error some of it
    /// may be done.
    fn change_files(&self, write: &[(PathBuf, &[u8])], delete: &[PathBuf]) -> Result<()> {
        for (path, content) in write {
            self.write_file_atomically(path, content)?;
        }
        for path in delete {
            if self.exists(path)? {
                self.delete_path(path)?;
            }
        }
        Ok(())
    }

    /// Create `path` with `content`, failing if it already exists.
    fn create_file(&self, path: &Path, content: &[u8]) -> Result<()>;

    /// Create an executable file, failing if it already exists.
    ///
    /// The destination must not become executable until the complete content
    /// has been written successfully.
    ///
    /// Providers that cannot preserve executable permissions must reject this
    /// operation instead of silently creating a non-executable file.
    fn create_executable_file(&self, path: &Path, _content: &[u8]) -> Result<()> {
        anyhow::bail!(
            "Filesystem provider '{}' does not support executable files at '{}'",
            self.label(),
            path.display()
        )
    }

    /// Add `content` to the end of a file, creating it if needed.
    ///
    /// The fallback reads and rewrites the whole file; local providers append
    /// in place.
    fn append_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        let mut bytes = if self.exists(path)? {
            self.read_file(path)?
        } else {
            Vec::new()
        };
        bytes.extend_from_slice(content);
        self.write_file(path, &bytes)
    }

    /// Copy the file `from` to `to`, replacing `to`.
    fn copy(&self, from: &Path, to: &Path) -> Result<()> {
        let bytes = self.read_file(from)?;
        self.write_file(to, &bytes)
    }

    /// Put the file `from` at `to` as well, without a second copy of its
    /// bytes where the provider can; changing one in place changes the other.
    fn link(&self, from: &Path, to: &Path) -> Result<()> {
        self.copy(from, to)
    }

    /// Open a file for streamed reading (large assets, archives).
    ///
    /// The fallback reads the whole file into memory.
    fn open_read(&self, path: &Path) -> Result<Box<dyn ReadSeek>> {
        Ok(Box::new(std::io::Cursor::new(self.read_file(path)?)))
    }

    /// Whether [`Self::open_read`] of `path` reads it where it lies, a range
    /// at a time, rather than holding the whole file in memory: what a reader
    /// that opens a large file again for each range asks first.
    fn open_read_streams(&self, _path: &Path) -> bool {
        false
    }

    /// The file on this machine's disk that holds exactly the bytes of `path`,
    /// opened for reading, for a reader that maps it. `None` when there is no
    /// such file (a remote project, a packed file): read it instead.
    fn open_disk_file(&self, _path: &Path) -> Option<std::fs::File> {
        None
    }

    /// Open `path` (created or truncated) as a stream when the provider can
    /// write in place, else `None`, and [`crate::virtual_fs::open_write`]
    /// buffers and writes the file when it is finished.
    fn open_write_stream(&self, _path: &Path) -> Result<Option<Box<dyn std::io::Write + Send>>> {
        Ok(None)
    }

    /// Delete a file, or recursively remove a directory.
    fn delete_path(&self, path: &Path) -> Result<()>;

    /// Rename / move `from` to `to`.
    fn rename(&self, from: &Path, to: &Path) -> Result<()>;

    // ── Directory operations ──────────────────────────────────────────────────

    /// List immediate children of a directory.
    fn list_dir(&self, path: &Path) -> Result<Vec<FsEntry>>;

    /// Recursively create `path` and all missing parents.
    fn create_dir_all(&self, path: &Path) -> Result<()>;

    // ── Metadata ─────────────────────────────────────────────────────────────

    /// Return `true` if `path` exists.
    fn exists(&self, path: &Path) -> Result<bool>;

    /// Return basic metadata about `path`.
    fn metadata(&self, path: &Path) -> Result<FsMetadata>;

    /// What this program may do with `path`, which is there.
    ///
    /// The fallback is for providers that keep no permissions: everything is
    /// read and written, and nothing is a program.
    fn access(&self, path: &Path) -> Result<FsAccess> {
        self.metadata(path)?;
        Ok(FsAccess {
            writable: true,
            ..FsAccess::READ_ONLY
        })
    }

    /// Resolve `path` to its canonical absolute form.
    fn canonicalize(&self, path: &Path) -> Result<PathBuf> {
        anyhow::bail!(
            "Filesystem provider '{}' does not support canonical paths for '{}'",
            self.label(),
            path.display()
        )
    }

    /// Inspect `path` without following it and report filesystem redirections.
    ///
    /// Local implementations treat symbolic links and Windows reparse points,
    /// including junctions, as redirections.
    fn is_symlink(&self, path: &Path) -> Result<bool> {
        anyhow::bail!(
            "Filesystem provider '{}' does not support link inspection for '{}'",
            self.label(),
            path.display()
        )
    }

    // ── Full-project manifest ─────────────────────────────────────────────────

    /// Return a flat list of every file and directory under `path`.
    ///
    /// The *default* implementation recursively calls [`Self::list_dir`]; remote
    /// providers override this to issue a single network round-trip.
    fn manifest(&self, path: &Path) -> Result<Vec<ManifestEntry>> {
        let mut out = Vec::new();
        self.manifest_recursive(path, path, &mut out)?;
        Ok(out)
    }

    // ── Descriptor ───────────────────────────────────────────────────────────

    /// Whether this provider serves a remote filesystem.
    fn is_remote(&self) -> bool {
        false
    }

    /// Whether this provider permits locally configured executable content.
    ///
    /// This is a security-sensitive capability and therefore defaults to
    /// denied. Only providers that represent the local machine should opt in.
    fn permits_local_executable_writes(&self) -> bool {
        false
    }

    /// Short human-readable label shown in the file manager toolbar.
    fn label(&self) -> &str {
        "Local"
    }

    // ── Private helper (default impl) ─────────────────────────────────────────
    #[doc(hidden)]
    fn manifest_recursive(
        &self,
        root: &Path,
        dir: &Path,
        out: &mut Vec<ManifestEntry>,
    ) -> Result<()> {
        for entry in self.list_dir(dir)? {
            // Skip build artifacts, VCS metadata, and other non-asset directories.
            // These can contain tens of thousands of files and have no assets.
            let child_path = dir.join(&entry.name);
            if entry.is_dir && is_unindexed(&child_path) {
                continue;
            }
            let rel = child_path
                .strip_prefix(root)
                .unwrap_or(&child_path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push(ManifestEntry {
                path: rel,
                is_dir: entry.is_dir,
                size: entry.size,
                modified: entry.modified,
            });
            if entry.is_dir {
                self.manifest_recursive(root, &child_path, out)?;
            }
        }
        Ok(())
    }
}
