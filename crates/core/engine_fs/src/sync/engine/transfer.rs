//! Moving content: the receiver asks for the blocks it lacks, several files at
//! once within a fixed window, into a partial file that survives interruption.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rayon::prelude::*;
use sha2::{Digest, Sha256};

use super::Replica;
use crate::providers::local::BlockFile;
use crate::sync::chunk::{self, Chunk, MAX_CHUNK, MIN_CHUNK};
use crate::sync::disk::ProjectDisk;
use crate::sync::routing::PeerId;
use crate::sync::state::hex;
use crate::sync::version::Record;
use crate::sync::wire::{Message, BATCH_FILL, MAX_BATCH, MAX_BLOCK, MAX_CHUNKS_PER_MESSAGE};
use crate::sync_plan::Hash;
use crate::sync_status::{Direction, FileState};

const STALE_PARTIAL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const CACHED_LISTS: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Purpose {
    /// A version announced during the session.
    Live,
    /// The person chose the session's version over their own.
    Take,
    /// A download of the join plan.
    Join,
    /// The session's side of a merge in the join plan: kept aside.
    Merge,
    /// The session's side of a file, for a person to compare.
    Preview,
}

struct Fetch {
    peer: PeerId,
    record: Record,
    purpose: Purpose,
    staged: PathBuf,
    chunks: Vec<Chunk>,
    /// Chunks in the whole list; `chunks` is complete when it holds them.
    total: usize,
    /// Blocks not yet asked for, by chunk index.
    missing: VecDeque<usize>,
    /// Asked for: chunk index to when.
    asked: HashMap<usize, (u64, u32)>,
    list_asked: Option<(u64, u32)>,
    left: usize,
    done: u64,
    /// The content of a small file, verified, until it is written.
    body: Option<Vec<u8>>,
    /// A large file's partial copy, open while its blocks arrive.
    out: Option<BlockFile>,
}

fn is_small(size: u64) -> bool {
    size <= MAX_BLOCK as u64
}

#[derive(Default)]
pub(super) struct Transfers {
    fetches: HashMap<String, Fetch>,
    queued: BTreeSet<(bool, u64, String)>,
    active: BTreeSet<String>,
    first: HashSet<String>,
    /// Every block arrived: to be flushed, checked and put to use.
    landed: Vec<(String, Fetch)>,
    /// Chunk lists served lately.
    lists: VecDeque<(Hash, Arc<Vec<Chunk>>)>,
}

impl Transfers {
    /// The version of `path` being brought into the project.
    pub fn record(&self, path: &str) -> Option<&Record> {
        let landed = || self.landed.iter().find(|(p, _)| p == path).map(|(_, f)| f);
        self.fetches
            .get(path)
            .or_else(landed)
            .filter(|f| f.purpose != Purpose::Preview)
            .map(|f| &f.record)
    }

    /// Where `path` waits: asked for first, then small files.
    fn key(&self, path: &str, size: u64) -> (bool, u64, String) {
        (!self.first.contains(path), size, path.to_owned())
    }

    fn insert(&mut self, path: String, fetch: Fetch) {
        self.cancel(&path);
        self.queued.insert(self.key(&path, fetch.record.size));
        self.fetches.insert(path, fetch);
    }

    fn take(&mut self, path: &str) -> Option<Fetch> {
        let fetch = self.fetches.remove(path)?;
        self.queued.remove(&self.key(path, fetch.record.size));
        self.active.remove(path);
        Some(fetch)
    }

    /// The first file whose blocks are coming in.
    pub fn current(&self) -> Option<&str> {
        self.active.first().map(String::as_str)
    }

    pub fn cancel(&mut self, path: &str) {
        self.take(path);
        self.landed.retain(|(p, _)| p != path);
    }

    pub fn forget_peer(&mut self, peer: PeerId) {
        let gone: Vec<String> = self
            .fetches
            .iter()
            .filter(|(_, f)| f.peer == peer)
            .map(|(p, _)| p.clone())
            .collect();
        for path in gone {
            self.take(&path);
        }
        self.landed.retain(|(_, f)| f.peer != peer);
    }

    pub fn prioritize(&mut self, path: String) {
        let waiting = self
            .fetches
            .get(&path)
            .map(|f| f.record.size)
            .filter(|_| !self.active.contains(&path));
        if let Some(size) = waiting {
            self.queued.remove(&self.key(&path, size));
        }
        self.first.insert(path.clone());
        if let Some(size) = waiting {
            self.queued.insert(self.key(&path, size));
        }
    }
}

fn partial_path(disk: &ProjectDisk, path: &str, hash: &Hash) -> PathBuf {
    let mut key = Sha256::new();
    key.update(path.as_bytes());
    key.update(hash);
    let name = hex(&key.finalize().into());
    // Spread over folders: renames out of one crowded folder wait on each other.
    disk.data("cache/sync/partial")
        .join(&name[..2])
        .join(format!("{name}.part"))
}

/// Partial files nothing resumed for a week.
pub(super) fn drop_stale_partials(disk: &ProjectDisk) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut folders = vec![disk.data("cache/sync/partial")];
    while let Some(folder) = folders.pop() {
        for (name, stat) in disk.fs.scan_dir(&folder).unwrap_or_default() {
            if stat.is_dir && !stat.is_link {
                folders.push(folder.join(name));
            } else if now.saturating_sub(stat.modified_ns) > STALE_PARTIAL.as_nanos() {
                let _ = disk.fs.remove_quietly(&folder.join(name));
            }
        }
    }
}

fn file_hash(disk: &ProjectDisk, path: &std::path::Path) -> Option<Hash> {
    let mut source = crate::providers::FsProvider::open_read(&disk.fs, path).ok()?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        match std::io::Read::read(&mut source, &mut buffer).ok()? {
            0 => return Some(hasher.finalize().into()),
            n => hasher.update(&buffer[..n]),
        }
    }
}

impl Replica {
    /// Get the content of `record` and then act on it.
    pub(super) fn fetch(
        &mut self,
        peer: PeerId,
        path: String,
        record: Record,
        purpose: Purpose,
        inline: Option<Vec<u8>>,
    ) {
        let Some(hash) = record.hash else {
            return self.fetched(peer, path, record, purpose, None);
        };
        let staged = partial_path(&self.disk, &path, &hash);
        // Content that is already here is written with the rest of its batch.
        let body = inline.or_else(|| (record.size == 0).then(Vec::new));
        if body
            .as_ref()
            .is_some_and(|b| b.is_empty() && super::sha256(b) != hash)
        {
            return self.fail(&path, "the content does not match its hash");
        }
        let fetch = Fetch {
            peer,
            record,
            purpose,
            staged,
            chunks: Vec::new(),
            total: 0,
            missing: VecDeque::new(),
            asked: HashMap::new(),
            list_asked: None,
            left: 0,
            done: 0,
            body,
            out: None,
        };
        if fetch.body.is_some() {
            self.transfer.cancel(&path);
            self.transfer.landed.push((path, fetch));
        } else {
            self.transfer.insert(path, fetch);
        }
    }

    fn fetched(
        &mut self,
        peer: PeerId,
        path: String,
        record: Record,
        purpose: Purpose,
        staged: Option<PathBuf>,
    ) {
        match purpose {
            Purpose::Live => self.arrived(peer, path, record, staged, false),
            Purpose::Take => self.arrived(peer, path, record, staged, true),
            Purpose::Join => self.join_downloaded(path, record, staged),
            Purpose::Merge => self.join_merge_input(path, staged),
            Purpose::Preview => {
                if let Some(staged) = staged {
                    self.store.set_theirs(&path, Some(staged));
                }
            }
        }
    }

    /// The chunk list is complete: take what is already here from the partial
    /// file and the old copy, and queue the rest.
    fn prepare(&mut self, path: &str) {
        let Some(mut fetch) = self.transfer.fetches.remove(path) else {
            return;
        };
        let mut have = vec![false; fetch.chunks.len()];
        // What an interrupted transfer left.
        if self.disk.fs.lstat(&fetch.staged).is_some() {
            for (at, c) in fetch.chunks.iter().enumerate() {
                let bytes = self
                    .disk
                    .fs
                    .read_at(&fetch.staged, c.offset, c.len as usize);
                have[at] =
                    bytes.is_ok_and(|b| b.len() == c.len as usize && super::sha256(&b) == c.hash);
            }
        }
        // Unchanged chunks of the version here.
        if fetch.chunks.len() > 1 && self.disk.file_stat(path).is_some() {
            let old = self
                .disk
                .fs_open(path)
                .and_then(|mut f| chunk::chunks(&mut f));
            let old: HashMap<Hash, Chunk> = old
                .unwrap_or_default()
                .into_iter()
                .map(|c| (c.hash, c))
                .collect();
            for (at, c) in fetch.chunks.iter().enumerate() {
                let Some(source) = old.get(&c.hash).filter(|s| !have[at] && s.len == c.len) else {
                    continue;
                };
                if let Ok(bytes) = self.disk.read_at(path, source.offset, source.len as usize) {
                    have[at] = super::sha256(&bytes) == c.hash
                        && self
                            .disk
                            .fs
                            .write_at(&fetch.staged, c.offset, &bytes)
                            .is_ok();
                }
            }
        }
        fetch.missing = (0..have.len()).filter(|at| !have[*at]).collect();
        fetch.left = fetch.missing.len();
        fetch.done = fetch
            .chunks
            .iter()
            .zip(&have)
            .filter(|(_, h)| **h)
            .map(|(c, _)| u64::from(c.len))
            .sum();
        let left = fetch.left;
        self.transfer.fetches.insert(path.to_owned(), fetch);
        if left == 0 {
            self.complete(path);
        }
    }

    fn complete(&mut self, path: &str) {
        let Some(mut fetch) = self.transfer.take(path) else {
            return;
        };
        fetch.out = None;
        self.transfer.first.remove(path);
        self.transfer.landed.push((path.to_owned(), fetch));
    }

    /// Write, flush and verify what has arrived, many files at once (a flush
    /// each, one after another, would dominate a large join), then use it.
    pub(super) fn land_transfers(&mut self) {
        let landed = std::mem::take(&mut self.transfer.landed);
        if landed.is_empty() {
            return;
        }
        let disk = &self.disk;
        // All writes first, then all flushes: the filesystem commits them
        // together, several times faster than flushing each as it is written.
        let written: Vec<bool> = landed
            .par_iter()
            // Replaced whole, so a longer leftover cannot survive.
            .map(|(_, f)| {
                f.body
                    .as_ref()
                    .is_none_or(|body| disk.fs.write_new(&f.staged, body).is_ok())
            })
            .collect();
        let verified: Vec<bool> = landed
            .par_iter()
            .zip(written)
            .map(|((_, f), written)| {
                // A small file was checked against its hash when it arrived.
                written
                    && match f.body {
                        Some(_) => disk.fs.sync_file(&f.staged).is_ok(),
                        None => {
                            disk.fs.set_len_and_sync(&f.staged, f.record.size).is_ok()
                                && file_hash(disk, &f.staged) == f.record.hash
                        }
                    }
            })
            .collect();
        let mut joined = Vec::new();
        let mut live = Vec::new();
        for ((path, fetch), verified) in landed.into_iter().zip(verified) {
            let Fetch {
                peer,
                record,
                purpose,
                staged,
                ..
            } = fetch;
            if !verified {
                let _ = self.disk.fs.remove_quietly(&staged);
                self.fail(
                    &path,
                    "could not be written or does not match its hash; asking again",
                );
                self.fetch(peer, path, record, purpose, None);
            } else if purpose == Purpose::Join {
                joined.push((path, record, staged));
            } else if matches!(purpose, Purpose::Live | Purpose::Take) {
                live.push((peer, path, record, staged, purpose == Purpose::Take));
            } else {
                self.fetched(peer, path, record, purpose, Some(staged));
            }
        }
        if !joined.is_empty() {
            self.join_install(joined);
        }
        if !live.is_empty() {
            self.arrived_batch(live);
        }
    }

    /// Start files, ask for blocks and repeat what went unanswered.
    pub(super) fn pump_transfers(&mut self) {
        self.start_transfers();

        let now = self.now_ms;
        let retry = self.options.retry_ms;
        let late =
            |at: u64, attempts: u32| now >= at + (retry << attempts.saturating_sub(1).min(4));
        let active = &self.transfer.active;
        let mut order: Vec<(bool, u64, String)> = active
            .iter()
            .filter_map(|p| {
                Some(
                    self.transfer
                        .key(p, self.transfer.fetches.get(p)?.record.size),
                )
            })
            .collect();
        order.sort();
        let large = order.iter().filter(|(_, size, _)| !is_small(*size));
        let mut in_flight: usize = large
            .filter_map(|(_, _, p)| self.transfer.fetches.get(p))
            .map(|f| f.asked.len())
            .sum();
        let mut messages = Vec::new();
        // Small files to ask for, gathered per peer.
        let mut batches: HashMap<PeerId, (Vec<(String, Hash)>, usize)> = HashMap::new();
        for (_, size, path) in order {
            let Some(fetch) = self.transfer.fetches.get_mut(&path) else {
                continue;
            };
            let Some(hash) = fetch.record.hash else {
                continue;
            };
            if is_small(size) {
                let ask = match fetch.asked.get(&0) {
                    Some(&(at, attempts)) => late(at, attempts).then_some(attempts + 1),
                    None => Some(1),
                };
                let Some(attempts) = ask else { continue };
                fetch.missing.clear();
                fetch.asked.insert(0, (now, attempts));
                let (batch, bytes) = batches.entry(fetch.peer).or_default();
                *bytes += path.len() + 40;
                batch.push((path, hash));
                if batch.len() == MAX_BATCH || *bytes >= BATCH_FILL {
                    *bytes = 0;
                    messages.push((
                        fetch.peer,
                        Message::GetFiles {
                            files: std::mem::take(batch),
                        },
                    ));
                }
                continue;
            }
            if fetch.total == 0 || fetch.chunks.len() < fetch.total {
                if fetch.list_asked.is_none_or(|(at, n)| late(at, n)) {
                    let attempts = fetch.list_asked.map_or(1, |(_, n)| n + 1);
                    fetch.list_asked = Some((now, attempts));
                    let first = fetch.chunks.len() as u32;
                    messages.push((
                        fetch.peer,
                        Message::ListRequest {
                            path: path.clone(),
                            hash,
                            first,
                        },
                    ));
                }
                continue;
            }
            let get = |c: &Chunk| Message::Get {
                path: path.clone(),
                hash,
                offset: c.offset,
                len: c.len,
            };
            for (at, asked) in fetch.asked.iter_mut() {
                if late(asked.0, asked.1) {
                    *asked = (now, asked.1 + 1);
                    messages.push((fetch.peer, get(&fetch.chunks[*at])));
                }
            }
            while in_flight < self.options.window {
                let Some(at) = fetch.missing.pop_front() else {
                    break;
                };
                fetch.asked.insert(at, (now, 1));
                in_flight += 1;
                messages.push((fetch.peer, get(&fetch.chunks[at])));
            }
        }
        for (peer, (files, _)) in batches {
            if !files.is_empty() {
                messages.push((peer, Message::GetFiles { files }));
            }
        }
        for (peer, message) in messages {
            self.send(peer, message);
        }
    }

    /// Move waiting files into the transfers there is room for. A file asked
    /// for by name does not wait; large files share a few places; small ones
    /// are bounded by their number and size, which also bounds the memory.
    fn start_transfers(&mut self) {
        let (mut files, mut bytes, mut large) = (0usize, 0u64, 0usize);
        for f in self
            .transfer
            .active
            .iter()
            .filter_map(|p| self.transfer.fetches.get(p))
        {
            if is_small(f.record.size) {
                (files, bytes) = (files + 1, bytes + f.record.size);
            } else {
                large += 1;
            }
        }
        while let Some((later, size, path)) = self.transfer.queued.first() {
            let (later, size) = (*later, *size);
            let room = if is_small(size) {
                files < self.options.batch_files && bytes < self.options.batch_bytes
            } else {
                large < self.options.max_files
            };
            if later && !room {
                break;
            }
            let path = path.clone();
            self.transfer.queued.pop_first();
            self.transfer.active.insert(path.clone());
            let Some(fetch) = self.transfer.fetches.get_mut(&path) else {
                continue;
            };
            if is_small(size) {
                (files, bytes) = (files + 1, bytes + size);
                let hash = fetch.record.hash.unwrap_or_default();
                fetch.chunks = vec![Chunk {
                    offset: 0,
                    len: size as u32,
                    hash,
                }];
                (fetch.total, fetch.left) = (1, 1);
                fetch.missing = VecDeque::from([0]);
            } else {
                large += 1;
            }
        }
    }

    pub(super) fn chunk_list(
        &mut self,
        peer: PeerId,
        path: &str,
        hash: Hash,
        first: u32,
        total: u32,
        chunks: Vec<(u32, Hash)>,
    ) {
        let Some(fetch) = self.transfer.fetches.get_mut(path) else {
            return;
        };
        if fetch.peer != peer
            || fetch.record.hash != Some(hash)
            || first as usize != fetch.chunks.len()
        {
            return;
        }
        let size = fetch.record.size;
        // Every chunk but the last is at least the smallest one.
        if chunks.is_empty()
            || u64::from(total) > size / MIN_CHUNK as u64 + 1
            || (total != 0 && fetch.total > total as usize)
        {
            return;
        }
        let mut offset = fetch
            .chunks
            .last()
            .map_or(0, |c| c.offset + u64::from(c.len));
        for (len, hash) in chunks {
            if len == 0 || len as usize > MAX_CHUNK || offset + u64::from(len) > size {
                fetch.chunks.clear();
                return;
            }
            fetch.chunks.push(Chunk { offset, len, hash });
            offset += u64::from(len);
        }
        fetch.total = total as usize;
        fetch.list_asked = None;
        if fetch.chunks.len() == fetch.total {
            if offset == size {
                self.prepare(path);
            } else {
                fetch.chunks.clear();
                fetch.total = 0;
            }
        }
    }

    pub(super) fn block(
        &mut self,
        peer: PeerId,
        path: &str,
        hash: Hash,
        offset: u64,
        bytes: Vec<u8>,
    ) {
        let Some(fetch) = self.transfer.fetches.get_mut(path) else {
            return;
        };
        if fetch.peer != peer || fetch.record.hash != Some(hash) {
            return;
        }
        let Ok(at) = fetch.chunks.binary_search_by_key(&offset, |c| c.offset) else {
            return;
        };
        if !fetch.asked.contains_key(&at) {
            return;
        }
        let c = fetch.chunks[at];
        if bytes.len() != c.len as usize || super::sha256(&bytes) != c.hash {
            // Asked again when the wait is over.
            return;
        }
        if is_small(fetch.record.size) {
            fetch.body = Some(bytes);
        } else {
            if fetch.out.is_none() {
                fetch.out = self.disk.fs.open_blocks(&fetch.staged).ok();
            }
            let written = fetch.out.as_mut().map(|out| out.write_at(offset, &bytes));
            if !matches!(written, Some(Ok(()))) {
                return self.fail(path, "could not write the partial file");
            }
        }
        fetch.asked.remove(&at);
        fetch.left -= 1;
        fetch.done += u64::from(c.len);
        let (done, total, left, purpose) =
            (fetch.done, fetch.record.size, fetch.left, fetch.purpose);
        if left > 0 && !matches!(purpose, Purpose::Merge | Purpose::Preview) {
            let status = FileState::Syncing {
                direction: Direction::Download,
                done,
                total,
            };
            self.set_status(path, status);
        }
        if purpose == Purpose::Join {
            self.join_progress(u64::from(c.len));
        }
        if left == 0 {
            self.complete(path);
        }
    }

    pub(super) fn gone(&mut self, path: &str, hash: Hash) {
        // A newer version is announced by whoever no longer has this one.
        if self
            .transfer
            .record(path)
            .is_some_and(|r| r.hash == Some(hash))
        {
            self.transfer.cancel(path);
        }
    }

    /// Whether `path` still holds `hash`; if not, say so and announce what it
    /// holds. A peer asking is also proof it has the announcement.
    fn serving(&mut self, peer: PeerId, path: &str, hash: Hash) -> bool {
        if !self.rules.allows(path) {
            self.send(
                peer,
                Message::Gone {
                    path: path.to_owned(),
                    hash,
                },
            );
            return false;
        }
        if let Some(sent) = self
            .links
            .get_mut(&peer)
            .and_then(|l| l.outbox.get_mut(path))
        {
            sent.at = Some(self.now_ms);
        }
        if self
            .cache
            .current(&self.disk, path)
            .is_some_and(|f| f.hash == hash)
        {
            return true;
        }
        self.send(
            peer,
            Message::Gone {
                path: path.to_owned(),
                hash,
            },
        );
        if self.editing() {
            self.refresh(path);
        }
        if self.current(path).is_some() {
            if let Some(link) = self.links.get_mut(&peer) {
                link.outbox.insert(
                    path.to_owned(),
                    super::Sent {
                        at: None,
                        attempts: 0,
                    },
                );
            }
        }
        false
    }

    pub(super) fn serve_chunk_list(&mut self, peer: PeerId, path: String, hash: Hash, first: u32) {
        if !self.serving(peer, &path, hash) {
            return;
        }
        let list = match self.transfer.lists.iter().find(|(h, _)| *h == hash) {
            Some((_, list)) => list.clone(),
            None => {
                let Ok(list) = self
                    .disk
                    .fs_open(&path)
                    .and_then(|mut f| chunk::chunks(&mut f))
                else {
                    return;
                };
                let list = Arc::new(list);
                if self.transfer.lists.len() == CACHED_LISTS {
                    self.transfer.lists.pop_front();
                }
                self.transfer.lists.push_back((hash, list.clone()));
                list
            }
        };
        let chunks = list
            .iter()
            .skip(first as usize)
            .take(MAX_CHUNKS_PER_MESSAGE)
            .map(|c| (c.len, c.hash))
            .collect();
        self.send(
            peer,
            Message::ChunkList {
                path,
                hash,
                first,
                total: list.len() as u32,
                chunks,
            },
        );
    }

    /// Send many small files, read at once, in as few messages as they fit.
    pub(super) fn serve_files(&mut self, peer: PeerId, files: Vec<(String, Hash)>) {
        // What is read is hashed, so no file needs looking at first.
        let (disk, rules) = (&self.disk, &self.rules);
        let read: Vec<Option<Vec<u8>>> = files
            .par_iter()
            .map(|(path, hash)| {
                let bytes = rules
                    .allows(path)
                    .then(|| disk.read_at(path, 0, MAX_BLOCK + 1).ok())
                    .flatten()?;
                (super::sha256(&bytes) == *hash).then_some(bytes)
            })
            .collect();
        let (mut batch, mut size) = (Vec::new(), 0);
        for ((path, hash), bytes) in files.into_iter().zip(read) {
            let Some(bytes) = bytes else {
                // Gone or changed: say so.
                self.serving(peer, &path, hash);
                continue;
            };
            // A peer asking is proof it has the announcement.
            if let Some(sent) = self
                .links
                .get_mut(&peer)
                .and_then(|l| l.outbox.get_mut(&path))
            {
                sent.at = Some(self.now_ms);
            }
            size += path.len() + bytes.len() + 40;
            batch.push((path, hash, bytes));
            if size >= BATCH_FILL {
                size = 0;
                self.send(
                    peer,
                    Message::Files {
                        files: std::mem::take(&mut batch),
                    },
                );
            }
        }
        if !batch.is_empty() {
            self.send(peer, Message::Files { files: batch });
        }
    }

    pub(super) fn serve_block(
        &mut self,
        peer: PeerId,
        path: String,
        hash: Hash,
        offset: u64,
        len: u32,
    ) {
        if len as usize > MAX_BLOCK || !self.serving(peer, &path, hash) {
            return;
        }
        let Ok(bytes) = self.disk.read_at(&path, offset, len as usize) else {
            return;
        };
        self.send(
            peer,
            Message::Data {
                path,
                hash,
                offset,
                bytes,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fetch(peer: PeerId, size: u64, purpose: Purpose) -> Fetch {
        Fetch {
            peer,
            record: Record {
                size,
                ..Record::default()
            },
            purpose,
            staged: PathBuf::new(),
            chunks: Vec::new(),
            total: 0,
            missing: VecDeque::new(),
            asked: HashMap::new(),
            list_asked: None,
            left: 0,
            done: 0,
            body: None,
            out: None,
        }
    }

    /// In the order they are asked for.
    fn queued(transfers: &Transfers) -> Vec<&str> {
        let queued = transfers.queued.iter();
        queued.map(|(_, _, path)| path.as_str()).collect()
    }

    /// One file of each peer waits, one comes in and one has arrived.
    fn of_two_peers() -> Transfers {
        let mut transfers = Transfers::default();
        for peer in [1, 2] {
            for (name, size) in [("waits", 10), ("comes", 20)] {
                let path = format!("{name} {peer}");
                transfers.insert(path, fetch(peer, size + u64::from(peer), Purpose::Live));
            }
            let comes = format!("comes {peer}");
            transfers
                .queued
                .remove(&(true, 20 + u64::from(peer), comes.clone()));
            transfers.active.insert(comes);
            let landed = fetch(peer, 30, Purpose::Live);
            transfers.landed.push((format!("landed {peer}"), landed));
        }
        transfers
    }

    #[test]
    fn nothing_more_is_brought_from_a_peer_who_left() {
        let mut transfers = of_two_peers();
        assert_eq!(transfers.current(), Some("comes 1"));
        transfers.forget_peer(1);
        for name in ["waits", "comes", "landed"] {
            assert!(transfers.record(&format!("{name} 1")).is_none(), "{name}");
            assert!(transfers.record(&format!("{name} 2")).is_some(), "{name}");
        }
        assert_eq!(queued(&transfers), ["waits 2"]);
        assert_eq!(transfers.current(), Some("comes 2"));
        assert_eq!(transfers.landed.len(), 1);
    }

    #[test]
    fn a_file_that_is_cancelled_is_neither_asked_for_nor_put_to_use() {
        let mut transfers = of_two_peers();
        for name in ["waits 1", "comes 1", "landed 1"] {
            transfers.cancel(name);
            assert!(transfers.record(name).is_none(), "{name}");
        }
        assert_eq!(queued(&transfers), ["waits 2"]);
        assert_eq!(transfers.current(), Some("comes 2"));
        assert_eq!(transfers.landed.len(), 1);
        // A newer version of a file takes the place of the one before.
        transfers.insert("waits 2".into(), fetch(2, 5, Purpose::Live));
        assert_eq!(transfers.queued.len(), 1);
        assert_eq!(transfers.record("waits 2").unwrap().size, 5);
    }

    #[test]
    fn what_somebody_waits_for_comes_first_then_what_is_small() {
        let mut transfers = Transfers::default();
        for (path, size) in [("large", 30), ("small", 10), ("middle", 20)] {
            transfers.insert(path.into(), fetch(1, size, Purpose::Live));
        }
        assert_eq!(queued(&transfers), ["small", "middle", "large"]);
        transfers.prioritize("large".into());
        assert_eq!(queued(&transfers), ["large", "small", "middle"]);
        transfers.cancel("large");
        assert_eq!(queued(&transfers), ["small", "middle"]);
        // Also of the version that is announced next.
        transfers.insert("large".into(), fetch(1, 40, Purpose::Live));
        assert_eq!(queued(&transfers), ["large", "small", "middle"]);
        // What is only looked at is no version of the project's.
        transfers.insert("seen".into(), fetch(1, 1, Purpose::Preview));
        assert!(transfers.record("seen").is_none());
    }
}
