//! A save of many files that is done as a whole or not at all.
//!
//! What is to be written is written to one file first. From the moment that
//! file is there the save counts, and who finds it finishes it, unless the
//! files are not those any more that it was written for.
//!
//! The journal is there during every save. Only who holds the level's lock
//! writes one or carries it out, so one that is found then was left behind.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{Context as _, Result};
use engine_fs::{virtual_fs, FsEntry};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::object::Object;
use crate::{hash_of, lock, objects_folder};

/// Files of a level to write and to delete. The paths are in its folder of
/// objects.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Changes {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    #[serde(default)]
    pub write: BTreeMap<String, String>,
    #[serde(default)]
    pub delete: Vec<String>,
    /// [`Self::note`] fills it in. `None` in a journal that does not say it:
    /// earlier versions of the engine wrote those.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before: Option<Before>,
}

/// What the files of a save held when its journal was written, by their hashes;
/// `None` for a file that was not there.
#[derive(Debug, Serialize, Deserialize)]
struct Before {
    header: Option<String>,
    files: BTreeMap<String, Option<String>>,
}

const JOURNAL: &str = "save.journal";

/// A half written file that nothing has changed for this long is of a save that
/// was killed. A newer one may be of a save that still runs.
const LEFT_BEHIND: Duration = Duration::from_secs(10 * 60);

/// Delete what killed saves left half written in `folder`, which holds `entries`.
/// What cannot be deleted stays until the next time.
pub(crate) fn clear_left_behind(folder: &Path, entries: &[FsEntry]) {
    let half_written = |entry: &&FsEntry| !entry.is_dir && is_half_written(&entry.name);
    for entry in entries.iter().filter(half_written) {
        let written = entry.modified.map(Duration::from_secs);
        // Only here: a browser has no such clock, and no such files.
        let now = UNIX_EPOCH.elapsed().unwrap_or_default();
        if written.is_some_and(|written| now.saturating_sub(written) >= LEFT_BEHIND) {
            let _ = virtual_fs::delete_path(&folder.join(&entry.name));
        }
    }
}

/// Whether `virtual_fs::write_file_atomically` or `virtual_fs::change_files`
/// gives this name to an object's file or a journal before it is whole:
/// `.<file>.<process>.<number>.tmp`.
fn is_half_written(name: &str) -> bool {
    let number = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let file = || {
        let (rest, count) = name.strip_suffix(".tmp")?.rsplit_once('.')?;
        let (file, process) = rest.rsplit_once('.')?;
        (number(count) && number(process)).then_some(file.strip_prefix('.')?)
    };
    file().is_some_and(|file| file == JOURNAL || file.ends_with(".object"))
}

fn journal_of(folder: &Path) -> PathBuf {
    folder.join(JOURNAL)
}

/// The hash of a file's content, as a journal has it.
fn hash_text(content: &[u8]) -> String {
    let hash = hash_of(content);
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The hash of what `file` holds now; `None` when there is no such file. A
/// folder in its place is none.
fn held_by(file: &Path) -> Result<Option<String>> {
    if !virtual_fs::exists(file)? || virtual_fs::is_dir(file) {
        return Ok(None);
    }
    Ok(Some(hash_text(&virtual_fs::read_file(file)?)))
}

impl Changes {
    fn is_empty(&self) -> bool {
        self.header.is_none() && self.write.is_empty() && self.delete.is_empty()
    }

    /// Carry them out on the level `path`, whose objects are in `folder`. It
    /// waits while others write the level.
    pub fn carry_out(&mut self, path: &Path, folder: &Path) -> Result<()> {
        if self.is_empty() {
            return Ok(());
        }
        let _held = lock::hold(folder)?;
        // Another window may have ended in its save. The journal of that one
        // would be written over.
        if let Err(error) = finish(path, folder) {
            tracing::warn!(level = %path.display(), "{error:#}");
        }
        self.leave_out_what_is_there(folder);
        // One that could not be finished would undo this save when it is. A journal
        // of nothing takes its place, for a removal alone may not reach the disk.
        if self.is_empty() && !virtual_fs::exists(&journal_of(folder))? {
            return Ok(());
        }
        self.note(path, folder)?;
        self.apply(path, folder)
    }

    /// Do not write a file whose object is the same already and only written in
    /// another way: with other spaces, or its keys in another order. A level made
    /// outside the editor has such files. One whose head is not first stays so too:
    /// an index without a cache then reads all of it whenever the level opens.
    fn leave_out_what_is_there(&mut self, folder: &Path) {
        let is_there = |file: &str, text: &str| {
            let held = virtual_fs::read_file(&folder.join(file));
            let held = held.and_then(|held| Object::from_text(&held)?.text());
            held.is_ok_and(|held| held == text.as_bytes())
        };
        let there = self.write.par_iter();
        let there = there.filter(|(file, text)| is_there(file, text));
        let there: Vec<String> = there.map(|(file, _)| file.clone()).collect();
        for file in there {
            self.write.remove(&file);
        }
    }

    /// Write the journal: from here on the save counts.
    pub fn note(&mut self, path: &Path, folder: &Path) -> Result<()> {
        virtual_fs::create_dir_all(folder)?;
        let written = self.write.par_iter().map(|(file, _)| file);
        let files = written.chain(self.delete.par_iter());
        let files = files.map(|file| Ok((file.clone(), held_by(&folder.join(file))?)));
        let files: BTreeMap<_, _> = files.collect::<Result<_>>()?;
        let header = match &self.header {
            Some(_) => held_by(path)?,
            None => None,
        };
        self.before = Some(Before { header, files });
        let mut text = serde_json::to_vec(self)?;
        let hash = hash_text(&text);
        text.push(b'\n');
        text.extend_from_slice(hash.as_bytes());
        virtual_fs::change_files(&[(journal_of(folder), text.as_slice())], &[])
            .context("the journal of the save could not be written")
    }

    /// Do what the journal says. May be done again from any point on.
    pub fn apply(&self, path: &Path, folder: &Path) -> Result<()> {
        let mut parts: Vec<&str> = self.write.keys().filter_map(|file| part_of(file)).collect();
        parts.dedup();
        for part in parts {
            virtual_fs::create_dir_all(&folder.join(part))?;
        }
        let write = self.write.iter();
        let write: Vec<(PathBuf, &[u8])> = write
            .map(|(file, text)| (folder.join(file), text.as_bytes()))
            .collect();
        let delete: Vec<PathBuf> = self.delete.iter().map(|file| folder.join(file)).collect();
        virtual_fs::change_files(&write, &delete)?;
        // Last: a level that is split by this save is not one before.
        if let Some(header) = &self.header {
            virtual_fs::change_files(&[(path.to_owned(), header.as_bytes())], &[])?;
        }
        // Only now: the journal cannot be gone from the disk before the files that
        // it has are there.
        let journal = journal_of(folder);
        // All is written: it does not matter who took it away.
        if virtual_fs::exists(&journal)? {
            virtual_fs::delete_path(&journal)?;
        }
        Ok(())
    }

    /// Whether every file is as it was when the journal was written, or as the
    /// save leaves it. Anything else is newer than the journal, or of another
    /// branch, and would be lost.
    fn fits(&self, path: &Path, folder: &Path) -> Result<bool> {
        let mut files = self.write.keys().chain(&self.delete);
        if !files.all(|file| is_object_file(file)) {
            return Ok(false);
        }
        let before = self.before.as_ref();
        let file_fits = |file: &String, after: Option<&String>| -> Result<bool> {
            let now = held_by(&folder.join(file))?;
            let was = before.and_then(|before| before.files.get(file));
            Ok(was == Some(&now) || now == after.map(|text| hash_text(text.as_bytes())))
        };
        let written = self.write.par_iter();
        let written = written.map(|(file, text)| file_fits(file, Some(text)));
        let deleted = self.delete.par_iter().map(|file| file_fits(file, None));
        let files: Vec<bool> = written.chain(deleted).collect::<Result<_>>()?;
        if files.contains(&false) {
            return Ok(false);
        }
        let Some(header) = &self.header else {
            return Ok(true);
        };
        let now = held_by(path)?;
        Ok(before.is_some_and(|before| before.header == now)
            || now == Some(hash_text(header.as_bytes())))
    }
}

fn part_of(file: &str) -> Option<&str> {
    file.split_once('/').map(|(part, _)| part)
}

/// A file of the level, and not one somewhere else that a changed journal
/// names.
fn is_object_file(file: &str) -> bool {
    file.split_once('/').is_some_and(|(part, name)| {
        part.len() == 2
            && part.bytes().all(|byte| byte.is_ascii_hexdigit())
            && name.ends_with(".object")
            && !name.contains(['/', '\\', ':'])
    })
}

/// How many journals of saves that were not finished are kept beside a level.
/// Each takes a crash in a save and files that changed before the level was
/// opened again, so more than one is rare already. A guess.
const KEPT: usize = 8;

/// Where the first of them is kept, the second and so on.
fn place_of(number: usize, folder: &Path) -> PathBuf {
    match number {
        1 => folder.join("save.journal.old"),
        _ => folder.join(format!("save.journal.old{number}")),
    }
}

/// The journals of saves that were not finished.
pub(crate) fn kept_in(folder: &Path) -> Vec<PathBuf> {
    let is_there = |file: &PathBuf| virtual_fs::exists(file).unwrap_or(false);
    let places = (1..=KEPT).map(|number| place_of(number, folder));
    places.filter(is_there).collect()
}

/// Finish a save of the level `path` that was interrupted. One that is still
/// written, here or in another window, is waited for.
pub(crate) fn recover(path: &Path) -> Result<()> {
    let folder = objects_folder(path);
    if !virtual_fs::exists(&journal_of(&folder)).unwrap_or(false) {
        return Ok(());
    }
    let _held = lock::hold(&folder)?;
    finish(path, &folder)
}

/// [`recover`] for who holds the lock. A save whose journal is not whole did not
/// begin. One that the files do not fit any more is left as it is, and its journal
/// is kept ([`kept_in`]) for the person, who is told ([`crate::unfinished_saves`]).
fn finish(path: &Path, folder: &Path) -> Result<()> {
    let journal = journal_of(folder);
    // Who held the lock before may be done with it.
    if !virtual_fs::exists(&journal).unwrap_or(false) {
        return Ok(());
    }
    let text = virtual_fs::read_to_string(&journal)?;
    let changes = text.split_once('\n').and_then(|(changes, hash)| {
        (hash.trim_end() == hash_text(changes.as_bytes())).then_some(())?;
        serde_json::from_str::<Changes>(changes).ok()
    });
    let failed = "a save that was interrupted could not be finished";
    let Some(changes) = changes else {
        tracing::warn!(level = %path.display(), "The journal of a save is not whole and is dropped");
        return virtual_fs::delete_path(&journal);
    };
    if changes.fits(path, folder).context(failed)? {
        return changes.apply(path, folder).context(failed);
    }
    let mut places = (1..=KEPT).map(|number| place_of(number, folder));
    let free = places.find(|file| virtual_fs::exists(file).is_ok_and(|taken| !taken));
    // When there are that many the latest gives way, not what was lost first.
    let kept = free.unwrap_or_else(|| place_of(KEPT, folder));
    tracing::error!(
        level = %path.display(),
        "A save was interrupted, and the level's files changed since: it is not finished. What it was to write is in {}",
        kept.display()
    );
    if let Err(error) = virtual_fs::rename(&journal, &kept) {
        tracing::warn!("The journal stays where it is: {error:#}");
    }
    Ok(())
}
