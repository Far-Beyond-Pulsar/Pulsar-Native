//! The entries of components' logs ([`SavedLog`]) in the store, in blocks:
//!
//! ```text
//! level/<n>/log/<which>/<author>/<first>   some entries of one author, from this one on
//! ```
//!
//! `which` is made from the object and the component, so it has no length and no
//! signs of its own. The object's record says how many entries there are.
//!
//! A cut writes the entries that are new since the last one. They go into the
//! last block of their author until that is full, so that one is written again;
//! no other is, however long the log is. After a start every author begins a
//! new block: what is in the store is not read again to be written.

use std::collections::BTreeMap;

use pulsar_class::replication::{Entries, Heads, MAX_PIECE};

use super::super::format::{ComponentKey, ObjectState, SaveData};
use super::super::logs::{logs_to_fill, SavedLog};
use super::packed::{damaged, hash_of, pack, plain};
use super::{KeepError, Keeper};

/// Most bytes of entries in one block.
const BLOCK: usize = MAX_PIECE;

/// The logs in the store, by the number of their level, their object and
/// themselves, as they are once the next batch is written.
pub(super) type Logs = BTreeMap<(u32, String), BTreeMap<u128, KeptLog>>;

/// The blocks read from a store, by the log they are of.
pub(super) type Blocks = BTreeMap<u128, Vec<Entries>>;

#[derive(Default)]
pub(super) struct KeptLog {
    heads: Heads,
    digest: u64,
    /// The last block of each author who wrote since the start.
    open: BTreeMap<u32, Block>,
}

#[derive(Default)]
struct Block {
    first: u32,
    bytes: usize,
    pieces: Vec<Entries>,
    is_new: bool,
}

impl KeptLog {
    /// Whether `log` has what this has, and perhaps more.
    fn goes_on_as(&self, log: &SavedLog) -> bool {
        let same = self.heads != *log.heads() || self.digest == log.digest();
        same && log.heads().covers(&self.heads)
    }

    /// Take in what is new in `log`. Returns the blocks to write.
    fn hear(&mut self, log: &SavedLog) -> Result<Vec<Block>, String> {
        let known = self.heads.clone();
        let mut full = Vec::new();
        let mut is_whole = true;
        log.since(&known, &mut |entries| {
            is_whole &= self.heads.take(&entries).is_some();
            let bytes = entries.bytes.len();
            let block = self.open.entry(entries.author).or_default();
            if block.bytes + bytes > BLOCK && !block.pieces.is_empty() {
                full.push(std::mem::take(block));
            }
            if block.pieces.is_empty() {
                block.first = entries.first;
            }
            block.bytes += bytes;
            block.is_new = true;
            block.pieces.push(entries);
        });
        if !is_whole || self.heads != *log.heads() {
            return Err("its log does not have the entries it counts".into());
        }
        self.digest = log.digest();
        full.retain(|block| block.is_new);
        for block in self.open.values_mut().filter(|block| block.is_new) {
            block.is_new = false;
            full.push(Block {
                pieces: block.pieces.clone(),
                ..*block
            });
        }
        Ok(full)
    }
}

/// Which log it is, in keys.
fn which(object: &str, key: &ComponentKey) -> u128 {
    let ComponentKey {
        class,
        slot,
        id,
        nth,
    } = key;
    hash_of(format!("{:?}", (object, class, slot, id, nth)).as_bytes())
}

fn prefix_of(number: u32, which: u128) -> String {
    format!("level/{number}/log/{which:032x}/")
}

/// Put the block `value` of `key`, which is `<which>/<author>/<first>`, to the
/// others.
pub(super) fn read_block(blocks: &mut Blocks, key: &str, value: &[u8]) -> Result<(), KeepError> {
    let which = key.split('/').next();
    let which = which.and_then(|which| u128::from_str_radix(which, 16).ok());
    let which = which.ok_or_else(|| damaged(key, "it is not the name of a block"))?;
    let bytes = plain(key, value)?;
    let pieces = decode(&bytes).map_err(|error| damaged(key, error))?;
    blocks.entry(which).or_default().extend(pieces);
    Ok(())
}

/// Entries as they are on disk.
pub(crate) fn encode(pieces: &[Entries]) -> Result<Vec<u8>, String> {
    let format = bincode::config::standard();
    bincode::encode_to_vec(pieces, format).map_err(|error| error.to_string())
}

pub(crate) fn decode(bytes: &[u8]) -> Result<Vec<Entries>, String> {
    // A broken length must not take the machine's memory.
    let format = bincode::config::standard().with_limit::<{ 64 * 1024 * 1024 }>();
    let (pieces, length) =
        bincode::decode_from_slice(bytes, format).map_err(|error| error.to_string())?;
    if length != bytes.len() {
        return Err("there is something behind its entries".into());
    }
    Ok(pieces)
}

impl Keeper {
    /// Give the logs of `save`, the level `number` as it was read, their
    /// entries out of `blocks`.
    pub(super) fn fill_logs(
        &mut self,
        number: u32,
        save: &mut SaveData,
        mut blocks: Blocks,
    ) -> Result<(), KeepError> {
        for mut to_fill in logs_to_fill(save) {
            let which = which(to_fill.object, to_fill.key);
            let entries = blocks.remove(&which).unwrap_or_default();
            to_fill.fill(entries).map_err(KeepError::Damaged)?;
            let (object, log) = (to_fill.object, to_fill.log);
            let kept = KeptLog {
                heads: log.heads().clone(),
                digest: log.digest(),
                open: BTreeMap::new(),
            };
            let logs = self.logs.entry((number, object.to_owned())).or_default();
            logs.insert(which, kept);
        }
        // Nobody's: a cut takes them away.
        for which in blocks.into_keys() {
            self.pending.clear.push(prefix_of(number, which));
        }
        Ok(())
    }

    /// Make the store hold the logs of `object`, and no others of it.
    pub(super) fn write_logs(
        &mut self,
        number: u32,
        id: &str,
        object: &ObjectState,
    ) -> Result<(), KeepError> {
        let place = (number, id.to_owned());
        let mut before = self.logs.remove(&place).unwrap_or_default();
        let mut now = BTreeMap::new();
        let mut result = Ok(());
        for component in &object.components {
            let Some(log) = &component.log else {
                continue;
            };
            let which = which(id, &component.key);
            let known = before.remove(&which);
            match self.write_log(number, which, known, log) {
                Ok(kept) => {
                    now.insert(which, kept);
                }
                Err(error) => {
                    let error = log.blame(id, &component.key.class, &error);
                    result = Err(KeepError::Level(error));
                }
            }
        }
        for which in before.into_keys() {
            self.clear_log(number, which);
        }
        if !now.is_empty() {
            self.logs.insert(place, now);
        }
        result
    }

    fn write_log(
        &mut self,
        number: u32,
        which: u128,
        known: Option<KeptLog>,
        log: &SavedLog,
    ) -> Result<KeptLog, String> {
        let is_known = known.is_some();
        let known = known.filter(|known| known.goes_on_as(log));
        if is_known && known.is_none() {
            // It began again.
            self.clear_log(number, which);
        }
        let mut kept = known.unwrap_or_default();
        let prefix = prefix_of(number, which);
        let written = kept.hear(log).and_then(|blocks| {
            for block in blocks {
                let author = block.pieces[0].author;
                let key = format!("{prefix}{author:08x}/{:08x}", block.first);
                let value = pack(encode(&block.pieces)?);
                self.pending.values.insert(key, Some(value));
            }
            Ok(())
        });
        if let Err(error) = written {
            self.clear_log(number, which);
            return Err(error);
        }
        Ok(kept)
    }

    fn clear_log(&mut self, number: u32, which: u128) {
        let prefix = prefix_of(number, which);
        (self.pending.values).retain(|key, _| !key.starts_with(&prefix));
        self.pending.clear.push(prefix);
    }

    /// The object `id` is not kept any more.
    pub(super) fn forget_logs(&mut self, number: u32, id: &str) {
        let logs = self.logs.remove(&(number, id.to_owned()));
        for which in logs.unwrap_or_default().into_keys() {
            self.clear_log(number, which);
        }
    }
}
