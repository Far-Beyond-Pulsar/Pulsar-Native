//! What a pak set is written from: each file's length and hash, and its
//! bytes only when the set needs them.

use std::borrow::Cow;
use std::io;

use serde::{Deserialize, Serialize};

use super::{content_hash, PakError};

type Load<'a> = Box<dyn Fn() -> io::Result<Cow<'a, [u8]>> + 'a>;
type LoadBlocks<'a> = Box<dyn Fn() -> io::Result<Vec<PackedBlock>> + 'a>;

/// One block of a file as [`compress_blocks`](super::compress_blocks) made it:
/// compressed, not yet encrypted. Where it goes in the set decides how it is
/// encrypted, so compressing needs neither the key nor the other files.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackedBlock {
    pub(super) data: Vec<u8>,
    pub(super) raw: u32,
    pub(super) zstd: bool,
}

impl PackedBlock {
    /// How many bytes of the file it holds.
    pub fn raw_len(&self) -> u32 {
        self.raw
    }

    /// How many bytes it takes in a container.
    pub fn stored_len(&self) -> usize {
        self.data.len()
    }
}

pub(super) enum Source<'a> {
    Bytes(Load<'a>),
    Blocks(LoadBlocks<'a>),
}

/// One file of a pak set to write. An entry the previous set already holds is
/// never loaded, and the others are loaded a batch at a time: content larger
/// than memory can be packed.
pub struct PakInput<'a> {
    len: u64,
    hash: u128,
    source: Source<'a>,
}

impl<'a> PakInput<'a> {
    /// A file held in memory.
    pub fn bytes(bytes: &'a [u8]) -> Self {
        Self {
            len: bytes.len() as u64,
            hash: content_hash(bytes),
            source: Source::Bytes(Box::new(move || Ok(Cow::Borrowed(bytes)))),
        }
    }

    /// A file of `len` bytes whose [`content_hash`] is `hash`, which `load`
    /// reads. Bytes that turn out to be others fail the write
    /// ([`PakError::Changed`]).
    pub fn deferred(
        len: u64,
        hash: u128,
        load: impl Fn() -> io::Result<Cow<'a, [u8]>> + 'a,
    ) -> Self {
        Self {
            len,
            hash,
            source: Source::Bytes(Box::new(load)),
        }
    }

    /// A file of `len` bytes whose [`content_hash`] is `hash`, already
    /// compressed: `load` gives its blocks, cut at the block size and
    /// compressed at the level of the settings it is written with. The set is
    /// then the one the bytes themselves would give.
    pub fn compressed(
        len: u64,
        hash: u128,
        load: impl Fn() -> io::Result<Vec<PackedBlock>> + 'a,
    ) -> Self {
        Self {
            len,
            hash,
            source: Source::Blocks(Box::new(load)),
        }
    }

    pub(super) fn len(&self) -> u64 {
        self.len
    }

    pub(super) fn hash(&self) -> u128 {
        self.hash
    }

    /// The bytes, checked against the length and hash, or the blocks, checked
    /// to be the length cut at `block_size`.
    pub(super) fn load(&self, path: &str, block_size: u32) -> Result<Loaded<'a>, PakError> {
        match &self.source {
            Source::Bytes(load) => {
                let bytes = load()?;
                if bytes.len() as u64 != self.len || content_hash(&bytes) != self.hash {
                    return Err(PakError::Changed(path.to_owned()));
                }
                Ok(Loaded::Bytes(bytes))
            }
            Source::Blocks(load) => {
                let blocks = load()?;
                let block = u64::from(block_size);
                let cut = blocks.len() as u64 == self.len.div_ceil(block)
                    && blocks
                        .iter()
                        .enumerate()
                        .all(|(at, b)| u64::from(b.raw) == block.min(self.len - at as u64 * block));
                if !cut {
                    return Err(PakError::Corrupt(format!(
                        "the compressed blocks of `{path}` are not of it"
                    )));
                }
                Ok(Loaded::Blocks(blocks))
            }
        }
    }
}

/// What [`PakInput::load`] gives.
pub(super) enum Loaded<'a> {
    Bytes(Cow<'a, [u8]>),
    Blocks(Vec<PackedBlock>),
}
