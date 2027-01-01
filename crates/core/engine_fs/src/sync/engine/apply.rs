//! What happens to a version that arrives: apply it, merge it with one made at
//! the same time, or ask a person.

use std::path::Path;

use super::transfer::Purpose;
use super::{sha256, Replica};
use crate::sync::merge;
use crate::sync::routing::PeerId;
use crate::sync::state;
use crate::sync::version::{Order, Record, VersionVector};
use crate::sync::wire::Message;
use crate::sync_plan::{Action, Choice, ConflictKind, Hash, Step, SyncPlan};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use rayon::prelude::*;

use crate::sync_status::FileState;
use crate::sync_status::SyncNotice;

impl Replica {
    fn ack(&mut self, peer: PeerId, path: &str, version: VersionVector) {
        self.send(
            peer,
            Message::Ack {
                path: path.to_owned(),
                version,
            },
        );
    }

    fn order(mine: &Record, theirs: &Record) -> Order {
        match theirs.version.compare(&mine.version) {
            Order::Equal if theirs.hash != mine.hash => Order::Concurrent,
            order => order,
        }
    }

    pub(super) fn announced(
        &mut self,
        peer: PeerId,
        path: String,
        record: Record,
        inline: Option<Vec<u8>>,
    ) {
        // Never written, whoever asks; stop them asking.
        if !self.rules.allows(&path) {
            return self.ack(peer, &path, record.version);
        }
        if let Some(theirs) = inline.as_ref() {
            if record.hash != Some(sha256(theirs)) {
                return;
            }
        }
        if self.links.get(&peer).is_some_and(|l| l.view_only) {
            return self.refuse(peer, path, record);
        }
        if self.join.is_some() && self.announced_while_joining(peer, &path, &record) {
            return;
        }
        if let Some(fetching) = self.transfer.record(&path) {
            match record.version.compare(&fetching.version) {
                // A repeat: the acknowledgement follows the content.
                Order::Equal | Order::Before => return,
                _ => self.transfer.cancel(&path),
            }
        }
        self.refresh(&path);
        let held = self.current(&path).cloned().unwrap_or_default();
        // A file left alone at the join is this person's: ask before replacing it.
        let kept = self.state.kept.get(&path).copied();
        if record.hash.is_some() && kept.is_some() && kept != record.hash {
            self.ack(peer, &path, record.version.clone());
            return self.conflict(peer, path, record);
        }
        match Self::order(&held, &record) {
            Order::Equal | Order::Before => self.ack(peer, &path, held.version),
            _ if held.hash == record.hash => self.same_content(peer, &path, held, record),
            Order::After => self.fetch(peer, path, record, Purpose::Live, inline),
            Order::Concurrent => {
                if self.conflicts.contains_key(&path) {
                    self.ack(peer, &path, record.version.clone());
                    self.conflicts.insert(path, (peer, record));
                    self.publish_conflicts();
                } else if held.hash.is_some()
                    && record.hash.is_some()
                    && self.ancestor(&path, &held, &record).is_some()
                {
                    self.fetch(peer, path, record, Purpose::Live, inline);
                } else {
                    self.cannot_merge(peer, path, held, record);
                }
            }
        }
    }

    /// A version from a participant who may only look: nothing of it is taken.
    fn refuse(&mut self, peer: PeerId, path: String, record: Record) {
        self.refresh(&path);
        let held = self.current(&path).cloned().unwrap_or_default();
        match Self::order(&held, &record) {
            Order::Equal | Order::Before => self.ack(peer, &path, held.version),
            _ if held.hash == record.hash => self.ack(peer, &path, record.version),
            _ => self.send(
                peer,
                Message::Reject {
                    path,
                    current: held,
                },
            ),
        }
    }

    /// Both sides already hold the same bytes: only the versions differ.
    fn same_content(&mut self, peer: PeerId, path: &str, held: Record, theirs: Record) {
        let concurrent = Self::order(&held, &theirs) == Order::Concurrent;
        let mut record = theirs.clone();
        record.version.join(&held.version);
        self.agree(path, record);
        self.ack(peer, path, theirs.version);
        self.drop_announcement(peer, path);
        // The joined version has to reach whoever made the other one too.
        if self.authority {
            self.announce(path, if concurrent { None } else { Some(peer) });
        }
        if theirs.hash.is_some() {
            self.set_status(path, self.settled_state());
        }
    }

    fn drop_announcement(&mut self, peer: PeerId, path: &str) {
        if let Some(link) = self.links.get_mut(&peer) {
            link.outbox.remove(path);
        }
    }

    /// The newest content both versions were made from, if it was kept.
    fn ancestor(&self, path: &str, a: &Record, b: &Record) -> Option<Vec<u8>> {
        if !merge::is_text_path(path) {
            return None;
        }
        let before = |v: &VersionVector| {
            matches!(v.compare(&a.version), Order::Before | Order::Equal)
                && matches!(v.compare(&b.version), Order::Before | Order::Equal)
        };
        let agreed = self
            .state
            .agreed
            .get(path)
            .and_then(|r| r.hash.map(|h| (&r.version, h)));
        let mut best: Option<(&VersionVector, Hash)> = agreed.filter(|(v, _)| before(v));
        for (version, hash) in self.history.get(path).into_iter().flatten() {
            if before(version) && best.is_none_or(|(b, _)| version.compare(b) == Order::After) {
                best = Some((version, *hash));
            }
        }
        state::blob(&self.disk, &best?.1)
    }

    /// A transfer of a version announced during the session completed.
    pub(super) fn arrived(
        &mut self,
        peer: PeerId,
        path: String,
        record: Record,
        staged: Option<std::path::PathBuf>,
        take: bool,
    ) {
        self.refresh(&path);
        self.settle(peer, path, record, staged, take);
    }

    /// Many versions whose content is here: what only needs putting in place
    /// is done together, the rest one by one.
    pub(super) fn arrived_batch(&mut self, batch: Vec<(PeerId, String, Record, PathBuf, bool)>) {
        let paths: Vec<String> = batch.iter().map(|b| b.1.clone()).collect();
        self.refresh_all(&paths);
        let mut new = Vec::new();
        for (peer, path, record, staged, take) in batch {
            let held = self.current(&path).cloned().unwrap_or_default();
            let after = take || Self::order(&held, &record) == Order::After;
            if after && held.hash != record.hash {
                new.push((peer, path, record, staged));
            } else {
                self.settle(peer, path, record, Some(staged), take);
            }
        }
        let files: Vec<(String, PathBuf)> = new
            .iter()
            .map(|(_, p, _, s)| (p.clone(), s.clone()))
            .collect();
        let placed = self.place(&files);
        let blobs: Vec<(String, Hash)> = new
            .iter()
            .filter_map(|(_, p, r, _)| Some((p.clone(), r.hash?)))
            .collect();
        state::keep_blobs(&self.disk, &blobs);
        for ((peer, path, record, _), placed) in new.into_iter().zip(placed) {
            match placed {
                Ok(modified_ns) => self.installed(peer, path, record, Some(modified_ns)),
                // Unacknowledged, the version comes again and is retried.
                Err(error) => self.fail(&path, error),
            }
        }
    }

    /// Put verified files in place, many at once; each result is the file's
    /// modification time.
    pub(super) fn place(&mut self, files: &[(String, PathBuf)]) -> Vec<anyhow::Result<u128>> {
        let disk = &self.disk;
        let folded: Vec<bool> = files
            .par_iter()
            .map(|(p, _)| disk.spelled_otherwise(p).is_some())
            .collect();
        for ((path, _), _) in files.iter().zip(&folded).filter(|(_, folded)| **folded) {
            self.adopt_spelling(path);
        }
        let known: Vec<bool> = files
            .iter()
            .map(|(p, _)| self.current(p).is_some_and(|r| r.hash.is_some()))
            .collect();
        // Names that differ only by case go one after the other, so that the
        // second is seen to collide where the filesystem folds them.
        let mut names = HashSet::new();
        let (first, after): (Vec<usize>, Vec<usize>) =
            (0..files.len()).partition(|&at| names.insert(files[at].0.to_lowercase()));
        let disk = &self.disk;
        let mut placed: Vec<Option<anyhow::Result<u128>>> = files.iter().map(|_| None).collect();
        for (second, group) in [first, after].into_iter().enumerate() {
            // Looked up already, unless the first pass may have put a file there.
            let check: Vec<bool> = folded.iter().map(|folded| *folded || second == 1).collect();
            // One folder at a time per thread: renames into one folder wait on
            // each other, those into different folders do not.
            let mut folders: HashMap<&str, Vec<usize>> = HashMap::new();
            for at in group {
                folders
                    .entry(files[at].0.rsplit_once('/').map_or("", |p| p.0))
                    .or_default()
                    .push(at);
            }
            let folders: Vec<Vec<usize>> = folders.into_values().collect();
            let done: Vec<(usize, anyhow::Result<u128>)> = folders
                .par_iter()
                .flat_map_iter(|group| {
                    group.iter().map(|&at| {
                        let (path, staged) = &files[at];
                        let place = || {
                            if check[at] {
                                disk.check_case(path, known[at])?;
                            }
                            disk.install(staged, path)?;
                            Ok(disk
                                .fs
                                .lstat(&disk.absolute(path))
                                .map_or(0, |s| s.modified_ns))
                        };
                        (at, place())
                    })
                })
                .collect();
            for (at, result) in done {
                placed[at] = Some(result);
            }
        }
        placed
            .into_iter()
            .map(|p| p.unwrap_or_else(|| Err(anyhow::anyhow!("not placed"))))
            .collect()
    }

    /// A folder renamed only by letter case: once nothing the session holds
    /// is left under the old spelling, take the new one.
    fn adopt_spelling(&mut self, path: &str) {
        for _ in 0..64 {
            let Some(spelled) = self.disk.spelled_otherwise(path) else {
                return;
            };
            let Some(at) = path
                .split('/')
                .zip(spelled.split('/'))
                .position(|(a, b)| a != b)
            else {
                return;
            };
            let upto = |p: &str| p.split('/').take(at + 1).collect::<Vec<_>>().join("/");
            let (want, have) = (upto(path), upto(&spelled));
            // A file's own name: its removal under the old one comes first.
            if want == path {
                return;
            }
            let prefix = format!("{have}/");
            let below = self
                .state
                .agreed
                .range(prefix.clone()..)
                .take_while(|(p, _)| p.starts_with(&prefix));
            let mine = self.pending.iter().filter(|(p, _)| p.starts_with(&prefix));
            let held = below
                .map(|(_, r)| r)
                .chain(mine.map(|(_, r)| r))
                .any(|r| r.hash.is_some())
                || self.state.kept.keys().any(|p| p.starts_with(&prefix));
            if held || self.disk.rename_folder(&have, &want).is_err() {
                return;
            }
        }
    }

    fn settle(
        &mut self,
        peer: PeerId,
        path: String,
        record: Record,
        staged: Option<PathBuf>,
        take: bool,
    ) {
        let held = self.current(&path).cloned().unwrap_or_default();
        let order = if take {
            Order::After
        } else {
            Self::order(&held, &record)
        };
        match order {
            Order::Equal | Order::Before => self.ack(peer, &path, held.version),
            _ if held.hash == record.hash => self.same_content(peer, &path, held, record),
            Order::After => self.install(peer, path, record, staged),
            Order::Concurrent => {
                let merged = match (&staged, self.ancestor(&path, &held, &record)) {
                    (Some(staged), Some(base)) if held.hash.is_some() => self
                        .disk
                        .fs
                        .read_at(staged, 0, state::BLOB_LIMIT as usize + 1)
                        .ok()
                        .filter(|theirs| theirs.len() as u64 <= state::BLOB_LIMIT)
                        .and_then(|theirs| {
                            let mine = self
                                .disk
                                .read_at(&path, 0, state::BLOB_LIMIT as usize + 1)
                                .ok()?;
                            (mine.len() as u64 <= state::BLOB_LIMIT).then_some(())?;
                            merge::merge_text(&base, &mine, &theirs)
                        }),
                    _ => None,
                };
                match merged {
                    Some(merged) => {
                        let mut version = held.version.clone();
                        version.join(&record.version);
                        self.write_merged(&path, &merged, version);
                        self.ack(peer, &path, record.version);
                    }
                    None => self.cannot_merge(peer, path, held, record),
                }
            }
        }
    }

    /// Write a merge of two concurrent versions and announce it: it comes
    /// after both, so both sides take it.
    pub(super) fn write_merged(&mut self, path: &str, merged: &[u8], mut version: VersionVector) {
        let staging = self.disk.data("cache/sync/partial/merge.part");
        if let Err(error) = self.disk.write(path, merged, &staging) {
            return self.fail(path, error);
        }
        let disk = self.cache.rehash(&self.disk, path).ok().flatten();
        version.bump(self.id, self.now_ms);
        let record = Record {
            hash: disk.map(|d| d.hash),
            size: merged.len() as u64,
            modified: self.now_ms.saturating_add_signed(self.clock_offset),
            version,
        };
        if let Some(hash) = &record.hash {
            state::keep_blob(&self.disk, path, hash);
        }
        self.hold(path, record);
        self.set_status(
            path,
            if self.authority {
                FileState::Authority
            } else {
                FileState::Modified
            },
        );
        self.announce(path, None);
    }

    fn install(
        &mut self,
        peer: PeerId,
        path: String,
        record: Record,
        staged: Option<std::path::PathBuf>,
    ) {
        let written = match &staged {
            Some(staged) => {
                let file = [(path.clone(), staged.clone())];
                self.place(&file)
                    .pop()
                    .unwrap_or_else(|| Err(anyhow::anyhow!("not placed")))
                    .map(Some)
            }
            None => self.disk.delete(&path).map(|()| None),
        };
        match written {
            Ok(modified_ns) => self.installed(peer, path, record, modified_ns),
            // Unacknowledged, the version comes again and is retried.
            Err(error) => self.fail(&path, error),
        }
    }

    fn installed(&mut self, peer: PeerId, path: String, record: Record, modified_ns: Option<u128>) {
        match (record.hash, modified_ns) {
            // Verified already: no need to read it again.
            (Some(hash), Some(modified_ns)) => {
                self.cache.put(&path, hash, record.size, modified_ns)
            }
            _ => {
                let _ = self.cache.rehash(&self.disk, &path);
            }
        }
        self.clear_failure(&path);
        self.state.kept.remove(&path);
        self.drop_announcement(peer, &path);
        self.agree(&path, record.clone());
        match record.hash {
            Some(_) => self.set_status(&path, self.settled_state()),
            None => self.store.remove(Path::new(&path)),
        }
        self.ack(peer, &path, record.version);
        self.announce(&path, Some(peer));
    }

    fn cannot_merge(&mut self, peer: PeerId, path: String, held: Record, theirs: Record) {
        self.drop_announcement(peer, &path);
        // What the authority holds stays; its author is told.
        if self.authority {
            return self.send(
                peer,
                Message::Reject {
                    path,
                    current: held,
                },
            );
        }
        self.ack(peer, &path, theirs.version.clone());
        self.conflict(peer, path, theirs);
    }

    pub(super) fn conflict(&mut self, peer: PeerId, path: String, theirs: Record) {
        if self.law && !self.authority {
            // Authority is law: its version replaces ours, which goes to the
            // trash, and the person is told.
            tracing::info!("sync: {path}: replaced by the authority's version");
            self.drop_announcement(peer, &path);
            self.state.kept.remove(&path);
            self.store
                .notify(SyncNotice::Overruled { path: path.clone() });
            return self.fetch(peer, path, theirs, Purpose::Take, None);
        }
        self.set_status(&path, FileState::Conflict);
        for link in self.links.values_mut() {
            link.outbox.remove(&path);
        }
        self.conflicts.insert(path, (peer, theirs));
        self.publish_conflicts();
    }

    fn conflict_step(&mut self, path: &str, theirs: &Record) -> Step {
        // What is on disk is what the person would keep.
        let offset = self.clock_offset;
        let mine = self
            .cache
            .current(&self.disk, path)
            .map(|f| (f.modified.saturating_add_signed(offset), f.size));
        let theirs = theirs.hash.map(|_| (theirs.modified, theirs.size));
        let kind = match (mine, theirs) {
            (_, None) => ConflictKind::DeletedThere,
            (None, _) => ConflictKind::DeletedHere,
            _ => ConflictKind::BothChanged,
        };
        Step {
            path: path.to_owned(),
            action: Action::Conflict(kind),
            bytes: 0,
            theirs,
            mine,
        }
    }

    pub(super) fn publish_conflicts(&mut self) {
        if self.join.is_some() {
            return;
        }
        let open: Vec<(String, Record)> = self
            .conflicts
            .iter()
            .map(|(p, (_, t))| (p.clone(), t.clone()))
            .collect();
        let mut steps: Vec<Step> = open.iter().map(|(p, t)| self.conflict_step(p, t)).collect();
        steps.sort_by(|a, b| a.path.cmp(&b.path));
        let plan = (!steps.is_empty()).then_some(SyncPlan { steps });
        self.store.set_plan(plan);
    }

    pub(super) fn acked(&mut self, peer: PeerId, path: &str, version: &VersionVector) {
        let Some(held) = self.current(path) else {
            return;
        };
        // An acknowledgement of an older version leaves the newer one to send.
        if !matches!(held.version.compare(version), Order::Before | Order::Equal) {
            return;
        }
        let held = held.clone();
        let Some(link) = self.links.get_mut(&peer) else {
            return;
        };
        if link.outbox.remove(path).is_none() {
            return;
        }
        if !self.authority && link.authority {
            let exists = held.hash.is_some();
            self.agree(path, held);
            if exists {
                self.set_status(path, FileState::Cached);
            }
        }
    }

    pub(super) fn rejected(&mut self, peer: PeerId, path: String, current: Record) {
        let Some(held) = self.current(&path).cloned() else {
            return;
        };
        if held.hash == current.hash {
            self.same_content(peer, &path, held, current);
        } else if (self.store.is_view_only() || Self::order(&held, &current) == Order::Concurrent)
            && self.rules.allows(&path)
        {
            self.conflict(peer, path, current);
        }
    }

    /// Fetch the session's copy of a file for a person to compare.
    pub(super) fn preview(&mut self, path: String) {
        let target = match &self.join {
            Some(join) => join.version_of(&path),
            None => self.conflicts.get(&path).cloned(),
        };
        let Some((peer, record)) = target else { return };
        if record.hash.is_none() {
            return self.store.set_theirs(&path, None);
        }
        if self.transfer.record(&path).is_none() {
            self.fetch(peer, path, record, Purpose::Preview, None);
        }
    }

    /// Settle a conflict (`path: None`: all), in the join plan or since.
    pub(super) fn choose(&mut self, path: Option<String>, choice: Choice) {
        if self.join.is_some() {
            return self.choose_in_plan(path, choice);
        }
        let paths: Vec<String> = match path {
            Some(path) => vec![path],
            None => self.conflicts.keys().cloned().collect(),
        };
        for path in paths {
            let Some((peer, theirs)) = self.conflicts.get(&path).cloned() else {
                continue;
            };
            let Some(action) = self.conflict_step(&path, &theirs).resolve(choice) else {
                continue;
            };
            self.conflicts.remove(&path);
            match action {
                Action::Upload | Action::DeleteRemote => {
                    self.state.kept.remove(&path);
                    // Mine, now knowingly after theirs.
                    let Ok(disk) = self.cache.rehash(&self.disk, &path) else {
                        continue;
                    };
                    let mut version = self
                        .current(&path)
                        .map(|r| r.version.clone())
                        .unwrap_or_default();
                    version.join(&theirs.version);
                    version.bump(self.id, self.now_ms);
                    let record = Record {
                        hash: disk.map(|d| d.hash),
                        size: disk.map_or(0, |d| d.size),
                        modified: self.now_ms.saturating_add_signed(self.clock_offset),
                        version,
                    };
                    self.hold(&path, record);
                    self.set_status(&path, FileState::Modified);
                    self.announce(&path, None);
                }
                _ => self.fetch(peer, path, theirs, Purpose::Take, None),
            }
        }
        self.publish_conflicts();
    }
}
