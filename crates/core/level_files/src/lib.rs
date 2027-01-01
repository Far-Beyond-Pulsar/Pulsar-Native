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

#![cfg_attr(test, expect(clippy::disallowed_methods))]

mod convert;
mod heads;
mod index;
mod journal;
mod lock;
mod object;
mod one_file;
mod order;
mod outside;
mod regions;
mod split;

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use engine_fs::virtual_fs;
use serde_json::Value;

pub use convert::{
    convert_to_one_file, ensure_no_objects, make_new_split, new_id, save_one_file,
    split_into_regions, write_one_file, Converted, SavedOneFile,
};
pub use heads::{stamp_of, Heads};
pub use index::Index;
pub use object::{is_unique_id, Descriptor};
pub use one_file::FileVersion;
pub use outside::{Changed, Outside, Stamps, Unsaved};
pub use regions::{
    heads_cache, read_in_part, read_only, region_size, regions_of, ClosedRegions, ReadFiles,
    ReadInPart, ReadSome, Region, RegionSize,
};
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
    /// In a level in one file: an object before it has the same id, so it is
    /// `own` now.
    SharedId {
        id: String,
        name: String,
        own: String,
    },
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
            Self::SharedId { id, name, own } => write!(
                out,
                "Two objects have the id {id}: the later one, {name}, is {own} now"
            ),
        }
    }
}

/// A level as [`read`] found it.
pub struct Read {
    /// As a level in one file.
    pub level: Value,
    /// What a save compares with; `None` for a level in one file.
    pub split: Option<SplitLevel>,
    /// What a save of a level in one file compares with; `None` for a split one.
    pub file: Option<FileVersion>,
    pub problems: Vec<Problem>,
}

/// Whether this is the header of a split level.
pub fn is_split(header: &Value) -> bool {
    header.get("version").and_then(Value::as_str) == Some(SPLIT_VERSION)
}

/// [`is_split`] for the text of a level's file. It goes through the whole text,
/// but keeps nothing of a level in one file, which may be large. A text that is
/// no level is not split.
pub fn is_split_text(text: &str) -> bool {
    #[derive(serde::Deserialize)]
    struct Head {
        version: Value,
    }
    serde_json::from_str::<Head>(text).is_ok_and(|head| head.version == SPLIT_VERSION)
}

/// Whether the file of the level `path` is the header of a split one at this
/// moment. It reads the whole file.
pub(crate) fn is_split_now(path: &Path) -> Result<bool> {
    Ok(is_split_text(&virtual_fs::read_to_string(path)?))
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

/// The files with what saves of `level` were to write that were interrupted and
/// are not finished, because the level's files had changed since.
pub fn unfinished_saves(level: &Path) -> Vec<PathBuf> {
    journal::kept_in(&objects_folder(level))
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
/// still written is waited for: not for the UI thread. One that begins while the
/// files are read is not: some of them can then be from after it.
pub fn read(path: &Path) -> Result<Read> {
    journal::recover(path)?;
    read_files(path)
}

#[cfg(test)]
thread_local! {
    /// What another window does after this thread's next read of a split level's
    /// header, before it looks at the objects.
    static AFTER_HEADER: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn header_was_read() {
    if let Some(then) = AFTER_HEADER.take() {
        then();
    }
}

/// [`read`] for who holds the level's lock or has waited for a save already.
fn read_files(path: &Path) -> Result<Read> {
    let text =
        virtual_fs::read_file(path).with_context(|| format!("reading {}", path.display()))?;
    let mut level: Value = serde_json::from_slice(&text)
        .with_context(|| format!("{} is not valid JSON", path.display()))?;
    if !is_split(&level) {
        let problems = one_file::put_right(&text, &mut level);
        return Ok(Read {
            level,
            split: None,
            file: Some(FileVersion::of(&text)),
            problems,
        });
    }
    #[cfg(test)]
    header_was_read();
    let read = SplitLevel::read(path, level);
    // It became one file meanwhile, and its objects are deleted: they are not
    // missing from the level, and no problem of it.
    if !is_split_now(path)? {
        return read_files(path);
    }
    let (level, split, problems) = read?;
    Ok(Read {
        level,
        split: Some(split),
        file: None,
        problems,
    })
}

/// What the file of the level `path`, which is in one file, holds now. `None` when
/// there is none, or the level is split.
pub fn file_version(path: &Path) -> Result<Option<FileVersion>> {
    if !virtual_fs::is_file(path) {
        return Ok(None);
    }
    let text = virtual_fs::read_file(path)?;
    let is_split = std::str::from_utf8(&text).is_ok_and(is_split_text);
    Ok((!is_split).then(|| FileVersion::of(&text)))
}

/// [`read`] for who needs the file's text: of a level in one file that is in order
/// exactly what it holds. It writes and waits like that one: not for the UI thread.
pub fn read_text(path: &Path) -> Result<String> {
    journal::recover(path)?;
    let text = virtual_fs::read_to_string(path)?;
    if !is_split_text(&text) && one_file::is_right(&text) {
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

/// `value` with the keys of all its objects in order.
pub fn sorted(value: &Value) -> Value {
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

/// What a file of a level holds, to tell whether it changed. Its line ends do not
/// count: version control may write others. Nothing else is lost, as a JSON text
/// has no bare `\r` of its own.
pub(crate) fn hash_of(bytes: &[u8]) -> [u8; 32] {
    use sha2::Digest as _;
    let mut hash = sha2::Sha256::new();
    for part in bytes.split(|byte| *byte == b'\r') {
        hash.update(part);
    }
    hash.finalize().into()
}

#[cfg(test)]
mod malformed_tests;
#[cfg(test)]
mod tests;
