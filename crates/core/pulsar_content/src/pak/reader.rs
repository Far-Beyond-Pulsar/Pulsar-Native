//! Reading a pak set: the table of contents once, then entries by path,
//! touching only their own blocks. Containers are opened on first use.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_fs::virtual_fs;
use parking_lot::Mutex;

use super::cipher;
use super::format::{Block, Codec, Toc, TocEntry, CONTAINER_HEADER_LEN};
use super::{
    container_file_name, content_hash, ContentKey, PakEntry, PakError, CONTAINER_MAGIC,
    PAK_VERSION, TOC_FILE_NAME,
};

/// A container's file, opened by the first read of it. Seeking and reading
/// share the file's position, so one read at a time holds it.
type Container = Mutex<Option<Box<dyn engine_fs::ReadSeek>>>;

/// An open pak set.
pub struct PakSet {
    dir: PathBuf,
    key: [u8; 32],
    toc: Toc,
    /// The table of contents file's hash: identifies this set's contents.
    content_id: u128,
    /// By index, one for each container of `toc`: reads of different
    /// containers do not wait for each other.
    containers: BTreeMap<u32, Container>,
}

impl std::fmt::Debug for PakSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PakSet")
            .field("dir", &self.dir)
            .field("entries", &self.toc.entries.len())
            .field("containers", &self.toc.containers.len())
            .finish()
    }
}

fn io_error(error: anyhow::Error) -> PakError {
    PakError::Io(
        error
            .downcast::<std::io::Error>()
            .unwrap_or_else(|other| std::io::Error::other(other.to_string())),
    )
}

impl PakSet {
    /// Whether `dir` holds a pak set (its table of contents).
    pub fn exists_in(dir: &Path) -> bool {
        virtual_fs::is_file(&dir.join(TOC_FILE_NAME))
    }

    /// Open the pak set in `dir` with `key`.
    pub fn open(dir: impl AsRef<Path>, key: ContentKey) -> Result<Self, PakError> {
        let dir = dir.as_ref().to_path_buf();
        let file = virtual_fs::read_file(&dir.join(TOC_FILE_NAME)).map_err(io_error)?;
        let toc = Toc::decode(&file, &key.0)?;
        let containers = toc
            .containers
            .keys()
            .map(|index| (*index, Container::default()))
            .collect();
        Ok(Self {
            dir,
            key: key.0,
            toc,
            content_id: content_hash(&file),
            containers,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// A hash identifying this set's contents (its table of contents holds
    /// every entry's hash).
    pub fn content_id(&self) -> u128 {
        self.content_id
    }

    /// Every entry, by content-relative path.
    pub fn entries(&self) -> BTreeMap<&str, PakEntry> {
        self.toc
            .entries
            .iter()
            .map(|(path, entry)| (path.as_str(), public(entry)))
            .collect()
    }

    pub fn len(&self) -> usize {
        self.toc.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.toc.entries.is_empty()
    }

    /// The container files this set reads, by index.
    pub fn container_files(&self) -> Vec<String> {
        self.toc
            .containers
            .keys()
            .map(|i| container_file_name(*i))
            .collect()
    }

    /// The entry for content-relative `path`.
    pub fn entry(&self, path: &str) -> Option<PakEntry> {
        self.toc
            .entries
            .get(&crate::normalize_rel(path)?)
            .map(public)
    }

    pub fn contains(&self, path: &str) -> bool {
        self.entry(path).is_some()
    }

    /// Whether any entry lies under directory `dir` (content-relative).
    pub fn contains_dir(&self, dir: &str) -> bool {
        match crate::normalize_rel(dir) {
            None => !self.toc.entries.is_empty(),
            Some(dir) => {
                let prefix = format!("{dir}/");
                self.toc
                    .entries
                    .range(prefix.clone()..)
                    .next()
                    .is_some_and(|(p, _)| p.starts_with(&prefix))
            }
        }
    }

    /// Immediate children of directory `dir` ("" for the root), as
    /// `(name, is_dir, size)`.
    pub fn list_dir(&self, dir: &str) -> Vec<(String, bool, u64)> {
        let prefix = match crate::normalize_rel(dir) {
            Some(dir) => format!("{dir}/"),
            None => String::new(),
        };
        let mut out: BTreeMap<String, (bool, u64)> = BTreeMap::new();
        for (path, entry) in self.toc.entries.range(prefix.clone()..) {
            let Some(rest) = path.strip_prefix(&prefix) else {
                break;
            };
            match rest.split_once('/') {
                Some((child, _)) => {
                    out.entry(child.to_owned()).or_insert((true, 0));
                }
                None => {
                    out.insert(rest.to_owned(), (false, entry.len));
                }
            }
        }
        out.into_iter()
            .map(|(name, (is_dir, len))| (name, is_dir, len))
            .collect()
    }

    /// Read content-relative `path`: its blocks, decrypted and decompressed,
    /// checked against its hash.
    pub fn read(&self, path: &str) -> Result<Vec<u8>, PakError> {
        let rel = crate::normalize_rel(path).ok_or_else(|| PakError::BadPath(path.to_owned()))?;
        let entry = self
            .toc
            .entries
            .get(&rel)
            .ok_or_else(|| PakError::Missing(path.to_owned()))?;
        // The length comes from the file: one too large to hold is a damaged set, not an abort.
        let mut out = Vec::new();
        out.try_reserve_exact(usize::try_from(entry.len).unwrap_or(usize::MAX))
            .map_err(|_| PakError::Corrupt(format!("{rel} is too large to read")))?;
        for block in &entry.blocks {
            out.extend_from_slice(&self.block(&rel, entry.container, block)?);
        }
        if out.len() as u64 != entry.len || content_hash(&out) != entry.hash {
            return Err(PakError::HashMismatch(rel));
        }
        Ok(out)
    }

    /// One block of the entry `rel`, decrypted and decompressed.
    fn block(&self, rel: &str, container: u32, block: &Block) -> Result<Vec<u8>, PakError> {
        let mut stored = vec![0; block.stored as usize];
        {
            let slot = self.containers.get(&container).ok_or_else(|| {
                PakError::Corrupt(format!(
                    "{rel} is in container {container}, which the table of contents does not list"
                ))
            })?;
            let mut slot = slot.lock();
            let file = match &mut *slot {
                Some(open) => open,
                closed => closed.insert(self.open_container(container)?),
            };
            file.seek(SeekFrom::Start(block.offset))?;
            file.read_exact(&mut stored)?;
        }
        cipher::apply(
            &self.key,
            cipher::block_stream(container, block.offset),
            &mut stored,
        );
        let raw = match block.codec {
            Codec::Raw => stored,
            Codec::Zstd => zstd::bulk::decompress(&stored, block.raw as usize)
                .map_err(|_| PakError::HashMismatch(rel.to_owned()))?,
        };
        if raw.len() != block.raw as usize {
            return Err(PakError::HashMismatch(rel.to_owned()));
        }
        Ok(raw)
    }

    /// Open content-relative `path` to read a part of it at a time: one block
    /// is in memory, not the entry.
    pub fn open_entry(self: &Arc<Self>, path: &str) -> Result<PakFile, PakError> {
        let rel = crate::normalize_rel(path).ok_or_else(|| PakError::BadPath(path.to_owned()))?;
        let entry = self
            .toc
            .entries
            .get(&rel)
            .ok_or_else(|| PakError::Missing(path.to_owned()))?;
        let mut end = 0;
        let ends: Vec<u64> = entry
            .blocks
            .iter()
            .map(|block| {
                end += u64::from(block.raw);
                end
            })
            .collect();
        if end != entry.len {
            return Err(PakError::HashMismatch(rel));
        }
        Ok(PakFile {
            set: Arc::clone(self),
            entry: entry.clone(),
            rel,
            ends,
            position: 0,
            block: None,
            hash: Some(Default::default()),
        })
    }

    fn open_container(&self, index: u32) -> Result<Box<dyn engine_fs::ReadSeek>, PakError> {
        let path = self.dir.join(container_file_name(index));
        let mut file = virtual_fs::open_read(&path).map_err(io_error)?;
        let len = file.seek(SeekFrom::End(0))?;
        file.seek(SeekFrom::Start(0))?;
        let mut header = [0u8; CONTAINER_HEADER_LEN as usize];
        file.read_exact(&mut header)
            .map_err(|_| PakError::NotAPak)?;
        let version = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
        let own_index = u32::from_le_bytes([header[12], header[13], header[14], header[15]]);
        if header[..8] != CONTAINER_MAGIC
            || version != PAK_VERSION
            || own_index != index
            || Some(&len) != self.toc.containers.get(&index)
        {
            return Err(PakError::Corrupt(format!(
                "{} is not the container the table of contents names",
                path.display()
            )));
        }
        Ok(file)
    }
}

/// An entry of a pak set, open for reading ([`PakSet::open_entry`]).
///
/// The entry's hash covers all of it, so it is checked when the entry was
/// read from its start to its end; a damaged compressed block fails on its
/// own.
pub struct PakFile {
    set: Arc<PakSet>,
    entry: TocEntry,
    rel: String,
    /// Where each block ends in the entry.
    ends: Vec<u64>,
    position: u64,
    /// The block in memory, by index.
    block: Option<(usize, Vec<u8>)>,
    /// Of the blocks so far, while they are read in order.
    hash: Option<(usize, twox_hash::XxHash3_128)>,
}

impl PakFile {
    fn load(&mut self, index: usize) -> Result<(), PakError> {
        let block = &self.entry.blocks[index];
        let raw = self.set.block(&self.rel, self.entry.container, block)?;
        self.hash = match self.hash.take() {
            Some((next, mut hash)) if next == index => {
                hash.write(&raw);
                if next + 1 == self.ends.len() && hash.finish_128() != self.entry.hash {
                    return Err(PakError::HashMismatch(self.rel.clone()));
                }
                Some((next + 1, hash))
            }
            _ => None,
        };
        self.block = Some((index, raw));
        Ok(())
    }
}

impl Read for PakFile {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() || self.position >= self.entry.len {
            return Ok(0);
        }
        let index = self.ends.partition_point(|end| *end <= self.position);
        if self.block.as_ref().is_none_or(|(held, _)| *held != index) {
            self.load(index)
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        }
        let Some((_, raw)) = &self.block else {
            return Ok(0);
        };
        let start = self.ends[index] - raw.len() as u64;
        let rest = &raw[(self.position - start) as usize..];
        let count = rest.len().min(out.len());
        out[..count].copy_from_slice(&rest[..count]);
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for PakFile {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let position = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => self.entry.len.checked_add_signed(by),
            SeekFrom::Current(by) => self.position.checked_add_signed(by),
        };
        self.position = position.ok_or(std::io::ErrorKind::InvalidInput)?;
        Ok(self.position)
    }
}

fn public(entry: &TocEntry) -> PakEntry {
    PakEntry {
        len: entry.len,
        hash: entry.hash,
    }
}

#[cfg(test)]
mod tests {
    use super::super::{write_pak_set, PackSettings};
    use super::*;

    /// Three entries, each in a container of its own.
    fn set_of_three(dir: &Path) -> PakSet {
        let files: BTreeMap<String, Vec<u8>> = (1..=3u8)
            .map(|n| (format!("{n}.bin"), vec![n; 5_000]))
            .collect();
        let settings = PackSettings {
            container_size: 1,
            block_size: 1024,
            compression_level: 3,
            max_dead_ratio: 0.5,
        };
        let key = || ContentKey([7; 32]);
        write_pak_set(dir, &files, key(), settings, &mut |_| {}, &|| false).unwrap();
        let set = PakSet::open(dir, key()).unwrap();
        assert_eq!(set.containers.len(), 3);
        set
    }

    #[test]
    fn a_read_does_not_wait_for_another_container() {
        let dir = tempfile::tempdir().unwrap();
        let set = set_of_three(dir.path());
        // As if a read of the first container were under way.
        let busy = set.toc.entries["1.bin"].container;
        let _reading = set.containers[&busy].lock();
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            // By reference: the lock must outlive the wait below.
            let set = &set;
            scope.spawn(move || {
                let _ = done.send((set.read("2.bin").unwrap(), set.read("3.bin").unwrap()));
            });
            let (second, third) = finished
                .recv_timeout(std::time::Duration::from_secs(20))
                .expect("the other containers can be read");
            assert_eq!((second, third), (vec![2; 5_000], vec![3; 5_000]));
        });
    }

    #[test]
    fn many_threads_read_what_was_packed() {
        let dir = tempfile::tempdir().unwrap();
        let set = set_of_three(dir.path());
        std::thread::scope(|scope| {
            for thread in 0..8u8 {
                let set = &set;
                scope.spawn(move || {
                    for round in 0..50u8 {
                        let n = (thread + round) % 3 + 1;
                        assert_eq!(set.read(&format!("{n}.bin")).unwrap(), vec![n; 5_000]);
                    }
                });
            }
        });
    }
}
