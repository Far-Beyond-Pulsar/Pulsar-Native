//! What a replica remembers between runs: who it is, the versions last agreed
//! with the session, and the text of those versions for merging.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{ensure, Result};
use rayon::prelude::*;
use sha2::{Digest, Sha256};

use super::disk::ProjectDisk;
use super::version::Record;
use super::wire::{Reader, Writer};
use crate::disk_budget::{self, Budget};
use crate::providers::FsProvider;
use crate::sync_plan::Hash;

const MAGIC: u32 = 0x5359_4e32;
/// Text files up to this size are kept for merging.
pub const BLOB_LIMIT: u64 = 1024 * 1024;
const BLOBS: Budget = Budget {
    max_bytes: 512 * 1024 * 1024,
    max_entries: 50_000,
    keep_newest: 0,
    min_idle: Duration::from_secs(60 * 60),
};

#[derive(Default)]
pub struct State {
    /// The versions this replica and the session last agreed on.
    pub agreed: BTreeMap<String, Record>,
    /// Files only this copy has that the join left alone, by content.
    pub kept: HashMap<String, Hash>,
    /// Whether a sync ever completed, so `agreed` is a base.
    pub complete: bool,
    /// A participant's saves the authority has not confirmed.
    pub unsent: BTreeMap<String, Record>,
}

pub fn hex(hash: &Hash) -> String {
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

/// An id stored in `.pulsar/sync/<name>`, made on first use.
pub fn identity(disk: &ProjectDisk, name: &str) -> Result<u64> {
    let path = disk.data("sync").join(name);
    if let Ok(bytes) = disk.fs.read_file(&path) {
        if let Ok(bytes) = <[u8; 8]>::try_from(bytes.as_slice()) {
            return Ok(u64::from_le_bytes(bytes));
        }
    }
    let id = (uuid::Uuid::new_v4().as_u128() as u64).max(1);
    disk.fs.write_file_atomically(&path, &id.to_le_bytes())?;
    Ok(id)
}

fn state_path(disk: &ProjectDisk, project: u64) -> PathBuf {
    disk.data("sync").join(format!("state-{project:016x}.bin"))
}

impl State {
    /// The state kept for `project`; empty if there is none or it is damaged
    /// (the next join is then a first join, which loses nothing).
    pub fn load(disk: &ProjectDisk, project: u64) -> Self {
        match disk.fs.read_file(&state_path(disk, project)) {
            Ok(bytes) => Self::decode(&bytes).unwrap_or_else(|error| {
                tracing::warn!("sync: the saved state is damaged, starting over: {error}");
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() > 32, "too short");
        let (body, sum) = bytes.split_at(bytes.len() - 32);
        ensure!(Sha256::digest(body).as_slice() == sum, "checksum");
        let mut r = Reader(body);
        ensure!(r.u32()? == MAGIC, "not a sync state");
        let complete = r.u8()? != 0;
        let mut state = Self {
            complete,
            ..Self::default()
        };
        for _ in 0..r.u32()? {
            state.agreed.insert(r.str()?, r.record()?);
        }
        for _ in 0..r.u32()? {
            state.kept.insert(r.str()?, r.hash()?);
        }
        for _ in 0..r.u32()? {
            state.unsent.insert(r.str()?, r.record()?);
        }
        Ok(state)
    }

    pub fn save<'a>(
        &self,
        disk: &ProjectDisk,
        project: u64,
        unsent: impl ExactSizeIterator<Item = (&'a String, &'a Record)>,
    ) -> Result<()> {
        let mut w = Writer::default();
        w.u32(MAGIC);
        w.u8(u8::from(self.complete));
        w.u32(self.agreed.len() as u32);
        for (path, record) in &self.agreed {
            w.str(path);
            w.record(record);
        }
        w.u32(self.kept.len() as u32);
        for (path, hash) in &self.kept {
            w.str(path);
            w.hash(hash);
        }
        w.u32(unsent.len() as u32);
        for (path, record) in unsent {
            w.str(path);
            w.record(record);
        }
        let sum = Sha256::digest(&w.0);
        w.0.extend_from_slice(&sum);
        disk.fs
            .write_file_atomically(&state_path(disk, project), &w.0)
    }
}

fn blob_path(disk: &ProjectDisk, hash: &Hash) -> PathBuf {
    let name = hex(hash);
    // Spread out: many files written into one folder wait on each other.
    disk.data("sync/blobs").join(&name[..1]).join(name)
}

/// Keep the content of `path` for a later merge, if it is small text holding
/// `hash`.
pub fn keep_blob(disk: &ProjectDisk, path: &str, hash: &Hash) {
    let blob = blob_path(disk, hash);
    if !super::merge::is_text_path(path) || disk.fs.lstat(&blob).is_some_and(|s| s.size > 0) {
        return;
    }
    if !disk.file_stat(path).is_some_and(|s| s.size <= BLOB_LIMIT) {
        return;
    }
    let Ok(bytes) = disk.read_at(path, 0, BLOB_LIMIT as usize) else {
        return;
    };
    // Not flushed: a torn copy fails its hash when read, which only costs the
    // merge.
    if Sha256::digest(&bytes).as_slice() == hash {
        if let Err(error) = disk.fs.write_at(&blob, 0, &bytes) {
            tracing::warn!("sync: could not keep a merge base of {path}: {error}");
        }
    }
}

pub fn blob(disk: &ProjectDisk, hash: &Hash) -> Option<Vec<u8>> {
    let bytes = disk.fs.read_file(&blob_path(disk, hash)).ok()?;
    (Sha256::digest(&bytes).as_slice() == hash).then_some(bytes)
}

/// [`keep_blob`] for many files, in parallel.
pub fn keep_blobs(disk: &ProjectDisk, files: &[(String, Hash)]) {
    files
        .par_iter()
        .for_each(|(path, hash)| keep_blob(disk, path, hash));
}

pub fn trim_blobs(disk: &ProjectDisk) {
    // Hashes spread evenly, so each folder takes its share of the limit.
    let share = Budget {
        max_bytes: BLOBS.max_bytes / 16,
        max_entries: BLOBS.max_entries / 16,
        ..BLOBS
    };
    for folder in "0123456789abcdef".chars() {
        disk_budget::enforce(&disk.data("sync/blobs").join(folder.to_string()), &share);
    }
}
