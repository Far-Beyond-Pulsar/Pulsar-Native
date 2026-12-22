//! Manifests of a project folder, with content hashes cached by size and
//! modification time and computed in parallel.

use std::collections::HashMap;

use anyhow::{ensure, Result};
use parking_lot::Mutex;
use rayon::prelude::*;
use sha2::{Digest, Sha256};

use super::disk::{ProjectDisk, EMPTY_FOLDER};
use super::rules::{check_path, Rules};
use super::wire::{Reader, Writer};
use crate::providers::local::DiskStat;
use crate::providers::FsProvider;
use crate::sync_plan::{Entry, Hash};

const MAGIC: u32 = 0x5348_5031;
/// A file written this close before it was hashed may have changed again
/// without its time moving, so it is hashed again.
const RACY_NS: u128 = 2_000_000_000;
const BLOCK: usize = 1 << 20;

#[derive(Clone, Copy)]
struct Cached {
    size: u64,
    modified_ns: u128,
    hashed_ns: u128,
    hash: Hash,
}

#[derive(Default)]
pub struct HashCache {
    map: HashMap<String, Cached>,
    dirty: bool,
    /// Files and folders the last scan could not read: not known to be gone.
    pub unreadable: Vec<String>,
}

/// What a file holds now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileHash {
    pub hash: Hash,
    pub size: u64,
    /// Unix milliseconds.
    pub modified: u64,
}

/// A file just hashed, not yet in the cache.
pub struct Seen(Cached);

impl Seen {
    pub fn hash(&self) -> Hash {
        self.0.hash
    }
}

/// [`HashCache::rehash`] without the cache, for many files at once.
pub fn look(disk: &ProjectDisk, path: &str) -> Result<Option<Seen>> {
    let full = disk.safe(path)?;
    let Some(stat) = disk.file_stat(path) else {
        let folder = disk.fs.lstat(&full).is_some_and(|s| s.is_dir);
        ensure!(folder || disk.fs.is_missing(&full), "{path} cannot be read");
        return Ok(None);
    };
    let (hash, size) = hash_content(disk, path)?;
    Ok(Some(Seen(Cached {
        size,
        modified_ns: stat.modified_ns,
        hashed_ns: now_ns(),
        hash,
    })))
}

fn now_ns() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}

fn described(c: &Cached) -> FileHash {
    FileHash {
        hash: c.hash,
        size: c.size,
        modified: (c.modified_ns / 1_000_000) as u64,
    }
}

fn hash_content(disk: &ProjectDisk, path: &str) -> Result<(Hash, u64)> {
    let mut source = disk.fs_open(path)?;
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut buffer = vec![0u8; BLOCK];
    loop {
        let n = std::io::Read::read(&mut source, &mut buffer)?;
        if n == 0 {
            return Ok((hasher.finalize().into(), size));
        }
        hasher.update(&buffer[..n]);
        size += n as u64;
    }
}

/// Every file below the root that may travel, with its stat, unsorted.
/// A folder's `.gitignore`, found while walking.
type Found = Mutex<Vec<(String, String)>>;

fn walk(
    disk: &ProjectDisk,
    rules: &Rules,
    folder: &str,
    lost: &Mutex<Vec<String>>,
    found: &Found,
) -> Vec<(String, DiskStat)> {
    let full = if folder.is_empty() {
        disk.root().to_path_buf()
    } else {
        disk.absolute(folder)
    };
    let Ok(children) = disk.fs.scan_dir(&full) else {
        tracing::warn!("sync: could not list {}", full.display());
        lost.lock().push(folder.to_owned());
        return Vec::new();
    };
    // This folder's own `.gitignore` speaks for what is in and below it.
    let mut own = None;
    if !folder.is_empty()
        && children
            .iter()
            .any(|(n, s)| n == ".gitignore" && !s.is_dir && !s.is_link)
    {
        if let Ok(text) = disk.fs.read_file(&full.join(".gitignore")) {
            let text = String::from_utf8_lossy(&text).into_owned();
            let mut with = rules.clone();
            with.set(folder, &text);
            found.lock().push((folder.to_owned(), text));
            own = Some(with);
        }
    }
    let rules = own.as_ref().unwrap_or(rules);
    // An empty folder is shared as its marker.
    let marker =
        (!folder.is_empty() && children.is_empty()).then(|| format!("{folder}/{EMPTY_FOLDER}"));
    let mut files = Vec::new();
    let mut folders = Vec::new();
    for (name, stat) in children {
        let path = if folder.is_empty() {
            name
        } else {
            format!("{folder}/{name}")
        };
        if stat.is_link || rules.ignored(&path, stat.is_dir) || check_path(&path).is_err() {
            continue;
        }
        if stat.is_dir {
            folders.push(path);
        } else {
            files.push((path, stat));
        }
    }
    files.extend(marker.and_then(|path| {
        let stat = disk.file_stat(&path)?;
        rules.allows(&path).then_some((path, stat))
    }));
    let below: Vec<_> = folders
        .par_iter()
        .map(|f| walk(disk, rules, f, lost, found))
        .collect();
    files.extend(below.into_iter().flatten());
    files
}

impl HashCache {
    fn fresh(&self, path: &str, stat: &DiskStat) -> Option<&Cached> {
        self.map.get(path).filter(|c| {
            c.size == stat.size
                && c.modified_ns == stat.modified_ns
                && c.modified_ns + RACY_NS <= c.hashed_ns
        })
    }

    /// The manifest of the project, sorted by path. `progress(done, total)`
    /// counts the bytes that had to be hashed.
    /// Every shared file and what it holds; `rules` learns the nested
    /// `.gitignore` files on the way.
    pub fn scan(
        &mut self,
        disk: &ProjectDisk,
        rules: &mut Rules,
        progress: &(dyn Fn(u64, u64) + Sync),
    ) -> Vec<Entry> {
        let lost = Mutex::new(Vec::new());
        let found = Found::default();
        rules.keep_root_only();
        let files = walk(disk, rules, "", &lost, &found);
        for (folder, text) in found.into_inner() {
            rules.set(&folder, &text);
        }
        let misses: Vec<&(String, DiskStat)> = files
            .iter()
            .filter(|(p, s)| self.fresh(p, s).is_none())
            .collect();
        let total: u64 = misses.iter().map(|(_, s)| s.size).sum();
        let done = std::sync::atomic::AtomicU64::new(0);
        let hashed_ns = now_ns();
        let hashed: Vec<(String, Cached)> = misses
            .par_iter()
            .filter_map(|(path, stat)| {
                let (hash, size) = hash_content(disk, path)
                    .map_err(|error| {
                        tracing::warn!("sync: could not read {path}: {error}");
                        lost.lock().push(path.clone());
                    })
                    .ok()?;
                let so_far = done.fetch_add(size, std::sync::atomic::Ordering::Relaxed) + size;
                progress(so_far, total);
                Some((
                    path.clone(),
                    Cached {
                        size,
                        modified_ns: stat.modified_ns,
                        hashed_ns,
                        hash,
                    },
                ))
            })
            .collect();
        let mut map: HashMap<String, Cached> = HashMap::with_capacity(files.len());
        let mut out = Vec::with_capacity(files.len());
        self.dirty |= !hashed.is_empty() || self.map.len() != files.len();
        let mut hashed: HashMap<String, Cached> = hashed.into_iter().collect();
        for (path, stat) in files {
            let Some(cached) = hashed
                .remove(&path)
                .or_else(|| self.fresh(&path, &stat).copied())
            else {
                continue;
            };
            let file = described(&cached);
            out.push(Entry {
                path: path.clone(),
                hash: file.hash,
                size: file.size,
                modified: file.modified,
            });
            map.insert(path, cached);
        }
        self.map = map;
        self.unreadable = lost.into_inner();
        out.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        out
    }

    /// Hash `path` again now (it was just written). `Ok(None)` means there is
    /// certainly no file; an error that it cannot be told.
    pub fn rehash(&mut self, disk: &ProjectDisk, path: &str) -> Result<Option<FileHash>> {
        let seen = look(disk, path)?;
        Ok(self.record(path, seen))
    }

    /// Keep what [`look`] saw.
    pub fn record(&mut self, path: &str, seen: Option<Seen>) -> Option<FileHash> {
        self.dirty = true;
        match seen {
            Some(Seen(cached)) => {
                self.map.insert(path.to_owned(), cached);
                Some(described(&cached))
            }
            None => {
                self.map.remove(path);
                None
            }
        }
    }

    /// Record content that was verified and just put at `path`, without
    /// reading it again.
    pub fn put(&mut self, path: &str, hash: Hash, size: u64, modified_ns: u128) {
        self.map.insert(
            path.to_owned(),
            Cached {
                size,
                modified_ns,
                hashed_ns: now_ns(),
                hash,
            },
        );
        self.dirty = true;
    }

    /// What `path` holds, hashing only if its size or time moved. For serving
    /// content, where the receiver verifies every byte anyway.
    pub fn current(&mut self, disk: &ProjectDisk, path: &str) -> Option<FileHash> {
        let stat = disk.file_stat(path)?;
        match self.map.get(path) {
            Some(c) if c.size == stat.size && c.modified_ns == stat.modified_ns => {
                Some(described(c))
            }
            _ => self.rehash(disk, path).ok().flatten(),
        }
    }

    pub fn load(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader(bytes);
        ensure!(r.u32()? == MAGIC, "not a hash cache");
        let n = r.u32()? as usize;
        let mut map = HashMap::new();
        let wide = |r: &mut Reader| -> Result<u128> { Ok(u128::from(r.u64()?)) };
        for _ in 0..n {
            let path = r.str()?;
            let entry = Cached {
                size: r.u64()?,
                modified_ns: wide(&mut r)?,
                hashed_ns: wide(&mut r)?,
                hash: r.hash()?,
            };
            map.insert(path, entry);
        }
        Ok(Self {
            map,
            ..Self::default()
        })
    }

    /// The bytes to store, if anything changed since the last call.
    pub fn save(&mut self) -> Option<Vec<u8>> {
        if !std::mem::take(&mut self.dirty) {
            return None;
        }
        let mut w = Writer::default();
        w.u32(MAGIC);
        w.u32(self.map.len() as u32);
        for (path, c) in &self.map {
            w.str(path);
            w.u64(c.size);
            w.u64(c.modified_ns as u64);
            w.u64(c.hashed_ns as u64);
            w.hash(&c.hash);
        }
        Some(w.0)
    }
}
