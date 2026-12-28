//! A save of many files that is done as a whole or not at all.
//!
//! What is to be written is written to one file first. From the moment that
//! file is there the save counts, and who finds it finishes it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{Context as _, Result};
use engine_fs::{virtual_fs, FsEntry};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::{hash_of, objects_folder};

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

/// Whether `virtual_fs::write_file_atomically` gives this name to an object's
/// file or a journal before it is whole: `.<file>.<process>.<number>.tmp`.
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

impl Changes {
    fn is_empty(&self) -> bool {
        self.header.is_none() && self.write.is_empty() && self.delete.is_empty()
    }

    /// Carry them out on the level `path`, whose objects are in `folder`.
    pub fn carry_out(&self, path: &Path, folder: &Path) -> Result<()> {
        if self.is_empty() {
            return Ok(());
        }
        self.note(folder)?;
        self.apply(path, folder)
    }

    /// Write the journal: from here on the save counts.
    pub fn note(&self, folder: &Path) -> Result<()> {
        virtual_fs::create_dir_all(folder)?;
        let mut text = serde_json::to_vec(self)?;
        let hash = hash_of(&text);
        text.push(b'\n');
        for byte in hash {
            text.extend_from_slice(format!("{byte:02x}").as_bytes());
        }
        virtual_fs::write_file_atomically(&journal_of(folder), &text)
            .context("the journal of the save could not be written")
    }

    /// May be done again from any point on.
    fn apply(&self, path: &Path, folder: &Path) -> Result<()> {
        let mut parts: Vec<&str> = self.write.keys().filter_map(|file| part_of(file)).collect();
        parts.dedup();
        for part in parts {
            virtual_fs::create_dir_all(&folder.join(part))?;
        }
        self.write.par_iter().try_for_each(|(file, text)| {
            virtual_fs::write_file_atomically(&folder.join(file), text.as_bytes())
        })?;
        for file in &self.delete {
            let file = folder.join(file);
            if virtual_fs::exists(&file)? {
                virtual_fs::delete_path(&file)?;
            }
        }
        // Last: a level that is split by this save is not one before.
        if let Some(header) = &self.header {
            virtual_fs::write_file_atomically(path, header.as_bytes())?;
        }
        virtual_fs::delete_path(&journal_of(folder))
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

/// Finish a save of the level `path` that was interrupted. One whose journal
/// is not whole did not begin.
pub(crate) fn recover(path: &Path) -> Result<()> {
    let folder = objects_folder(path);
    let journal = journal_of(&folder);
    if !virtual_fs::exists(&journal).unwrap_or(false) {
        return Ok(());
    }
    let text = virtual_fs::read_to_string(&journal)?;
    let changes = text.split_once('\n').and_then(|(changes, hash)| {
        let expected: String = hash_of(changes.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        (hash.trim_end() == expected).then_some(())?;
        serde_json::from_str::<Changes>(changes).ok()
    });
    let safe = |changes: &Changes| {
        let mut files = changes.write.keys().chain(&changes.delete);
        files.all(|file| is_object_file(file))
    };
    match changes.filter(safe) {
        Some(changes) => changes
            .apply(path, &folder)
            .context("a save that was interrupted could not be finished"),
        None => virtual_fs::delete_path(&journal),
    }
}
