//! A participant's join: learn the authority's files (only the folders that
//! differ), plan, wait for a person where one is needed, carry the plan out,
//! and only then allow editing.

use crate::providers::FsProvider;
use crate::sync::disk::marked_folder;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use super::transfer::Purpose;
use super::Replica;
use crate::sync::merge;
use crate::sync::mode::{self, SyncMode};
use crate::sync::routing::PeerId;
use crate::sync::state::{self, State};
use crate::sync::tree::Tree;
use crate::sync::version::{Order, Record, VersionVector};
use crate::sync::wire::{DirItem, Message};
use crate::sync_plan::{self, Action, Choice, ConflictKind, Entry, Hash, History, SyncPlan};
use crate::sync_status::{FileState, SessionPhase};

/// Folder listings asked for at once.
const LISTINGS: usize = 32;

struct TextFiles;

impl History for TextFiles {
    fn is_text(&self, path: &str) -> bool {
        merge::is_text_path(path)
    }
}

pub(super) struct Join {
    peer: PeerId,
    /// Folders to list, from an index.
    wanted: VecDeque<(String, u32)>,
    asked: HashMap<String, (u32, u64, u32)>,
    /// The authority's versions, deletions included.
    remote: BTreeMap<String, Record>,
    local: Vec<Entry>,
    /// The local copy as the authority would list it.
    mine: Tree,
    plan: Option<SyncPlan>,
    merging: HashSet<String>,
    merged: HashMap<String, Vec<u8>>,
    choices: Vec<(Option<String>, Choice)>,
    executing: bool,
    downloading: HashSet<String>,
    failed: bool,
    /// The plan was made anew and not yet put up.
    fresh: bool,
    /// Stopped by a person: nothing is accepted on their behalf.
    held: bool,
    /// `None`: not chosen, so nothing may be carried out.
    mode: Option<SyncMode>,
    /// Accepts given up because files here moved under them.
    moved: u32,
}

impl Join {
    pub(super) fn version_of(&self, path: &str) -> Option<(PeerId, Record)> {
        self.remote.get(path).map(|r| (self.peer, r.clone()))
    }
}

impl Replica {
    pub(super) fn start_join(&mut self, peer: PeerId) {
        self.save(true);
        self.conflicts.clear();
        self.transfer = Default::default();
        self.state = State::load(&self.disk, self.project);
        self.pending = std::mem::take(&mut self.state.unsent).into_iter().collect();
        let mode = mode::mode(self.disk.root());
        self.lock(SessionPhase::Scanning);
        self.store.set_plan(None);
        let store = self.store.clone();
        let local = self
            .cache
            .scan(&self.disk, &mut self.rules, &|done, total| {
                store.update_progress(|p| (p.bytes_done, p.bytes_total) = (done, total));
            });
        // A file that cannot be read must not pass for a deleted one.
        if let Some(path) = self.cache.unreadable.first().cloned() {
            self.fail(&path, "cannot be read, so the copy cannot be compared");
            return self.phase(SessionPhase::Failed);
        }
        let mine = self.local_tree(&local);
        self.join = Some(Join {
            peer,
            wanted: VecDeque::from([(String::new(), 0)]),
            asked: HashMap::new(),
            remote: BTreeMap::new(),
            local,
            mine,
            plan: None,
            merging: HashSet::new(),
            merged: HashMap::new(),
            choices: Vec::new(),
            executing: false,
            downloading: HashSet::new(),
            failed: false,
            fresh: false,
            held: false,
            mode,
            moved: 0,
        });
        self.store.update_progress(|p| {
            (p.bytes_done, p.bytes_total) = (0, 0);
            p.failures.clear();
            p.phase = SessionPhase::Comparing;
        });
    }

    fn local_tree(&self, local: &[Entry]) -> Tree {
        let mut records: BTreeMap<&str, Record> = local
            .iter()
            .map(|e| {
                let agreed = self
                    .state
                    .agreed
                    .get(&e.path)
                    .filter(|r| r.hash == Some(e.hash));
                let record = agreed.cloned().unwrap_or(Record {
                    hash: Some(e.hash),
                    size: e.size,
                    modified: e.modified,
                    version: VersionVector::default(),
                });
                (e.path.as_str(), record)
            })
            .collect();
        for (path, record) in self.state.agreed.iter().filter(|(_, r)| r.hash.is_none()) {
            records.entry(path).or_insert_with(|| record.clone());
        }
        Tree::build(records.iter().map(|(p, r)| (*p, r)))
    }

    pub(super) fn request_listings(&mut self) {
        let Some(join) = self.join.as_mut() else {
            return;
        };
        let now = self.now_ms;
        let mut messages = Vec::new();
        for (path, (from, at, attempts)) in join.asked.iter_mut() {
            if now >= *at + (self.options.retry_ms << (*attempts - 1).min(4)) {
                (*at, *attempts) = (now, *attempts + 1);
                messages.push(Message::DirRequest {
                    path: path.clone(),
                    from: *from,
                });
            }
        }
        while join.asked.len() < LISTINGS {
            let Some((path, from)) = join.wanted.pop_front() else {
                break;
            };
            join.asked.insert(path.clone(), (from, now, 1));
            messages.push(Message::DirRequest { path, from });
        }
        let peer = join.peer;
        for message in messages {
            self.send(peer, message);
        }
    }

    pub(super) fn listing(
        &mut self,
        peer: PeerId,
        path: String,
        from: u32,
        total: u32,
        items: Vec<DirItem>,
    ) {
        let Some(join) = self.join.as_mut() else {
            return;
        };
        if join.peer != peer || join.asked.get(&path).is_none_or(|a| a.0 != from) {
            return;
        }
        join.asked.remove(&path);
        let count = items.len() as u32;
        let add = |remote: &mut BTreeMap<String, Record>, file: String, record: Record| {
            // An announcement that overtook the listing is newer.
            if remote
                .get(&file)
                .is_none_or(|r| record.version.compare(&r.version) == Order::After)
            {
                remote.insert(file, record);
            }
        };
        for item in items {
            let (name, is_dir) = match &item {
                DirItem::File { name, .. } => (name, false),
                DirItem::Dir { name, .. } => (name, true),
            };
            let full = if path.is_empty() {
                name.clone()
            } else {
                format!("{path}/{name}")
            };
            // Ignored here (or malformed) is never written here.
            if crate::sync::rules::check_path(&full).is_err()
                || self.rules.ignored(&full, is_dir)
                || name.contains('/')
            {
                continue;
            }
            match item {
                DirItem::File { record, .. } => add(&mut join.remote, full, record),
                DirItem::Dir { digest, .. } => {
                    if join.mine.digest(&full) == Some(digest) {
                        let mut files = Vec::new();
                        join.mine.files(&full, &mut files);
                        for (file, record) in files {
                            add(&mut join.remote, file, record);
                        }
                    } else {
                        join.wanted.push_back((full, 0));
                    }
                }
            }
        }
        if count > 0 && from + count < total {
            join.wanted.push_back((path, from + count));
        }
        if join.wanted.is_empty() && join.asked.is_empty() && join.plan.is_none() && !join.executing
        {
            self.make_plan();
        }
    }

    fn make_plan(&mut self) {
        let Some(join) = self.join.as_mut() else {
            return;
        };
        let authority: Vec<Entry> = join
            .remote
            .iter()
            .filter_map(|(path, r)| {
                Some(Entry {
                    path: path.clone(),
                    hash: r.hash?,
                    size: r.size,
                    modified: r.modified,
                })
            })
            .collect();
        // A file left alone before stays out, unless the session has that path
        // too: then it is compared like any other.
        let left_alone = |e: &&Entry| {
            self.state.kept.get(&e.path) == Some(&e.hash)
                && join.remote.get(&e.path).is_none_or(|r| r.hash.is_none())
        };
        let local: Vec<Entry> = join
            .local
            .iter()
            .filter(|e| !left_alone(e))
            .map(|e| Entry {
                modified: e.modified.saturating_add_signed(self.clock_offset),
                ..e.clone()
            })
            .collect();
        let kept = |path: &str| self.state.kept.contains_key(path);
        let base: Option<Vec<Entry>> = self.state.complete.then(|| {
            self.state
                .agreed
                .iter()
                .filter(|(path, _)| !kept(path))
                .filter_map(|(path, r)| {
                    Some(Entry {
                        path: path.clone(),
                        hash: r.hash?,
                        size: r.size,
                        modified: r.modified,
                    })
                })
                .collect()
        });
        let law = join.mode != Some(SyncMode::Merge);
        let mut plan = if law {
            authority_is_law(&authority, &join.local, &join.remote, &self.pending)
        } else {
            sync_plan::plan(base.as_deref(), &authority, &local, &TextFiles)
        };
        // A join cut short has no base yet, but what it brought is only behind.
        if !law && !self.state.complete {
            for step in plan.steps.iter_mut() {
                let brought = self.state.agreed.get(&step.path).and_then(|r| r.hash);
                let here = local
                    .binary_search_by(|e| e.path.cmp(&step.path))
                    .ok()
                    .map(|at| local[at].hash);
                if brought.is_some() && here == brought {
                    step.action = if step.theirs.is_some() {
                        Action::Download
                    } else {
                        Action::DeleteLocal
                    };
                    step.bytes = step.theirs.map_or(0, |t| t.1);
                }
            }
        }
        join.merging.clear();
        let mut inputs = Vec::new();
        for step in plan.steps.iter_mut().filter(|s| s.action == Action::Merge) {
            let base = self.state.agreed.get(&step.path).and_then(|r| r.hash);
            match (
                base.filter(|h| state::blob(&self.disk, h).is_some()),
                join.remote.get(&step.path),
            ) {
                (Some(_), Some(record)) => inputs.push((step.path.clone(), record.clone())),
                _ => step.action = Action::Conflict(ConflictKind::BothChanged),
            }
        }
        if law {
            // What the authority ignores is not this copy's to lose, and its
            // `.gitignore` files may not be here yet: read them first.
            let local = &join.local;
            let here = |p: &str| {
                local
                    .binary_search_by(|e| e.path.as_str().cmp(p))
                    .ok()
                    .map(|at| local[at].hash)
            };
            let removes = plan.steps.iter().any(|s| s.action == Action::DeleteLocal);
            let ignores = join.remote.iter().filter(|(p, r)| {
                removes
                    && r.hash.is_some()
                    && p.rsplit('/').next() == Some(".gitignore")
                    && here(p) != r.hash
            });
            inputs.extend(ignores.map(|(p, r)| (p.clone(), r.clone())));
        }
        join.merging = inputs.iter().map(|(p, _)| p.clone()).collect();
        join.plan = Some(plan);
        join.fresh = true;
        let peer = join.peer;
        for (path, record) in inputs {
            self.fetch(peer, path, record, Purpose::Merge, None);
        }
        self.publish_plan();
    }

    /// The session's side of a text merge arrived: try it.
    pub(super) fn join_merge_input(&mut self, path: String, staged: Option<PathBuf>) {
        if let Some(staged) = &staged {
            self.store.set_theirs(&path, Some(staged.clone()));
        }
        let Some(join) = self.join.as_mut() else {
            return;
        };
        if !join.merging.remove(&path) {
            return;
        }
        if join.mode != Some(SyncMode::Merge) {
            let text = staged
                .and_then(|s| self.disk.fs.read_file(&s).ok())
                .unwrap_or_default();
            let folder = path.rsplit_once('/').map_or("", |p| p.0);
            self.rules.set(folder, &String::from_utf8_lossy(&text));
            let rules = &self.rules;
            if let Some(plan) = join.plan.as_mut() {
                plan.steps
                    .retain(|s| s.action != Action::DeleteLocal || !rules.ignored(&s.path, false));
            }
            return self.publish_plan();
        }
        let read = |b: Vec<u8>| (b.len() as u64 <= state::BLOB_LIMIT).then_some(b);
        let limit = state::BLOB_LIMIT as usize + 1;
        let merged = (|| {
            let base = state::blob(&self.disk, &self.state.agreed.get(&path)?.hash?)?;
            let theirs = read(self.disk.fs.read_at(&staged?, 0, limit).ok()?)?;
            let mine = read(self.disk.read_at(&path, 0, limit).ok()?)?;
            merge::merge_text(&base, &mine, &theirs)
        })();
        match merged {
            Some(merged) => {
                join.merged.insert(path, merged);
            }
            None => {
                if let Some(step) = join
                    .plan
                    .as_mut()
                    .and_then(|p| p.steps.iter_mut().find(|s| s.path == path))
                {
                    step.action = Action::Conflict(ConflictKind::BothChanged);
                }
            }
        }
        self.publish_plan();
    }

    fn publish_plan(&mut self) {
        let Some(join) = self.join.as_mut() else {
            return;
        };
        if !join.merging.is_empty() {
            return;
        }
        let Some(mut plan) = join.plan.clone() else {
            return;
        };
        for (path, choice) in &join.choices {
            resolve(&mut plan, path.as_deref(), *choice);
        }
        let conflicts = plan.conflicts().count() as u32;
        let downloads = plan.steps.iter().filter(|s| s.action == Action::Download);
        let (files, bytes) = (downloads.count() as u32, plan.download_bytes());
        let nothing = plan.steps.iter().all(|s| s.action == Action::KeepLocal);
        let fresh = std::mem::take(&mut join.fresh);
        // Something that keeps writing must not have us replanning for ever.
        let trusted = !join.held && join.moved < 3;
        let auto = join.mode == Some(SyncMode::AuthorityLaw)
            || self.options.auto_accept
            || self.synced_once;
        let auto = join.mode.is_some() && conflicts == 0 && (nothing || trusted && auto);
        // A person reads this copy: an empty folder travels as a marker file.
        for step in &mut plan.steps {
            if let Some(folder) = marked_folder(&step.path) {
                step.path = format!("{folder} (empty folder)");
            }
        }
        self.store.set_plan(Some(plan));
        self.store.update_progress(|p| {
            p.review = p.review.wrapping_add(u32::from(fresh));
            p.current.clear();
            if !auto {
                p.phase = SessionPhase::AwaitingAccept;
            }
            p.conflicts = conflicts;
            (p.files_done, p.files_total, p.bytes_done, p.bytes_total) = (0, files, 0, bytes);
        });
        if auto {
            self.accept();
        }
    }

    /// A held join goes on once a mode is stored.
    pub(super) fn follow_choice(&mut self) {
        let held = self
            .join
            .as_ref()
            .is_some_and(|j| j.mode.is_none() && j.plan.is_some() && j.merging.is_empty());
        if !held {
            return;
        }
        let Some(chosen) = mode::mode(self.disk.root()) else {
            return;
        };
        let Some(join) = self.join.as_mut() else {
            return;
        };
        join.mode = Some(chosen);
        match chosen {
            // The plan shown is the one carried out.
            SyncMode::AuthorityLaw => self.publish_plan(),
            SyncMode::Merge => {
                join.plan = None;
                self.make_plan();
            }
        }
    }

    pub(super) fn choose_in_plan(&mut self, path: Option<String>, choice: Choice) {
        let Some(join) = self.join.as_mut() else {
            return;
        };
        if join.executing {
            return;
        }
        if path.is_none() {
            join.choices.clear();
        }
        join.choices.push((path, choice));
        if join.plan.is_some() {
            self.publish_plan();
        }
    }

    pub(super) fn accept(&mut self) {
        let Some(join) = self.join.as_mut() else {
            return;
        };
        if join.executing || !join.merging.is_empty() || join.mode.is_none() {
            return;
        }
        let Some(mut plan) = join.plan.clone() else {
            return;
        };
        for (path, choice) in &join.choices {
            resolve(&mut plan, path.as_deref(), *choice);
        }
        if plan.conflicts().next().is_some() {
            return;
        }
        // Another program may have written since the plan was made.
        let planned: HashMap<&str, Hash> = join
            .local
            .iter()
            .map(|e| (e.path.as_str(), e.hash))
            .collect();
        let moved: Vec<String> = plan
            .steps
            .iter()
            .filter(|s| {
                self.cache.current(&self.disk, &s.path).map(|f| f.hash)
                    != planned.get(s.path.as_str()).copied()
            })
            .map(|s| s.path.clone())
            .collect();
        if !moved.is_empty() {
            join.local = self.cache.scan(&self.disk, &mut self.rules, &|_, _| {});
            join.plan = None;
            join.merged.clear();
            join.moved += 1;
            self.phase(SessionPhase::Comparing);
            return self.make_plan();
        }
        // From here on this copy is edited only while connected.
        if let Err(error) = mode::mark_participant(self.disk.root(), true) {
            return self.join_failed(".pulsar/sync/participant", error);
        }
        let Some(join) = self.join.as_mut() else {
            return;
        };
        join.executing = true;
        let law = join.mode == Some(SyncMode::AuthorityLaw);
        self.law = law;
        join.held = false;
        let peer = join.peer;
        let remote = join.remote.clone();
        let merged = std::mem::take(&mut join.merged);
        let here: HashMap<String, Entry> = join
            .local
            .iter()
            .map(|e| (e.path.clone(), e.clone()))
            .collect();
        let stepped: HashSet<String> = plan.steps.iter().map(|s| s.path.clone()).collect();
        self.phase(SessionPhase::Transferring);

        // What was saved but not confirmed is only what the plan still sends.
        let sending: HashSet<&str> = plan
            .steps
            .iter()
            .filter(|s| matches!(s.action, Action::Upload | Action::DeleteRemote))
            .map(|s| s.path.as_str())
            .collect();
        let unsent: HashMap<String, Record> = std::mem::take(&mut self.pending);
        let unsent: HashMap<String, Record> = unsent
            .into_iter()
            .filter(|(p, _)| law && sending.contains(p.as_str()))
            .collect();
        if law {
            self.state.kept.clear();
        }

        // Everything the two sides already agree on.
        self.state.agreed.retain(|path, _| {
            remote.contains_key(path) || here.contains_key(path) || stepped.contains(path.as_str())
        });
        let mut matching = Vec::new();
        for (path, record) in &remote {
            if !stepped.contains(path.as_str()) && here.get(path).map(|e| e.hash) == record.hash {
                if record.hash.is_some() {
                    matching.push(path.clone());
                }
                self.state.agreed.insert(path.clone(), record.clone());
            }
        }
        self.state_dirty = true;
        self.store
            .set_states(matching.iter().map(|p| (Path::new(p), FileState::Cached)));

        // Deletions first: a file renamed only by case must go before it comes.
        let mut steps = plan.steps;
        steps.sort_by_key(|s| s.action != Action::DeleteLocal);
        let mut downloads = Vec::new();
        for step in steps {
            let path = step.path;
            let theirs = remote.get(&path).cloned().unwrap_or_default();
            let mut version = self
                .state
                .agreed
                .get(&path)
                .map(|r| r.version.clone())
                .unwrap_or_default();
            version.join(&theirs.version);
            match step.action {
                Action::Download => {
                    self.set_status(&path, FileState::RemoteOnly);
                    downloads.push((path, theirs));
                }
                Action::DeleteLocal => match self.disk.delete(&path) {
                    Ok(()) => {
                        let _ = self.cache.rehash(&self.disk, &path);
                        self.agree(&path, theirs);
                    }
                    Err(error) => self.join_failed(&path, error),
                },
                Action::Upload | Action::DeleteRemote if unsent.contains_key(&path) => {
                    // Sent as it was saved, so a change made meanwhile is
                    // seen as concurrent.
                    let record = unsent[&path].clone();
                    if record.hash.is_some() {
                        self.set_status(&path, FileState::Modified);
                    }
                    self.hold(&path, record);
                    self.announce(&path, None);
                }
                Action::Upload | Action::DeleteRemote => {
                    version.bump(self.id, self.now_ms);
                    let local = here.get(&path);
                    let record = Record {
                        hash: local.map(|e| e.hash),
                        size: local.map_or(0, |e| e.size),
                        modified: local
                            .map_or(self.now_ms, |e| e.modified)
                            .saturating_add_signed(self.clock_offset),
                        version,
                    };
                    if record.hash.is_some() {
                        self.set_status(&path, FileState::Modified);
                    }
                    self.hold(&path, record);
                    self.announce(&path, None);
                }
                Action::Merge => match merged.get(&path) {
                    Some(bytes) => {
                        self.remember(&path, &theirs);
                        self.write_merged(&path, bytes, version);
                    }
                    None => self.join_failed(&path, "the merge was lost"),
                },
                Action::KeepLocal => {
                    if let Some(local) = here.get(&path) {
                        self.state.kept.insert(path, local.hash);
                        self.state_dirty = true;
                    }
                }
                Action::Conflict(_) => {}
            }
        }
        if let Some(join) = self.join.as_mut() {
            join.downloading = downloads.iter().map(|(p, _)| p.clone()).collect();
        }
        for (path, record) in downloads {
            self.fetch(peer, path, record, Purpose::Join, None);
        }
        self.join_settled();
    }

    /// Stop the accepted plan's transfers and compare afresh, for review.
    pub(super) fn stop_join(&mut self) {
        let Some(join) = self.join.as_ref().filter(|j| j.executing) else {
            return;
        };
        let (peer, choices) = (join.peer, join.choices.clone());
        self.state_dirty = true;
        self.save(true);
        self.start_join(peer);
        if let Some(join) = self.join.as_mut() {
            join.choices = choices;
            join.held = true;
        }
    }

    fn join_failed(&mut self, path: &str, why: impl std::fmt::Display) {
        self.fail(path, why);
        if let Some(join) = self.join.as_mut() {
            join.failed = true;
        }
        self.phase(SessionPhase::Failed);
    }

    pub(super) fn join_progress(&mut self, bytes: u64) {
        self.store
            .update_progress(|p| p.bytes_done = (p.bytes_done + bytes).min(p.bytes_total));
    }

    pub(super) fn join_downloaded(
        &mut self,
        path: String,
        record: Record,
        staged: Option<PathBuf>,
    ) {
        match staged {
            Some(staged) => self.join_install(vec![(path, record, staged)]),
            None => {
                if !self
                    .join
                    .as_ref()
                    .is_some_and(|j| j.downloading.contains(&path))
                {
                    return;
                }
                if let Err(error) = self.disk.delete(&path) {
                    return self.join_failed(&path, error);
                }
                let _ = self.cache.rehash(&self.disk, &path);
                self.join_stored(path, record);
                self.join_settled();
            }
        }
    }

    /// Put a batch of verified downloads in place, many at once.
    pub(super) fn join_install(&mut self, mut files: Vec<(String, Record, PathBuf)>) {
        let Some(join) = self.join.as_ref() else {
            return;
        };
        files.retain(|(path, ..)| join.downloading.contains(path));
        let placing: Vec<(String, PathBuf)> = files
            .iter()
            .map(|(p, _, s)| (p.clone(), s.clone()))
            .collect();
        let placed = self.place(&placing);
        for ((path, record, _), placed) in files.into_iter().zip(placed) {
            match placed {
                Ok(modified_ns) => {
                    if let Some(hash) = record.hash {
                        self.cache.put(&path, hash, record.size, modified_ns);
                    }
                    self.join_stored(path, record);
                }
                Err(error) => self.join_failed(&path, error),
            }
        }
        self.join_settled();
    }

    fn join_stored(&mut self, path: String, record: Record) {
        self.state.kept.remove(&path);
        self.clear_failure(&path);
        if record.hash.is_some() {
            self.set_status(&path, FileState::Cached);
        }
        self.agree(&path, record);
        if let Some(join) = self.join.as_mut() {
            join.downloading.remove(&path);
        }
        self.store.update_progress(|p| {
            p.files_done += 1;
            p.current = path;
        });
    }

    fn join_settled(&mut self) {
        if !self
            .join
            .as_ref()
            .is_some_and(|j| j.executing && j.downloading.is_empty() && !j.failed)
        {
            return;
        }
        self.join = None;
        self.synced_once = true;
        self.state.complete = true;
        self.state_dirty = true;
        self.queue_blobs();
        self.disk.trim_trash();
        self.save(true);
        self.publish_conflicts();
        self.store.set_ready(true);
        self.phase(SessionPhase::Ready);
    }

    /// Whether the join took the announcement; otherwise it is handled like
    /// any other.
    pub(super) fn announced_while_joining(
        &mut self,
        peer: PeerId,
        path: &str,
        record: &Record,
    ) -> bool {
        let Some(join) = self.join.as_mut() else {
            return false;
        };
        let newer = join
            .remote
            .get(path)
            .is_none_or(|r| record.version.compare(&r.version) != Order::Before);
        if join.executing {
            if join.downloading.contains(path) {
                // Also when the content went away and the same version is
                // announced again.
                if newer
                    && (join.remote.get(path) != Some(record)
                        || self.transfer.record(path).is_none())
                {
                    join.remote.insert(path.to_owned(), record.clone());
                    self.transfer.cancel(path);
                    self.fetch(peer, path.to_owned(), record.clone(), Purpose::Join, None);
                }
                self.send(
                    peer,
                    Message::Ack {
                        path: path.to_owned(),
                        version: record.version.clone(),
                    },
                );
                return true;
            }
            return false;
        }
        let changed = newer && join.remote.get(path) != Some(record);
        if changed {
            join.remote.insert(path.to_owned(), record.clone());
        }
        let replan = changed && join.plan.is_some();
        if replan {
            join.plan = None;
            join.merged.clear();
            for merging in std::mem::take(&mut join.merging) {
                self.transfer.cancel(&merging);
            }
        }
        self.send(
            peer,
            Message::Ack {
                path: path.to_owned(),
                version: record.version.clone(),
            },
        );
        if replan {
            self.make_plan();
        }
        true
    }
}

/// The authority's copy, exactly, except for saves it has not seen yet.
fn authority_is_law(
    authority: &[Entry],
    local: &[Entry],
    remote: &BTreeMap<String, Record>,
    unsent: &HashMap<String, Record>,
) -> SyncPlan {
    let mut paths: BTreeMap<&str, (Option<&Entry>, Option<&Entry>)> = BTreeMap::new();
    for e in authority {
        paths.entry(&e.path).or_default().0 = Some(e);
    }
    for e in local {
        paths.entry(&e.path).or_default().1 = Some(e);
    }
    for path in unsent.keys() {
        paths.entry(path).or_default();
    }
    let steps = paths
        .into_iter()
        .filter_map(|(path, (theirs, mine))| {
            let (there, here) = (theirs.map(|e| e.hash), mine.map(|e| e.hash));
            if there == here {
                return None;
            }
            let send = unsent.get(path).is_some_and(|saved| {
                saved.hash == here
                    && remote.get(path).is_none_or(|r| {
                        !matches!(
                            r.version.compare(&saved.version),
                            Order::After | Order::Equal
                        )
                    })
            });
            let action = match (send, here, there) {
                (true, Some(_), _) => Action::Upload,
                (true, None, _) => Action::DeleteRemote,
                (false, _, Some(_)) => Action::Download,
                (false, _, None) => Action::DeleteLocal,
            };
            let size = |e: Option<&Entry>| e.map(|e| (e.modified, e.size));
            let moved = match action {
                Action::Download => theirs,
                Action::Upload => mine,
                _ => None,
            };
            Some(sync_plan::Step {
                path: path.to_owned(),
                action,
                bytes: moved.map_or(0, |e| e.size),
                theirs: size(theirs),
                mine: size(mine),
            })
        })
        .collect();
    SyncPlan { steps }
}

fn resolve(plan: &mut SyncPlan, path: Option<&str>, choice: Choice) {
    match path {
        None => {
            plan.resolve_all(choice);
        }
        Some(path) => {
            let Some(step) = plan.steps.iter_mut().find(|s| s.path == path) else {
                return;
            };
            if !matches!(step.action, Action::Conflict(_)) {
                return;
            }
            if let Some(action) = step.resolve(choice) {
                step.action = action;
                step.bytes = match action {
                    Action::Download => step.theirs.map_or(0, |t| t.1),
                    Action::Upload => step.mine.map_or(0, |m| m.1),
                    _ => 0,
                };
            }
        }
    }
}
