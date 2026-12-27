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
mod lock;
mod object;
mod order;
mod regions;
mod split;

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::Result;
use engine_fs::virtual_fs;
use serde_json::Value;

pub use convert::{
    convert_to_one_file, ensure_no_objects, make_new_split, new_id, split_into_regions,
    write_one_file, Converted,
};
pub use index::Index;
pub use object::{is_unique_id, Descriptor};
pub use regions::{read_in_part, regions_of, ReadInPart, Region};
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

impl fmt::Display for Problem {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable { file, error } => write!(
                out,
                "Not in the level: {} cannot be read: {error}",
                file.display()
            ),
            Self::Duplicate { file, id } => write!(
                out,
                "Not used: {} is a second file of the object {id}",
                file.display()
            ),
            Self::NoParent { id, parent } => write!(
                out,
                "The parent {parent} of the object {id} is not in the level"
            ),
            Self::UnderItself { id, parent } => {
                write!(out, "The object {id} is under itself, through {parent}")
            }
        }
    }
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

/// The folder with the objects of the split level `level`. The same for
/// `town.level` and `town.level2d`: only one of the two can be split.
pub fn objects_folder(level: &Path) -> PathBuf {
    level.with_extension("objects")
}

/// Whether a folder of this name holds the objects of a split level. The editor
/// shows such a level as one file, so a list of a project's files leaves the
/// folder out.
pub fn is_objects_folder(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|extension| extension == "objects")
}

/// The folder with the objects of `path` if that is a split level: it has to go
/// wherever the file goes.
pub fn objects_beside(path: &Path) -> Option<PathBuf> {
    let extension = path.extension()?.to_str()?;
    let folder = objects_folder(path);
    if !extension.starts_with("level") || !virtual_fs::is_dir(&folder) {
        return None;
    }
    let header = serde_json::from_slice(&virtual_fs::read_file(path).ok()?).ok()?;
    is_split(&header).then_some(folder)
}

/// Rename the file or folder `from`; a split level with its objects.
pub fn rename(from: &Path, to: &Path) -> Result<()> {
    let Some(objects) = objects_beside(from) else {
        return virtual_fs::rename(from, to);
    };
    let objects_to = objects_folder(to);
    let same =
        objects.to_string_lossy().to_lowercase() == objects_to.to_string_lossy().to_lowercase();
    anyhow::ensure!(
        same || !virtual_fs::exists(&objects_to)?,
        "{} already exists",
        objects_to.display()
    );
    virtual_fs::rename(&objects, &objects_to)?;
    if let Err(error) = virtual_fs::rename(from, to) {
        // It stays whole where it was.
        virtual_fs::rename(&objects_to, &objects)?;
        return Err(error);
    }
    Ok(())
}

/// The level in `path`, whichever way it is stored. A save that was
/// interrupted is finished first, which writes to the disk, and one that is
/// still written is waited for: not for the UI thread.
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

/// What a file holds, to tell whether it changed. Both kinds of line ending give
/// the same: version control may check a file out with `\r\n`, which a save
/// never writes.
pub(crate) fn hash_of(bytes: &[u8]) -> [u8; 32] {
    use sha2::Digest as _;
    if !bytes.contains(&b'\r') {
        return sha2::Sha256::digest(bytes).into();
    }
    let is_ending = |at: usize| bytes[at] == b'\r' && bytes.get(at + 1) == Some(&b'\n');
    let kept = (0..bytes.len()).filter(|at| !is_ending(*at));
    let text: Vec<u8> = kept.map(|at| bytes[at]).collect();
    sha2::Sha256::digest(text).into()
}

#[cfg(test)]
mod tests;
