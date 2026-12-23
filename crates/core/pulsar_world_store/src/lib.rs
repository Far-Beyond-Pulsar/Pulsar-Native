//! Where a server that runs for weeks keeps its world.
//!
//! A [`Store`] holds values under keys and does one thing with care: a
//! [`Batch`] is written **whole or not at all**, and once
//! [`commit`](Store::commit) returns it is on the disk. Whoever writes
//! everything that belongs together in one batch (both sides of a trade) finds
//! it together again, whenever the process is killed.
//!
//! | Store | For |
//! |---|---|
//! | [`FileStore`] | one machine: a SQLite file beside the server |
//! | [`PostgresStore`](postgres::PostgresStore) (feature `postgres`) | a server that may start again on another machine |
//!
//! A world has **one writer**. A second server that opens it is refused, and
//! one that lost its hold on the world (a network cut, then another server
//! took over) can write nothing any more: [`StoreError::Taken`].
//!
//! The store blocks, so it is used from a thread of its own.

#[cfg(not(target_arch = "wasm32"))]
mod file;
#[cfg(feature = "postgres")]
pub mod postgres;

use std::collections::BTreeMap;

#[cfg(not(target_arch = "wasm32"))]
pub use file::FileStore;

/// The version of what the stores write around the values. What the values
/// hold is their owner's to version.
#[cfg(not(target_arch = "wasm32"))]
const FORMAT_VERSION: i64 = 1;

/// What changes together.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Batch {
    /// Everything under these goes first. Each ends with `/`.
    pub clear: Vec<String>,
    /// The new value of each key, `None` to remove it.
    pub values: BTreeMap<String, Option<Vec<u8>>>,
}

/// What [`Store::scan`] hands each value to.
pub type Visit<'v> = dyn FnMut(&str, Vec<u8>) + 'v;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// Another server has the world. Nothing was written, nor will be.
    #[error("another server keeps the world in {0}")]
    Taken(String),
    #[error("the world in {place} was kept by a newer version of the game (format {format})")]
    Newer { place: String, format: i64 },
    /// This build cannot open such a place.
    #[error("{0}")]
    Unsupported(String),
    /// It did not work this time (a full disk, no connection). The same batch
    /// may be committed again, also when it did arrive the first time.
    #[error("{0}")]
    Failed(String),
}

/// A world on disk; see the module doc.
pub trait Store: Send {
    /// Where it is, without a password: for the log.
    fn place(&self) -> &str;

    fn get(&mut self, key: &str) -> Result<Option<Vec<u8>>, StoreError>;

    /// Every key that begins with `prefix`, in order. The prefix ends with `/`.
    fn scan(&mut self, prefix: &str, visit: &mut Visit) -> Result<(), StoreError>;

    /// Write all of `batch`, or nothing of it. It is on the disk when this
    /// returns.
    fn commit(&mut self, batch: &Batch) -> Result<(), StoreError>;
}

/// Open the world at `place`: a `postgres://` address, else a file, made when
/// there is none.
pub fn open(place: &str) -> Result<Box<dyn Store>, StoreError> {
    if !is_postgres(place) {
        #[cfg(not(target_arch = "wasm32"))]
        return Ok(Box::new(FileStore::open(place.as_ref())?));
        #[cfg(target_arch = "wasm32")]
        return Err(StoreError::Unsupported("a browser keeps no world".into()));
    }
    #[cfg(feature = "postgres")]
    return Ok(Box::new(postgres::PostgresStore::open(place)?));
    #[cfg(not(feature = "postgres"))]
    Err(StoreError::Unsupported(
        "this server was built without Postgres (the feature `postgres` of pulsar_game)".into(),
    ))
}

/// Whether `place` is the address of a database, not a file.
pub fn is_postgres(place: &str) -> bool {
    ["postgres://", "postgresql://"]
        .iter()
        .any(|scheme| place.starts_with(scheme))
}

/// The first text after everything that begins with `prefix`, which ends with
/// `/`.
#[cfg(not(target_arch = "wasm32"))]
fn after(prefix: &str) -> String {
    debug_assert!(prefix.ends_with('/'));
    let mut end = prefix.trim_end_matches('/').to_owned();
    // The character after `/`.
    end.push('0');
    end
}
