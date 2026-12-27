//! A level as files.
//!
//! A level is one `.level` file, or it is *split*: the `.level` file is a
//! header with what belongs to the level itself, and each object is a file in
//! the folder beside it (`<level>.objects/<xx>/<id>.object`), so that people who
//! change different objects change different files. Both are the same level:
//! [`read`] gives either as the one JSON value that all loaders take.
//!
//! An object's file begins with its [`Descriptor`], which says what the object
//! is; [`Index`] reads only those.
//!
//! See `docs/public/docs/engine-dev/scene-data/level-files.md`.

mod convert;
mod index;
mod journal;
mod object;
mod order;
mod regions;
mod split;

use std::path::{Path, PathBuf};

use anyhow::Result;
use engine_fs::virtual_fs;
use serde_json::Value;

pub use convert::{convert_to_one_file, new_id, split_into_regions, Converted};
pub use index::Index;
pub use object::{is_unique_id, Descriptor};
pub use regions::{regions_of, Region};
pub use split::{Saved, SplitLevel};

/// The format of a split level's header. Engines that do not know it refuse
/// the file, where they would else see a level without objects.
pub const SPLIT_VERSION: &str = "3.0";
/// The format its objects have ([`read`] gives them as such a level).
const OBJECTS_VERSION: &str = "2.3";

/// Something about a level's files that a person has to look at. The level
/// opens anyway, and nothing is dropped from the disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Not in the level until it can be read.
    Unreadable { file: PathBuf, error: String },
    /// Another file has the same object; that one is used.
    Duplicate { file: PathBuf, id: String },
    /// Its parent is not there. It is at the top of the level, and still says
    /// who its parent was.
    NoParent { id: String, parent: String },
    /// It is under itself. As [`Self::NoParent`].
    UnderItself { id: String, parent: String },
}

/// A level as [`read`] found it.
pub struct Read {
    /// As a level in one file.
    pub level: Value,
    /// What a save compares with; `None` for a level in one file.
    pub split: Option<SplitLevel>,
    pub problems: Vec<Problem>,
}

/// Whether this is the header of a split level.
pub fn is_split(header: &Value) -> bool {
    header.get("version").and_then(Value::as_str) == Some(SPLIT_VERSION)
}

/// The folder with the objects of the split level `level`.
pub fn objects_folder(level: &Path) -> PathBuf {
    level.with_extension("objects")
}

/// The level in `path`, whichever way it is stored. A save that was
/// interrupted is finished first.
pub fn read(path: &Path) -> Result<Read> {
    journal::recover(path)?;
    let level: Value = serde_json::from_slice(&virtual_fs::read_file(path)?)?;
    if !is_split(&level) {
        return Ok(Read {
            level,
            split: None,
            problems: Vec::new(),
        });
    }
    let (level, split, problems) = SplitLevel::read(path, level)?;
    Ok(Read {
        level,
        split: Some(split),
        problems,
    })
}

/// [`read`] for who needs the file's text: of a level in one file exactly what
/// it holds.
pub fn read_text(path: &Path) -> Result<String> {
    journal::recover(path)?;
    let text = virtual_fs::read_to_string(path)?;
    // Without parsing a large level twice: a header is small.
    let split = text.len() < 1 << 20
        && serde_json::from_str(&text).is_ok_and(|header: Value| is_split(&header));
    if !split {
        return Ok(text);
    }
    let read = read(path)?;
    for problem in &read.problems {
        tracing::warn!(level = %path.display(), ?problem, "Something is wrong with the level's files");
    }
    Ok(serde_json::to_string(&read.level)?)
}

/// `value` as text that is the same whoever writes it: sorted keys, one per
/// line.
pub(crate) fn text(value: &Value) -> Result<Vec<u8>> {
    let mut text = serde_json::to_vec_pretty(&sorted(value))?;
    text.push(b'\n');
    Ok(text)
}

pub(crate) fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by_key(|(key, _)| *key);
            let entries = entries.into_iter();
            Value::Object(
                entries
                    .map(|(key, value)| (key.clone(), sorted(value)))
                    .collect(),
            )
        }
        Value::Array(list) => Value::Array(list.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

/// What a file holds, to tell whether it changed.
pub(crate) fn hash_of(bytes: &[u8]) -> [u8; 32] {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes).into()
}

#[cfg(test)]
mod tests;
