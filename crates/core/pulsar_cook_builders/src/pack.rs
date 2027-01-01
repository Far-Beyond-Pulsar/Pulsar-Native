//! Writing a game's pak set with its compression spread over many jobs.
//!
//! Compressing is nearly all the work of a pack, and a block compresses the
//! same wherever it is done. So the content is cut into **shards**, each a
//! [`COMPRESS`] job, and one job here puts their blocks
//! in place, encrypts them and writes the table of contents. The set is byte
//! for byte the one [`pulsar_content::write_pak_set`] writes into an empty
//! folder. A shard holds neither the content key nor a file name.
//!
//! A shard's bounds depend on the bytes around them, not on how many shards
//! came before. An edit therefore changes the shards near it only, and a
//! cluster answers the others from its cache.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use pulsar_content::{
    ContentKey, PackReport, PackSettings, PackedBlock, PakInput, compress_blocks,
    pak::content_hash, write_pak_set_from,
};
use pulsar_nebula::proto::{BuildId, JobSpec, LaneKind, Outcome};
use pulsar_nebula::{Build, BuilderJob, Input, JobContext, Resources, Status, decode, encode};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::COMPRESS;

/// What a shard holds on average, unless the content is so large that there
/// would be far more than [`SHARDS`] of them.
const SHARD_BYTES: u64 = 32 * 1024 * 1024;
const SHARDS: u64 = 512;
/// A file larger than this many blocks is cut into pieces of this many, which
/// can go to different shards.
const PIECE_BLOCKS: u64 = 64;

/// A shard as its job reads it.
#[derive(Serialize, Deserialize)]
pub struct CompressInput {
    pub block_size: u32,
    /// zstd level.
    pub level: i32,
    /// Files, or parts of large files cut at whole blocks.
    pub pieces: Vec<Vec<u8>>,
}

/// The blocks of each piece, in the order of the pieces.
pub type CompressOutput = Vec<Vec<PackedBlock>>;

pub(crate) fn compress(
    job: &JobContext<'_>,
    _: &Resources,
    input: &[u8],
) -> Result<Vec<u8>, String> {
    let input: CompressInput = decode(input)?;
    let made: CompressOutput = input
        .pieces
        .par_iter()
        .map(|piece| compress_blocks(piece, input.block_size, input.level))
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let raw: usize = input.pieces.iter().map(Vec::len).sum();
    let stored: usize = made.iter().flatten().map(PackedBlock::stored_len).sum();
    job.log(format!(
        "{} piece(s), {} to {} at level {}",
        made.len(),
        mib(raw as u64),
        mib(stored as u64),
        input.level
    ));
    encode(&made)
}

struct Shard {
    title: String,
    input: Vec<u8>,
}

struct File {
    rel: String,
    len: u64,
    hash: u128,
    /// How many pieces it is, in the shards that follow one another.
    pieces: usize,
}

/// The content cut into shards, one file at a time.
pub struct Pack {
    settings: PackSettings,
    shard_bytes: u64,
    files: Vec<File>,
    shards: Vec<Shard>,
    /// The shard being filled: its pieces, their bytes and their files.
    pieces: Vec<Vec<u8>>,
    bytes: u64,
    held: usize,
}

impl Pack {
    /// A pack of about `total` bytes of content.
    pub fn new(settings: PackSettings, total: u64) -> Self {
        let shard_bytes = (total / SHARDS).next_power_of_two().max(SHARD_BYTES);
        Self::with_shard_bytes(settings, shard_bytes)
    }

    /// [`Self::new`] with shards of `shard_bytes` on average.
    pub fn with_shard_bytes(settings: PackSettings, shard_bytes: u64) -> Self {
        Self {
            settings,
            shard_bytes: shard_bytes.max(2),
            files: Vec::new(),
            shards: Vec::new(),
            pieces: Vec::new(),
            bytes: 0,
            held: 0,
        }
    }

    /// Add the file at content-relative path `rel`.
    pub fn add(&mut self, rel: String, bytes: &[u8]) -> Result<(), String> {
        // Zero would not cut; the writer refuses it when the set is assembled.
        let block = u64::from(self.settings.block_size).max(1);
        let piece = (block * PIECE_BLOCKS).min(usize::MAX as u64) as usize;
        let mut pieces = 0;
        for (at, part) in bytes.chunks(piece).enumerate() {
            let len = part.len() as u64;
            if !self.pieces.is_empty() && self.bytes + len > self.shard_bytes.saturating_mul(2) {
                self.close()?;
            }
            if at == 0 || self.pieces.is_empty() {
                self.held += 1;
            }
            self.pieces.push(part.to_vec());
            self.bytes += len;
            pieces += 1;
            // Past half a shard, end after a piece whose hash says so, a piece
            // being as likely to as it is large: half a shard more on average.
            let half = self.shard_bytes / 2;
            let odds = u128::from(len) * u128::from(u64::MAX) / u128::from(half);
            if self.bytes >= half && u128::from(content_hash(part) as u64) <= odds {
                self.close()?;
            }
        }
        self.files.push(File {
            rel,
            len: bytes.len() as u64,
            hash: content_hash(bytes),
            pieces,
        });
        Ok(())
    }

    fn close(&mut self) -> Result<(), String> {
        if self.pieces.is_empty() {
            return Ok(());
        }
        let title = format!("{} file(s), {}", self.held, mib(self.bytes));
        let input = encode(&CompressInput {
            block_size: self.settings.block_size,
            level: self.settings.compression_level,
            pieces: std::mem::take(&mut self.pieces),
        })?;
        self.shards.push(Shard { title, input });
        self.bytes = 0;
        self.held = 0;
        Ok(())
    }

    /// Run the shards as jobs, on the configured cluster or here, then write
    /// the set into the folder that `prepare` leaves empty. `prepare` runs
    /// only once every shard is compressed.
    ///
    /// It blocks the calling thread.
    pub fn write(
        mut self,
        dir: &Path,
        key: ContentKey,
        prepare: impl FnOnce() -> std::io::Result<()> + Send,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<PackReport, String> {
        self.close()?;
        let Self {
            settings,
            files,
            shards,
            ..
        } = self;
        let count = shards.len();
        let mut outputs: Vec<Option<Vec<u8>>> = vec![None; count];
        let mut written = None;
        let outcomes = {
            let mut build = Build::new(BuildId::new()).label("Pack: content");
            build.cancel_when(cancelled);
            let mut assemble = JobSpec::new("Pack: assemble", "pack.assemble", LaneKind::Cpu);
            for (at, (shard, output)) in shards.into_iter().zip(&mut outputs).enumerate() {
                let job = BuilderJob {
                    title: format!("Pack: compress {}/{count} ({})", at + 1, shard.title),
                    builder: &COMPRESS,
                    input: Input::from(shard.input),
                    store: None,
                    resources: Resources::default(),
                    output,
                };
                let id = build.builder_job(job, &[]).map_err(|e| e.to_string())?;
                assemble = assemble.after(id);
            }
            let written = &mut written;
            build
                .job(assemble, move |job| {
                    if cancelled() {
                        return Err("cancelled".to_owned());
                    }
                    prepare().map_err(|e| e.to_string())?;
                    let report = put(dir, &files, job.needed(), key, settings, cancelled)?;
                    job.log(format!(
                        "{} entries in {} containers, {}",
                        report.entries,
                        report.containers.len(),
                        mib(report.total_stored)
                    ));
                    *written = Some(report);
                    Ok(Status::Done)
                })
                .map_err(|e| e.to_string())?;
            pulsar_nebula::run(build).outcomes
        };
        written.ok_or_else(|| {
            outcomes
                .into_iter()
                .find_map(|outcome| match outcome {
                    Outcome::Failed(why) => Some(why),
                    _ => None,
                })
                .unwrap_or_else(|| "the pack did not run".to_owned())
        })
    }
}

/// Write the set of `files` from the outputs of their shards.
fn put(
    dir: &Path,
    files: &[File],
    outputs: &[Arc<Vec<u8>>],
    key: ContentKey,
    settings: PackSettings,
    cancelled: &dyn Fn() -> bool,
) -> Result<PackReport, String> {
    let mut pieces = Vec::new();
    for output in outputs {
        pieces.extend(decode::<CompressOutput>(output)?);
    }
    let wanted: usize = files.iter().map(|file| file.pieces).sum();
    if pieces.len() != wanted {
        return Err(format!(
            "the shards made {} piece(s) of {wanted}",
            pieces.len()
        ));
    }
    let mut pieces = pieces.into_iter();
    let blocks: Vec<RefCell<Vec<PackedBlock>>> = files
        .iter()
        .map(|file| RefCell::new(pieces.by_ref().take(file.pieces).flatten().collect()))
        .collect();
    let inputs: BTreeMap<&str, PakInput<'_>> = files
        .iter()
        .zip(&blocks)
        .map(|(file, blocks)| {
            // Each is loaded once: an empty folder holds nothing to reuse.
            let input = PakInput::compressed(file.len, file.hash, || Ok(blocks.take()));
            (file.rel.as_str(), input)
        })
        .collect();
    write_pak_set_from(dir, &inputs, key, settings, &mut |_| {}, cancelled)
        .map_err(|e| e.to_string())
}

fn mib(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bytes that differ from seed to seed and do not compress to nothing.
    fn noise(len: usize, seed: u64) -> Vec<u8> {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 24) as u8
            })
            .collect()
    }

    fn shards(files: &[(String, Vec<u8>)]) -> Vec<Vec<u8>> {
        let settings = PackSettings {
            block_size: 1024,
            ..PackSettings::DEV
        };
        let mut pack = Pack::with_shard_bytes(settings, 64 * 1024);
        for (rel, bytes) in files {
            pack.add(rel.clone(), bytes).unwrap();
        }
        pack.close().unwrap();
        pack.shards.into_iter().map(|shard| shard.input).collect()
    }

    #[test]
    fn a_new_file_changes_only_the_shards_near_it() {
        let mut files: Vec<_> = (0..600)
            .map(|at| (format!("f{at:04}"), noise(4096, at)))
            .collect();
        let before = shards(&files);
        assert!(before.len() > 20, "{} shards", before.len());
        files.insert(300, ("f0299a".to_owned(), noise(5000, 9999)));
        let after = shards(&files);
        let new = after.iter().filter(|s| !before.contains(s)).count();
        assert!((1..=4).contains(&new), "{new} of {} are new", after.len());
    }

    #[test]
    fn a_shard_is_bounded() {
        let settings = PackSettings {
            block_size: 1024,
            ..PackSettings::DEV
        };
        let mut pack = Pack::with_shard_bytes(settings, 256 * 1024);
        pack.add("large".to_owned(), &noise(3_000_000, 1)).unwrap();
        pack.add("zeros".to_owned(), &vec![0; 3_000_000]).unwrap();
        pack.close().unwrap();
        for shard in &pack.shards {
            let input: CompressInput = decode(&shard.input).unwrap();
            let bytes: usize = input.pieces.iter().map(Vec::len).sum();
            assert!(bytes <= 2 * 256 * 1024, "{bytes}");
        }
    }
}
