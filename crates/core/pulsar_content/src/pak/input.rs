//! What a pak set is written from: each file's length and hash, and its
//! bytes only when the set needs them.

use std::borrow::Cow;
use std::io;

use super::{content_hash, PakError};

type Load<'a> = Box<dyn Fn() -> io::Result<Cow<'a, [u8]>> + 'a>;

/// One file of a pak set to write. An entry the previous set already holds is
/// never loaded, and the others are loaded a batch at a time: content larger
/// than memory can be packed.
pub struct PakInput<'a> {
    len: u64,
    hash: u128,
    load: Load<'a>,
}

impl<'a> PakInput<'a> {
    /// A file held in memory.
    pub fn bytes(bytes: &'a [u8]) -> Self {
        Self {
            len: bytes.len() as u64,
            hash: content_hash(bytes),
            load: Box::new(move || Ok(Cow::Borrowed(bytes))),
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
            load: Box::new(load),
        }
    }

    pub(super) fn len(&self) -> u64 {
        self.len
    }

    pub(super) fn hash(&self) -> u128 {
        self.hash
    }

    /// The bytes, checked against the length and hash.
    pub(super) fn load(&self, path: &str) -> Result<Cow<'a, [u8]>, PakError> {
        let bytes = (self.load)()?;
        if bytes.len() as u64 != self.len || content_hash(&bytes) != self.hash {
            return Err(PakError::Changed(path.to_owned()));
        }
        Ok(bytes)
    }
}
