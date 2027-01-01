//! The files a cook ships, without holding what can be read again: an asset
//! is its length, its hash and where its bytes come from, so a project's
//! content need not fit in memory.
//!
//! [`AssetHashes`] remembers the hash of files that ship exactly as authored,
//! so that the next cook does not read those that did not change.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use engine_fs::virtual_fs;
use helio_textures::shipped_textures::Prepared;
use plugin_editor_api::file_types::{CookCallback, CookOutput, CookedFile};
use plugin_editor_api::{CookContext, CookOptimization};
use pulsar_content::pak::content_hash;
use pulsar_content::PakInput;
use serde::{Deserialize, Serialize};

use crate::secrets::{secret_in, Secret};
use crate::PackageError;

/// Every shipped file, content-relative.
pub(crate) type Content = BTreeMap<String, ShippedFile>;

/// One file of the game's content.
#[derive(Debug)]
pub(crate) struct ShippedFile {
    pub len: u64,
    /// [`content_hash`] of its bytes.
    pub hash: u128,
    /// What its bytes seem to hold that players should not get.
    pub secret: Option<Secret>,
    source: Source,
}

#[derive(Debug)]
enum Source {
    Held(Vec<u8>),
    /// A texture made ready for the GPU on another machine.
    Made(Vec<u8>),
    /// This file as it is.
    File(PathBuf),
    /// A texture made ready for the GPU, made again (read from the project's
    /// cache) when needed.
    Texture(Prepared),
    /// One of the files a cook handler makes, made again when needed.
    Cooked {
        cook: AssetCook,
        path: PathBuf,
    },
}

/// The cook of one asset: what its handler is called with.
#[derive(Clone, Debug)]
pub(crate) struct AssetCook {
    pub handler: CookCallback,
    pub project: PathBuf,
    pub source: PathBuf,
    /// The asset's content id.
    pub id: String,
    pub optimization: CookOptimization,
    pub again: CookedAgain,
}

/// The files not asked for yet of the asset that was last cooked again, by its
/// id: an asset of many files is not cooked once for each. One for all assets,
/// so that it never holds more than one.
#[derive(Clone, Debug, Default)]
pub(crate) struct CookedAgain(Arc<Mutex<Option<(String, Vec<CookedFile>)>>>);

impl AssetCook {
    pub fn run(&self) -> Result<CookOutput, PackageError> {
        (self.handler)(&CookContext {
            project_root: &self.project,
            source_path: &self.source,
            content_path: Path::new(&self.id),
            optimization: self.optimization,
        })
        .map_err(|error| PackageError::Cook(format!("asset {}: {error}", self.id)))
    }

    /// The file it makes at `path`, cooked again; `None` when it makes none
    /// there any more. Each file is given once for each cook.
    fn file_again(&self, path: &Path) -> Result<Option<CookedFile>, PackageError> {
        let mut again = self.again.0.lock().unwrap_or_else(PoisonError::into_inner);
        let left = again.take().filter(|(id, _)| *id == self.id);
        let mut files = left.map(|(_, files)| files).unwrap_or_default();
        let mut found = files.iter().position(|file| file.path == path);
        if found.is_none() {
            files = self.run()?.files;
            found = files.iter().position(|file| file.path == path);
        }
        let file = found.map(|index| files.swap_remove(index));
        if !files.is_empty() {
            *again = Some((self.id.clone(), files));
        }
        Ok(file)
    }

    /// Whether the asset ships as its source file, whatever that holds.
    pub fn is_copy(&self) -> bool {
        let copy: CookCallback = plugin_editor_api::file_types::copy_file_for_cook;
        std::ptr::fn_addr_eq(self.handler, copy)
    }
}

impl ShippedFile {
    pub fn held(bytes: Vec<u8>) -> Self {
        Self {
            len: bytes.len() as u64,
            hash: content_hash(&bytes),
            secret: secret_in(&bytes),
            source: Source::Held(bytes),
        }
    }

    /// A texture that was made elsewhere, as [`Self::texture`] takes one made
    /// here: its bytes are compressed texels, so no text in them is looked for.
    pub fn made_texture(bytes: Vec<u8>) -> Self {
        Self {
            len: bytes.len() as u64,
            hash: content_hash(&bytes),
            secret: secret_in(&bytes),
            source: Source::Made(bytes),
        }
    }

    /// The file at `path` as it is, read as `bytes`, which are let go.
    pub fn on_disk(path: &Path, bytes: &[u8]) -> Self {
        Self::known(
            path,
            bytes.len() as u64,
            content_hash(bytes),
            secret_in(bytes),
        )
    }

    /// The file `cook` made at `path` with `bytes`, which are let go.
    pub fn cooked(cook: &AssetCook, path: &Path, bytes: &[u8]) -> Self {
        Self {
            len: bytes.len() as u64,
            hash: content_hash(bytes),
            secret: secret_in(bytes),
            source: if cook.is_copy() {
                Source::File(cook.source.clone())
            } else {
                Source::Cooked {
                    cook: cook.clone(),
                    path: path.to_path_buf(),
                }
            },
        }
    }

    /// The file `texture` makes, once: its bytes are let go.
    pub fn texture(texture: Prepared) -> Result<Self, String> {
        let bytes = texture.bytes()?;
        Ok(Self {
            len: bytes.len() as u64,
            hash: content_hash(&bytes),
            secret: secret_in(&bytes),
            source: Source::Texture(texture),
        })
    }

    /// The file at `path`, known to have this length and hash.
    fn known(path: &Path, len: u64, hash: u128, secret: Option<Secret>) -> Self {
        Self {
            len,
            hash,
            secret,
            source: Source::File(path.to_path_buf()),
        }
    }

    /// The bytes when they are in memory.
    pub fn held_bytes(&self) -> Option<&[u8]> {
        match &self.source {
            Source::Held(bytes) => Some(bytes),
            Source::Made(_) | Source::File(_) | Source::Texture(_) | Source::Cooked { .. } => None,
        }
    }

    /// The file with `change` made to its bytes when they are in memory.
    pub fn map_held(self, change: impl FnOnce(Vec<u8>) -> Vec<u8>) -> Self {
        match self.source {
            Source::Held(bytes) => Self::held(change(bytes)),
            source => Self { source, ..self },
        }
    }

    /// Whether `bytes` are what was hashed.
    pub fn is(&self, bytes: &[u8]) -> bool {
        bytes.len() as u64 == self.len && content_hash(bytes) == self.hash
    }

    /// The bytes, read or cooked again unless held. Whether a file that was
    /// read still is what was hashed is the caller's to check.
    pub fn load(&self) -> io::Result<Cow<'_, [u8]>> {
        match &self.source {
            Source::Held(bytes) | Source::Made(bytes) => Ok(Cow::Borrowed(bytes)),
            Source::File(path) => virtual_fs::read_file(path)
                .map(Cow::Owned)
                .map_err(|error| io::Error::other(format!("{}: {error:#}", path.display()))),
            Source::Texture(texture) => texture.bytes().map(Cow::Owned).map_err(io::Error::other),
            Source::Cooked { cook, path } => cook
                .file_again(path)
                .map_err(io::Error::other)?
                .filter(|file| self.is(&file.bytes))
                .map(|file| Cow::Owned(file.bytes))
                .ok_or_else(|| {
                    io::Error::other(format!(
                        "asset {}: {} came out different when it was cooked again to be \
                         written. Its files changed during the build, or the cook handler of its \
                         file type does not give the same bytes every time",
                        cook.id,
                        path.display()
                    ))
                }),
        }
    }

    pub fn pak_input(&self) -> PakInput<'_> {
        PakInput::deferred(self.len, self.hash, || self.load())
    }
}

/// Where a project's [`AssetHashes`] are kept.
const HASHES_FILE: &str = ".pulsar/build/cook/hashes.json";
/// Bumped when a record of the previous format would be read wrongly.
const HASHES_FORMAT: u32 = 2;
/// A file written this shortly before it was read may be written again within
/// the same tick of the file clock, unseen: it is not remembered.
const CLOCK_SLACK_NS: u64 = 100_000_000;

/// The hash of each binary file that shipped exactly as authored, with the
/// size and time it had. Only binary files: the text of a file also decides
/// what else ships and whether it may ship at all, so it is read every time.
#[derive(Debug, Default)]
pub(crate) struct AssetHashes {
    known: BTreeMap<String, FileHash>,
    /// What this cook used or learned: the next one's record.
    current: BTreeMap<String, FileHash>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct FileHash {
    size: u64,
    modified_ns: u64,
    hash: String,
    /// Kept so that a file that is not read again is still reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secret: Option<Secret>,
}

#[derive(Serialize, Deserialize)]
struct Record {
    format: u32,
    files: BTreeMap<String, FileHash>,
}

/// A file's size and time, taken before it is read.
#[derive(Clone, Copy)]
pub(crate) struct FileTime {
    size: u64,
    modified_ns: u64,
}

impl FileTime {
    /// `None` when the provider does not say precisely.
    pub fn of(path: &Path) -> Option<Self> {
        let meta = virtual_fs::metadata(path).ok()?;
        let modified_ns = u64::try_from(meta.modified_ns?).ok()?;
        // Zero is a time that was not kept (some archives and file shares).
        (!meta.is_dir && modified_ns != 0).then_some(Self {
            size: meta.size,
            modified_ns,
        })
    }

    /// Whether a write from now on is sure to change the time.
    fn settled(self) -> bool {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |now| now.as_nanos() as u64);
        self.modified_ns.saturating_add(CLOCK_SLACK_NS) < now
    }
}

impl AssetHashes {
    /// The record of the project's last cook; empty when there is none that
    /// can be used.
    pub fn read(project: &Path) -> Self {
        let known = virtual_fs::read_file(&project.join(HASHES_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Record>(&bytes).ok())
            .filter(|record| record.format == HASHES_FORMAT)
            .map(|record| record.files)
            .unwrap_or_default();
        Self {
            known,
            current: BTreeMap::new(),
        }
    }

    /// The file at `path` as shipped, when it is as the last cook found it.
    pub fn unchanged(&mut self, path: &Path, time: FileTime) -> Option<ShippedFile> {
        let name = path.to_str()?;
        let file = self
            .known
            .get(name)
            .filter(|f| f.size == time.size && f.modified_ns == time.modified_ns)?;
        let hash = u128::from_str_radix(&file.hash, 16).ok()?;
        self.current.insert(name.to_owned(), file.clone());
        Some(ShippedFile::known(path, time.size, hash, file.secret))
    }

    /// Remember the file at `path`, read as `shipped` after `time` was taken.
    /// `binary`: it is not text.
    pub fn remember(&mut self, path: &Path, time: FileTime, binary: bool, shipped: &ShippedFile) {
        let Some(name) = path.to_str() else { return };
        if binary && time.settled() && time.size == shipped.len {
            let file = FileHash {
                size: time.size,
                modified_ns: time.modified_ns,
                hash: format!("{:032x}", shipped.hash),
                secret: shipped.secret,
            };
            self.current.insert(name.to_owned(), file);
        }
    }

    /// Keep what this cook found for the next one. Without it the next cook
    /// reads every file, so a failure is only logged.
    pub fn write(self, project: &Path) {
        if self.current == self.known {
            return;
        }
        let record = Record {
            format: HASHES_FORMAT,
            files: self.current,
        };
        let path = project.join(HASHES_FILE);
        let written = serde_json::to_vec(&record)
            .map_err(|error| error.to_string())
            .and_then(|json| write_file(&path, &json));
        if let Err(error) = written {
            tracing::warn!("{} not written: {error}", path.display());
        }
    }

    /// Drop the record: a file was not what it said.
    pub fn forget(project: &Path) {
        let path = project.join(HASHES_FILE);
        if virtual_fs::is_file(&path) {
            if let Err(error) = virtual_fs::delete_path(&path) {
                tracing::warn!("{} not deleted: {error:#}", path.display());
            }
        }
    }
}

pub(crate) fn write_file(path: &Path, content: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        virtual_fs::create_dir_all(parent).map_err(|error| format!("{error:#}"))?;
    }
    virtual_fs::save_file(path, content).map_err(|error| format!("{error:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BINARY: &[u8] = &[0xff, 0xfe, 0, 1];

    fn time(size: usize, modified_ns: u64) -> FileTime {
        FileTime {
            size: size as u64,
            modified_ns,
        }
    }

    fn remembered(binary: bool, time: FileTime) -> bool {
        let mut hashes = AssetHashes::default();
        let shipped = ShippedFile::held(BINARY.to_vec());
        hashes.remember(Path::new("a"), time, binary, &shipped);
        !hashes.current.is_empty()
    }

    #[test]
    fn only_settled_binary_files_are_remembered() {
        assert!(remembered(true, time(4, 1)));
        assert!(!remembered(false, time(4, 1)));
        // Another size than was read: written in between.
        assert!(!remembered(true, time(5, 1)));
        // Written just now.
        assert!(!remembered(true, time(4, u64::MAX)));
    }

    #[test]
    fn a_file_of_another_size_or_time_is_not_known() {
        let path = Path::new("a.png");
        let shipped = ShippedFile::held(BINARY.to_vec());
        let mut first = AssetHashes::default();
        first.remember(path, time(4, 1), true, &shipped);
        let mut next = AssetHashes {
            known: first.current,
            current: BTreeMap::new(),
        };
        assert!(next.unchanged(path, time(4, 2)).is_none());
        assert!(next.unchanged(path, time(5, 1)).is_none());
        assert!(next.current.is_empty(), "a file not used is not kept");
        let known = next.unchanged(path, time(4, 1)).unwrap();
        assert_eq!((known.len, known.hash), (shipped.len, shipped.hash));
        assert_eq!(next.current, next.known);
    }
}
