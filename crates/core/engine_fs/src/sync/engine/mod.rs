//! One copy of the project taking part in a session.
//!
//! The protocol is symmetric: a replica announces the versions it makes, the
//! receiver pulls the content it lacks, and version vectors say whether the
//! two changed a file at once. [`Routing`] alone decides who is told. Nothing
//! waits for an answer before it applies locally; an announcement is repeated
//! until it is acknowledged, so loss and duplication cost only time.
//!
//! No IO of its own besides the project folder: the caller moves the bytes
//! ([`Replica::receive`], [`Replica::poll`]) and tells the time. Everything
//! here reads and hashes files, so it runs on a task, never on a UI thread.

mod apply;
mod join;
mod transfer;

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;

use anyhow::{bail, ensure, Result};
use rayon::prelude::*;

use super::disk::{ProjectDisk, EMPTY_FOLDER};
use super::routing::{Peer, PeerId, Routing, ThroughAuthority};
use super::rules::Rules;
use super::scan::{self, HashCache};
use super::state::{self, State};
use super::tree::Tree;
use super::version::{Record, ReplicaId, VersionVector};
use super::wire::{DirItem, Message, MAX_BLOCK, MAX_ITEMS, PROTOCOL};
use crate::providers::FsProvider;
use crate::sync_plan::Hash;
use crate::sync_status::{Direction, FileState, SessionPhase, SyncCommand, SyncStatusStore};

/// Contents up to this size travel inside the announcement.
pub const INLINE: u64 = (MAX_BLOCK - 4096) as u64;
/// Announcements waiting for an acknowledgement, per peer.
const UNACKED: usize = 512;
const UNACKED_BYTES: u64 = 8 << 20;
const TOMBSTONES: usize = 20_000;
const BLOBS_PER_POLL: usize = 32;

#[derive(Clone, Debug)]
pub struct Options {
    /// Files transferred at once.
    pub max_files: usize,
    /// Small files (one block at most) fetched at once, and their bytes.
    pub batch_files: usize,
    pub batch_bytes: u64,
    /// Content blocks requested and not yet received, over all files.
    pub window: usize,
    /// First wait before asking or announcing again; it doubles up to 16 times.
    pub retry_ms: u64,
    /// How often to look for changes made outside the editor.
    pub rescan_ms: u64,
    /// Carry out a join plan without conflicts without waiting.
    pub auto_accept: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_files: 4,
            batch_files: 1024,
            batch_bytes: 16 << 20,
            window: 64,
            retry_ms: 750,
            rescan_ms: 30_000,
            auto_accept: false,
        }
    }
}

struct Sent {
    /// `None`: not sent yet.
    at: Option<u64>,
    attempts: u32,
}

struct Link {
    authority: bool,
    /// Its Hello arrived.
    greeted: bool,
    replica: ReplicaId,
    /// The authority takes no changes from this participant.
    view_only: bool,
    hello_at: Option<u64>,
    outbox: HashMap<String, Sent>,
}

pub struct Replica {
    disk: ProjectDisk,
    rules: Rules,
    cache: HashCache,
    state: State,
    /// Versions made here that the session has not confirmed (participants).
    pending: HashMap<String, Record>,
    id: ReplicaId,
    project: u64,
    authority: bool,
    options: Options,
    store: Arc<SyncStatusStore>,
    routing: Box<dyn Routing>,
    links: HashMap<PeerId, Link>,
    out: VecDeque<(PeerId, Vec<u8>)>,
    transfer: transfer::Transfers,
    join: Option<join::Join>,
    /// Concurrent changes a person has to settle: the session's version.
    conflicts: HashMap<String, (PeerId, Record)>,
    /// A participant in [`SyncMode::AuthorityLaw`](crate::sync::SyncMode): a
    /// change that cannot be merged gives way to the authority's.
    law: bool,
    /// Versions seen lately, to find the common ancestor of two.
    history: HashMap<String, VecDeque<(VersionVector, Hash)>>,
    tree: Option<Tree>,
    /// Authority clock minus this one.
    clock_offset: i64,
    now_ms: u64,
    synced_once: bool,
    state_dirty: bool,
    saved_at: u64,
    cache_saved_at: u64,
    rescanned_at: u64,
    trimmed_at: u64,
    blob_backlog: Vec<(String, Hash)>,
}

impl Replica {
    /// Open the project at `root` for a session, as the authority or as a
    /// participant. Reads (and for the authority, hashes) the project.
    pub fn open(
        root: &Path,
        authority: bool,
        store: Arc<SyncStatusStore>,
        options: Options,
        now_ms: u64,
    ) -> Result<Self> {
        let disk = ProjectDisk::new(root, now_ms);
        let gitignore = disk
            .fs
            .read_file(&root.join(".gitignore"))
            .unwrap_or_default();
        let id = state::identity(&disk, "replica")?;
        let project = if authority {
            state::identity(&disk, "project")?
        } else {
            0
        };
        let cache = disk
            .fs
            .read_file(&disk.data("cache/sync/hashes.bin"))
            .ok()
            .and_then(|b| HashCache::load(&b).ok())
            .unwrap_or_default();
        transfer::drop_stale_partials(&disk);
        if authority {
            store.begin_authority(root);
        } else {
            store.begin(root);
        }
        let mut replica = Self {
            rules: Rules::new(&String::from_utf8_lossy(&gitignore)),
            disk,
            cache,
            state: State::default(),
            pending: HashMap::new(),
            id,
            project,
            authority,
            options,
            store,
            routing: Box::new(ThroughAuthority {
                is_authority: authority,
            }),
            links: HashMap::new(),
            out: VecDeque::new(),
            transfer: Default::default(),
            join: None,
            conflicts: HashMap::new(),
            law: false,
            history: HashMap::new(),
            tree: None,
            clock_offset: 0,
            now_ms,
            synced_once: false,
            state_dirty: false,
            saved_at: now_ms,
            cache_saved_at: now_ms,
            rescanned_at: now_ms,
            trimmed_at: now_ms,
            blob_backlog: Vec::new(),
        };
        if authority {
            // Hosting a copy makes it the authority's.
            crate::sync::mode::mark_participant(root, false)?;
            replica.state = State::load(&replica.disk, project);
            replica.rescan();
            replica.state.complete = true;
            replica.prune_tombstones();
            // What a later concurrent change is merged from.
            replica.queue_blobs();
            replica.save(true);
        }
        Ok(replica)
    }

    pub fn is_authority(&self) -> bool {
        self.authority
    }

    pub fn store(&self) -> &Arc<SyncStatusStore> {
        &self.store
    }

    /// A transport to another participant is up.
    pub fn connect(&mut self, peer: PeerId, peer_is_authority: bool, now_ms: u64) {
        self.now_ms = now_ms;
        let link = Link {
            authority: peer_is_authority,
            greeted: false,
            replica: 0,
            view_only: false,
            hello_at: None,
            outbox: HashMap::new(),
        };
        self.links.insert(peer, link);
        if peer_is_authority {
            self.lock(SessionPhase::Connecting);
        }
    }

    /// The authority's: whether changes `peer` announces are refused. Its
    /// requests for files are answered all the same.
    pub fn set_view_only(&mut self, peer: PeerId, view_only: bool) {
        if let Some(link) = self.links.get_mut(&peer) {
            link.view_only = view_only;
        }
    }

    /// The transport to `peer` is gone. A participant cannot edit again until
    /// it has synced anew; what it saved and was not confirmed is found again
    /// then.
    pub fn disconnect(&mut self, peer: PeerId) {
        // A save made just now is still one made while connected.
        self.take_local_writes();
        self.save(true);
        let Some(link) = self.links.remove(&peer) else {
            return;
        };
        self.out.retain(|(to, _)| *to != peer);
        self.transfer.forget_peer(peer);
        if link.authority && !self.authority {
            self.join = None;
            self.transfer = Default::default();
            self.conflicts.clear();
            self.store.set_plan(None);
            self.lock(SessionPhase::Disconnected);
        }
    }

    /// Leave the session: save and drop every file status.
    pub fn close(mut self) {
        self.take_local_writes();
        self.save(true);
        self.store.end();
        if !self.authority {
            crate::sync::mode::apply_lock(&self.store, self.disk.root());
        }
    }

    /// Bytes that arrived from `peer`. An error means the peer sent nonsense.
    pub fn receive(&mut self, peer: PeerId, bytes: &[u8], now_ms: u64) -> Result<()> {
        self.now_ms = now_ms;
        let message = Message::decode(bytes)?;
        let Some(link) = self.links.get(&peer) else {
            return Ok(());
        };
        if !link.greeted && !matches!(message, Message::Hello { .. }) {
            return Ok(());
        }
        // A save made just now is recorded before anything is compared with it.
        self.take_local_writes();
        match message {
            Message::Hello {
                protocol,
                replica,
                project,
                authority,
                now_ms: theirs,
            } => {
                ensure!(
                    protocol == PROTOCOL,
                    "the peer speaks protocol {protocol}, this is {PROTOCOL}"
                );
                self.hello(peer, replica, project, authority, theirs)?;
            }
            Message::DirRequest { path, from } => self.serve_listing(peer, path, from),
            Message::DirListing {
                path,
                from,
                total,
                items,
            } => self.listing(peer, path, from, total, items),
            Message::Announce {
                path,
                record,
                inline,
            } => self.announced(peer, path, record, inline),
            Message::Ack { path, version } => self.acked(peer, &path, &version),
            Message::Reject { path, current } => self.rejected(peer, path, current),
            Message::ListRequest { path, hash, first } => {
                self.serve_chunk_list(peer, path, hash, first)
            }
            Message::ChunkList {
                path,
                hash,
                first,
                total,
                chunks,
            } => self.chunk_list(peer, &path, hash, first, total, chunks),
            Message::Get {
                path,
                hash,
                offset,
                len,
            } => self.serve_block(peer, path, hash, offset, len),
            Message::Data {
                path,
                hash,
                offset,
                bytes,
            } => self.block(peer, &path, hash, offset, bytes),
            Message::Gone { path, hash } => self.gone(&path, hash),
            Message::GetFiles { files } => self.serve_files(peer, files),
            Message::Files { files } => {
                for (path, hash, bytes) in files {
                    self.block(peer, &path, hash, 0, bytes);
                }
            }
        }
        Ok(())
    }

    /// Act on commands and local writes, repeat what went unanswered, and
    /// take what is to be sent. Call after every batch of receives, when the
    /// store's waker fires, and a few times a second.
    pub fn poll(&mut self, now_ms: u64) -> Vec<(PeerId, Vec<u8>)> {
        self.now_ms = now_ms;
        self.follow_choice();
        for command in self.store.take_commands() {
            self.command(command);
        }
        self.take_local_writes();
        if self.options.rescan_ms > 0
            && now_ms.saturating_sub(self.rescanned_at) >= self.options.rescan_ms
        {
            if self.editing() {
                self.rescan();
            }
            self.rescanned_at = now_ms;
        }
        self.greet();
        self.request_listings();
        self.land_transfers();
        self.pump_transfers();
        // Files already here in full complete while being started.
        self.land_transfers();
        self.send_announcements();
        self.publish_counts();
        self.keep_some_blobs();
        self.save(false);
        // What arrived since the last call, by `receive` too.
        crate::watchers::adopt_synced_files(self.disk.root(), &self.disk.take_installed());
        self.out.drain(..).collect()
    }

    fn command(&mut self, command: SyncCommand) {
        match command {
            SyncCommand::Choose { path, choice } => self.choose(path, choice),
            SyncCommand::Accept => self.accept(),
            SyncCommand::Prioritize(path) => self.transfer.prioritize(path),
            SyncCommand::Preview(path) => self.preview(path),
            SyncCommand::Stop => self.stop_join(),
            SyncCommand::Rescan => {
                if self.editing() {
                    self.rescan();
                }
            }
        }
    }

    /// Whether changes made here are the session's business.
    fn editing(&self) -> bool {
        // A view-only participant's copy is followed too: a change made to it
        // anyway is sent, and the authority refuses it.
        self.authority || (self.join.is_none() && self.store.is_synced() && self.store.is_active())
    }

    fn lock(&mut self, phase: SessionPhase) {
        self.store.set_ready(false);
        self.phase(phase);
    }

    fn phase(&self, phase: SessionPhase) {
        self.store.update_progress(|p| p.phase = phase);
    }

    fn fail(&self, path: &str, why: impl std::fmt::Display) {
        tracing::warn!("sync: {path}: {why}");
        let why = why.to_string();
        self.store.update_progress(|p| {
            p.failures.retain(|(at, _)| at != path);
            if p.failures.len() < 256 {
                p.failures.push((path.to_owned(), why));
            }
        });
    }

    fn clear_failure(&self, path: &str) {
        self.store
            .update_progress(|p| p.failures.retain(|(at, _)| at != path));
    }

    fn send(&mut self, peer: PeerId, message: Message) {
        self.out.push_back((peer, message.encode()));
    }

    fn backoff(&self, attempts: u32) -> u64 {
        self.options.retry_ms << attempts.saturating_sub(1).min(4)
    }

    fn greet(&mut self) {
        if self.authority {
            return;
        }
        let due: Vec<PeerId> = self
            .links
            .iter()
            .filter(|(_, l)| {
                !l.greeted
                    && l.hello_at
                        .is_none_or(|at| self.now_ms >= at + self.options.retry_ms)
            })
            .map(|(id, _)| *id)
            .collect();
        for peer in due {
            if let Some(link) = self.links.get_mut(&peer) {
                link.hello_at = Some(self.now_ms);
            }
            self.send_hello(peer);
        }
    }

    fn send_hello(&mut self, peer: PeerId) {
        let hello = Message::Hello {
            protocol: PROTOCOL,
            replica: self.id,
            project: self.project,
            authority: self.authority,
            now_ms: self.now_ms,
        };
        self.send(peer, hello);
    }

    fn hello(
        &mut self,
        peer: PeerId,
        replica: ReplicaId,
        project: u64,
        authority: bool,
        theirs: u64,
    ) -> Result<()> {
        let Some(link) = self.links.get_mut(&peer) else {
            return Ok(());
        };
        ensure!(
            link.authority == authority,
            "the peer is not what the transport said"
        );
        let first = !link.greeted;
        let changed = link.replica != replica;
        link.greeted = true;
        link.replica = replica;
        if self.authority {
            if changed {
                link.outbox.clear();
            }
            self.send_hello(peer);
        } else if authority && first {
            if replica == self.id {
                bail!("this project copy claims to be the authority's: its .pulsar/sync folder was copied");
            }
            self.project = project;
            self.clock_offset = theirs as i64 - self.now_ms as i64;
            self.start_join(peer);
        }
        Ok(())
    }

    /// The version of `path` this replica holds.
    fn current(&self, path: &str) -> Option<&Record> {
        self.pending
            .get(path)
            .or_else(|| self.state.agreed.get(path))
    }

    /// A version made here, or (for the authority) any it takes.
    fn hold(&mut self, path: &str, record: Record) {
        if self.authority {
            self.agree(path, record);
        } else {
            self.remember(path, &record);
            self.pending.insert(path.to_owned(), record);
            self.state_dirty = true;
        }
    }

    /// A version the session holds too.
    /// A `.gitignore` may itself arrive or change during the session.
    fn load_rules(&mut self, path: &str) {
        let folder = match path.rsplit_once('/') {
            Some((folder, ".gitignore")) => folder,
            None if path == ".gitignore" => "",
            _ => return,
        };
        let text = self
            .disk
            .fs
            .read_file(&self.disk.absolute(path))
            .unwrap_or_default();
        self.rules.set(folder, &String::from_utf8_lossy(&text));
        self.tree = None;
    }

    fn agree(&mut self, path: &str, record: Record) {
        self.load_rules(path);
        // The version replaced may be the ancestor of one still on its way.
        if let Some(old) = self.state.agreed.get(path).cloned() {
            self.remember(path, &old);
        }
        self.remember(path, &record);
        // A join copies them all afterwards, in the background.
        if let Some(hash) = record.hash.as_ref().filter(|_| self.join.is_none()) {
            state::keep_blob(&self.disk, path, hash);
        }
        self.pending.remove(path);
        self.state.agreed.insert(path.to_owned(), record);
        self.state_dirty = true;
        self.tree = None;
    }

    /// Copy the text of every agreed version for later merges, a few at a
    /// time: tens of thousands of new files take minutes, and nothing should
    /// wait for them.
    fn queue_blobs(&mut self) {
        let text = self
            .state
            .agreed
            .iter()
            .filter(|(p, _)| super::merge::is_text_path(p));
        self.blob_backlog = text
            .filter_map(|(p, r)| Some((p.clone(), r.hash?)))
            .collect();
    }

    fn keep_some_blobs(&mut self) {
        let n = self.blob_backlog.len().min(BLOBS_PER_POLL);
        if n == 0 {
            return;
        }
        let batch: Vec<(String, Hash)> = self.blob_backlog.drain(..n).collect();
        state::keep_blobs(&self.disk, &batch);
        if self.blob_backlog.is_empty() {
            state::trim_blobs(&self.disk);
        }
    }

    fn remember(&mut self, path: &str, record: &Record) {
        let Some(hash) = record.hash else { return };
        let seen = self.history.entry(path.to_owned()).or_default();
        if seen
            .back()
            .is_none_or(|(v, h)| *v != record.version || *h != hash)
        {
            if seen.len() == 8 {
                seen.pop_front();
            }
            seen.push_back((record.version.clone(), hash));
        }
    }

    fn settled_state(&self) -> FileState {
        if self.authority {
            FileState::Authority
        } else {
            FileState::Cached
        }
    }

    fn set_status(&self, path: &str, state: FileState) {
        self.store.set_state(Path::new(path), state);
    }

    /// Record what `path` holds if it is not the version held, and tell the
    /// session.
    fn refresh(&mut self, path: &str) {
        let looked = look(&self.disk, path);
        self.record_look(path, looked);
    }

    /// [`Self::refresh`] for many files: read and hashed at once.
    fn refresh_all(&mut self, paths: &[String]) {
        let disk = &self.disk;
        let looked: Vec<Looked> = paths.par_iter().map(|p| look(disk, p)).collect();
        for (path, looked) in paths.iter().zip(looked) {
            self.record_look(path, looked);
        }
    }

    fn record_look(&mut self, path: &str, looked: Looked) {
        let Looked { other, seen } = looked;
        if other && self.current(path).is_none_or(|r| r.hash.is_none()) {
            return;
        }
        let disk = match seen {
            Ok(seen) => self.cache.record(path, seen),
            // Never taken for a deletion; the next scan looks again.
            Err(error) => return self.fail(path, error),
        };
        let hash = disk.map(|d| d.hash);
        if let Some(kept) = self.state.kept.get(path) {
            if Some(*kept) == hash {
                return;
            }
            self.state.kept.remove(path);
        }
        let held = self.current(path);
        if held.and_then(|r| r.hash) == hash {
            // Saved with nothing changed.
            if !self.authority
                && hash.is_some()
                && !self.pending.contains_key(path)
                && !self.conflicts.contains_key(path)
            {
                self.set_status(path, FileState::Cached);
            }
            return;
        }
        // While a conflict is open the local copy is the person's to change.
        if self.conflicts.contains_key(path) {
            return;
        }
        let mut version = held.map(|r| r.version.clone()).unwrap_or_default();
        // The authority's first look at its project is not a change to it.
        if held.is_some() || self.state.complete {
            version.bump(self.id, self.now_ms);
        }
        let record = Record {
            hash,
            size: disk.map_or(0, |d| d.size),
            modified: disk
                .map_or(self.now_ms, |d| d.modified)
                .saturating_add_signed(self.clock_offset),
            version,
        };
        self.hold(path, record);
        self.load_rules(path);
        match hash {
            None => self.store.remove(Path::new(path)),
            Some(_) if self.authority => self.set_status(path, FileState::Authority),
            Some(_) => self.set_status(path, FileState::Modified),
        }
        self.announce(path, None);
    }

    fn announce(&mut self, path: &str, from: Option<PeerId>) {
        let peers: Vec<Peer> = self
            .links
            .iter()
            .filter(|(_, l)| l.greeted)
            .map(|(id, l)| Peer {
                id: *id,
                authority: l.authority,
            })
            .collect();
        for peer in self.routing.recipients(from, &peers) {
            if let Some(link) = self.links.get_mut(&peer) {
                link.outbox.insert(
                    path.to_owned(),
                    Sent {
                        at: None,
                        attempts: 0,
                    },
                );
            }
        }
    }

    fn take_local_writes(&mut self) {
        let writes = self.store.take_writes();
        // Before the join is done, the join itself finds what differs.
        if writes.is_empty() || !self.editing() {
            return;
        }
        let disk = &self.disk;
        let writes: Vec<(String, bool, bool, Option<String>)> = writes
            .into_par_iter()
            .map(|path| {
                let stat = disk.fs.lstat(&disk.absolute(&path));
                let folder = path.is_empty() || stat.is_some_and(|s| s.is_dir);
                let spelled = stat
                    .filter(|_| !folder)
                    .and_then(|_| disk.spelled_otherwise(&path));
                (path, folder, !folder && stat.is_none(), spelled)
            })
            .collect();
        let mut paths = Vec::new();
        for (mut path, folder, gone, spelled) in writes {
            if folder || gone {
                let prefix = if path.is_empty() {
                    String::new()
                } else {
                    format!("{path}/")
                };
                let below = self
                    .state
                    .agreed
                    .range(prefix.clone()..)
                    .take_while(|(p, _)| p.starts_with(&prefix));
                paths.extend(below.map(|(p, _)| p.clone()));
                paths.extend(
                    self.pending
                        .keys()
                        .filter(|p| p.starts_with(&prefix))
                        .cloned(),
                );
            }
            if folder {
                self.files_below(&path, &mut paths);
            } else if !gone || self.current(&path).is_some() {
                // A new file written through another spelling is sent under
                // the one it has.
                if self.current(&path).is_none() {
                    path = spelled.unwrap_or(path);
                }
                paths.push(path);
            }
        }
        // A write can empty a folder or fill one: look at the markers of the
        // folders written into as well.
        let markers: Vec<String> = paths
            .iter()
            .filter_map(|p| p.rsplit_once('/'))
            .map(|(folder, _)| format!("{folder}/{EMPTY_FOLDER}"))
            .collect();
        paths.extend(markers);
        paths.sort();
        paths.dedup();
        paths.retain(|p| self.rules.allows(p));
        self.refresh_all(&paths);
        // Recorded at once: a participant's save must outlive a crash.
        if !self.authority {
            self.save_state();
        }
    }

    fn files_below(&self, folder: &str, out: &mut Vec<String>) {
        let full = if folder.is_empty() {
            self.disk.root().to_path_buf()
        } else {
            self.disk.absolute(folder)
        };
        if !folder.is_empty() && self.disk.is_empty_folder(&full) {
            out.push(format!("{folder}/{EMPTY_FOLDER}"));
        }
        for (name, stat) in self.disk.fs.scan_dir(&full).unwrap_or_default() {
            let path = if folder.is_empty() {
                name
            } else {
                format!("{folder}/{name}")
            };
            if stat.is_link || self.rules.ignored(&path, stat.is_dir) {
                continue;
            }
            if stat.is_dir {
                self.files_below(&path, out);
            } else {
                out.push(path);
            }
        }
    }

    /// Compare the whole project with what is held: changes made by other
    /// programs, or writes that did not come through the engine.
    fn rescan(&mut self) {
        let entries = self.cache.scan(&self.disk, &mut self.rules, &|_, _| {});
        let mut changed = Vec::new();
        let mut seen = std::collections::HashSet::with_capacity(entries.len());
        for entry in &entries {
            seen.insert(entry.path.as_str());
            match self.current(&entry.path) {
                Some(record) if record.hash == Some(entry.hash) => {}
                _ => changed.push(entry.path.clone()),
            }
        }
        let held = self.state.agreed.iter().chain(self.pending.iter());
        changed.extend(
            held.filter(|(p, r)| {
                r.hash.is_some() && !seen.contains(p.as_str()) && self.rules.allows(p)
            })
            .map(|(p, _)| p.clone()),
        );
        changed.sort();
        changed.dedup();
        // The authority's first scan is one batch: no hashing twice.
        if self.authority && !self.state.complete {
            for entry in entries {
                let record = Record {
                    hash: Some(entry.hash),
                    size: entry.size,
                    modified: entry.modified,
                    ..Default::default()
                };
                self.state.agreed.insert(entry.path, record);
            }
            self.state_dirty = true;
        } else {
            self.refresh_all(&changed);
        }
        if self.authority {
            let states = self.state.agreed.iter().filter(|(_, r)| r.hash.is_some());
            self.store
                .set_states(states.map(|(p, _)| (Path::new(p), FileState::Authority)));
        }
    }

    fn prune_tombstones(&mut self) {
        let mut dead: Vec<(u64, String)> = self
            .state
            .agreed
            .iter()
            .filter(|(_, r)| r.hash.is_none())
            .map(|(p, r)| (r.modified, p.clone()))
            .collect();
        if dead.len() > TOMBSTONES {
            dead.sort();
            for (_, path) in &dead[..dead.len() - TOMBSTONES] {
                self.state.agreed.remove(path);
            }
            self.state_dirty = true;
        }
    }

    fn serve_listing(&mut self, peer: PeerId, path: String, from: u32) {
        let tree = self.tree.get_or_insert_with(|| {
            let shared = self
                .state
                .agreed
                .iter()
                .filter(|(p, _)| self.rules.allows(p));
            Tree::build(shared.map(|(p, r)| (p.as_str(), r)))
        });
        let all = tree.items(&path);
        let total = all.len() as u32;
        let mut bytes = 0;
        let items: Vec<DirItem> = all
            .iter()
            .skip(from as usize)
            .take(MAX_ITEMS)
            .take_while(|item| {
                bytes += match item {
                    DirItem::File { name, record } => name.len() + 64 + record.version.0.len() * 16,
                    DirItem::Dir { name, .. } => name.len() + 40,
                };
                bytes < 200 * 1024
            })
            .cloned()
            .collect();
        self.send(
            peer,
            Message::DirListing {
                path,
                from,
                total,
                items,
            },
        );
    }

    fn send_announcements(&mut self) {
        let peers: Vec<PeerId> = self.links.keys().copied().collect();
        let mut sending: Vec<(PeerId, String, Record)> = Vec::new();
        for peer in peers {
            let Some(link) = self.links.get(&peer) else {
                continue;
            };
            let waiting = |s: &Sent| {
                s.at.is_some_and(|at| self.now_ms < at + self.backoff(s.attempts))
            };
            let mut free = UNACKED;
            let mut bytes = 0u64;
            let size = |path: &str| {
                self.current(path)
                    .map_or(0, |r| if r.size <= INLINE { r.size } else { 0 })
            };
            for (path, _) in link.outbox.iter().filter(|(_, s)| waiting(s)) {
                free = free.saturating_sub(1);
                bytes += size(path);
            }
            let mut due: Vec<&String> = Vec::new();
            for (path, sent) in &link.outbox {
                if free == 0 || bytes >= UNACKED_BYTES {
                    break;
                }
                if !waiting(sent) {
                    due.push(path);
                    free -= 1;
                    bytes += size(path);
                }
            }
            let due: Vec<String> = due.into_iter().cloned().collect();
            for path in due {
                match self.current(&path).cloned() {
                    Some(record) => sending.push((peer, path, record)),
                    None => {
                        if let Some(link) = self.links.get_mut(&peer) {
                            link.outbox.remove(&path);
                        }
                    }
                }
            }
        }
        // Small contents travel along, read at once.
        let disk = &self.disk;
        let contents: Vec<Option<Option<Vec<u8>>>> = sending
            .par_iter()
            .map(|(_, path, record)| match record.hash {
                Some(hash) if record.size <= INLINE => {
                    let bytes = disk.read_at(path, 0, record.size as usize + 1).ok();
                    bytes.filter(|b| sha256(b) == hash).map(Some)
                }
                _ => Some(None),
            })
            .collect();
        for ((peer, path, record), inline) in sending.into_iter().zip(contents) {
            match inline {
                Some(inline) => self.send_announcement(peer, path, record, inline),
                // It changed again: record that, which announces it.
                None => self.refresh(&path),
            }
        }
    }

    fn send_announcement(
        &mut self,
        peer: PeerId,
        path: String,
        record: Record,
        inline: Option<Vec<u8>>,
    ) {
        if !self.authority && record.hash.is_some() {
            let status = FileState::Syncing {
                direction: Direction::Upload,
                done: 0,
                total: record.size,
            };
            self.set_status(&path, status);
        }
        if let Some(sent) = self
            .links
            .get_mut(&peer)
            .and_then(|l| l.outbox.get_mut(&path))
        {
            sent.at = Some(self.now_ms);
            sent.attempts += 1;
        }
        self.send(
            peer,
            Message::Announce {
                path,
                record,
                inline,
            },
        );
    }

    fn publish_counts(&mut self) {
        let pending = if self.authority {
            0
        } else {
            self.pending.len() as u32
        };
        let conflicts = self.conflicts.len() as u32;
        let joining = self.join.is_some();
        let current = self.transfer.current().map(str::to_owned);
        self.store.update_progress(|p| {
            p.pending_uploads = pending;
            match current {
                Some(path) => p.current = path,
                None if !joining => p.current.clear(),
                None => {}
            }
            if !joining {
                p.conflicts = conflicts;
            }
        });
    }

    fn save_state(&mut self) {
        // A participant learns which project this is from the authority.
        if self.project != 0 && self.state_dirty {
            self.saved_at = self.now_ms;
            match self
                .state
                .save(&self.disk, self.project, self.pending.iter())
            {
                Ok(()) => self.state_dirty = false,
                Err(error) => tracing::warn!("sync: could not save the session state: {error}"),
            }
        }
    }

    fn save(&mut self, now: bool) {
        let gap = if self.state.agreed.len() < 20_000 {
            250
        } else {
            2_000
        };
        if now || self.now_ms >= self.saved_at + gap {
            self.save_state();
        }
        if self.now_ms >= self.trimmed_at + 600_000 {
            self.trimmed_at = self.now_ms;
            self.disk.trim_trash();
        }
        if now || self.now_ms >= self.cache_saved_at + 15_000 {
            self.cache_saved_at = self.now_ms;
            if let Some(bytes) = self.cache.save() {
                if let Err(error) = self
                    .disk
                    .fs
                    .write_file_atomically(&self.disk.data("cache/sync/hashes.bin"), &bytes)
                {
                    tracing::warn!("sync: could not save the hash cache: {error}");
                }
            }
        }
    }
}

/// What is on disk at a path, read apart from the replica.
struct Looked {
    /// The name finds something spelled otherwise: nothing is at this path.
    other: bool,
    seen: Result<Option<scan::Seen>>,
}

fn look(disk: &ProjectDisk, path: &str) -> Looked {
    let other = disk.spelled_otherwise(path).is_some();
    let seen = if other {
        Ok(None)
    } else {
        scan::look(disk, path)
    };
    if let Ok(Some(seen)) = &seen {
        // What a later concurrent change is merged from.
        state::keep_blob(disk, path, &seen.hash());
    }
    Looked { other, seen }
}

impl Drop for Replica {
    fn drop(&mut self) {
        self.save(true);
    }
}

fn sha256(bytes: &[u8]) -> Hash {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).into()
}
