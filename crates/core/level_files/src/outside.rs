//! What another program changed in the files of a split level since they were
//! read or written: a checkout, a merge, a sync, another window. A save that
//! failed must not look like one.

use std::path::Path;

use anyhow::{Context as _, Result};
use engine_fs::virtual_fs;
use rayon::prelude::*;
use serde_json::Value;

use crate::journal::Changes;
use crate::object::file_of;
use crate::split::{header_text, Known, SplitLevel, NO_FILE};
use crate::{hash_of, is_split, objects_folder};

/// The hash of the header `path` as a save compares it. An error when that is
/// not the header of a split level.
pub(crate) fn header_on_disk(path: &Path) -> Result<[u8; 32]> {
    let bytes = virtual_fs::read_file(path)
        .context("the level's file cannot be read; Save As writes the level somewhere else")?;
    let header: Value = serde_json::from_slice(&bytes).context(
        "another program left the level's file unfinished or with the marks of a merge; \
         repair it, or use Save As",
    )?;
    anyhow::ensure!(
        is_split(&header),
        "another program made the level one file; open it again, or use Save As"
    );
    Ok(hash_of(&header_text(&header)?))
}

impl SplitLevel {
    /// The objects of `changes`, which make this level `next`, whose files hold
    /// neither what is known of them nor what the change leaves: sorted.
    /// `changes` has looked at the files.
    pub(crate) fn conflicts(&self, changes: &Changes, next: &Self) -> Vec<String> {
        let differs = |id: &str, new: Option<[u8; 32]>| {
            let file = file_of(id);
            let finds = |hash| changes.finds(&file, hash);
            let known = self.objects.get(id);
            let hash = known.map(|it| it.hash).filter(|hash| *hash != NO_FILE);
            let maybe = known.and_then(|it| it.maybe);
            !finds(new) && !finds(hash) && !maybe.is_some_and(finds)
        };
        let written = next.objects.par_iter().filter(|(id, known)| {
            changes.write.contains_key(&file_of(id)) && differs(id, Some(known.hash))
        });
        let deleted = self.objects.par_iter().filter(|(id, _)| {
            // What is neither in the level nor deleted is in `next` too.
            !next.objects.contains_key(*id) && differs(id, None)
        });
        let all = written.chain(deleted).map(|(id, _)| id.clone());
        let mut all: Vec<String> = all.collect();
        all.sort_unstable();
        all
    }

    /// The save that was to do `changes`, and to make this `next`, failed. Each of
    /// their files may hold what it did before or what the save wrote, so the next
    /// save writes or deletes all of them again, and takes neither for another
    /// program's. `on_disk`: the header before it.
    pub(crate) fn forget(&mut self, changes: &Changes, on_disk: Option<[u8; 32]>, next: Self) {
        if changes.header.is_some() {
            // Without files yet, there is nothing to compare with.
            if let Some(header) = on_disk {
                self.header = header;
                self.header_maybe = Some(next.header);
            }
        }
        let may_hold = |known: &mut Known, file: &str, new: Option<[u8; 32]>| {
            // An earlier save that failed may have got as far as this file.
            if let Some(was) = known.maybe.filter(|was| changes.finds(file, *was)) {
                known.hash = was.unwrap_or(NO_FILE);
            }
            known.maybe = Some(new);
        };
        for (id, known) in &mut self.objects {
            // What a save neither has nor deletes is in `next` too.
            if !next.objects.contains_key(id) {
                may_hold(known, &file_of(id), None);
            }
        }
        for (id, known) in next.objects {
            let file = file_of(&id);
            if changes.write.contains_key(&file) {
                let new = known.hash;
                let known = self.objects.entry(id).or_insert(Known {
                    hash: NO_FILE,
                    ..known
                });
                may_hold(known, &file, Some(new));
            }
        }
    }

    /// The next save writes over whatever the files of the objects `ids` hold
    /// now: somebody looked at both and chose what is in the editor. It reads
    /// those files.
    pub fn keep(&mut self, path: &Path, ids: &[String]) -> Result<()> {
        let folder = objects_folder(path);
        for id in ids {
            let file = folder.join(file_of(id));
            let hash = if virtual_fs::exists(&file)? {
                hash_of(&virtual_fs::read_file(&file)?)
            } else {
                // Not forgotten: others are under it.
                NO_FILE
            };
            let known = self.objects.entry(id.clone()).or_insert_with(|| Known {
                hash,
                maybe: None,
                // It gets one when it is saved.
                order: String::new(),
                parent: None,
                lost_parent: None,
                more: Box::default(),
            });
            known.hash = hash;
            known.maybe = None;
        }
        Ok(())
    }

    /// [`Self::keep`] for the header.
    pub fn keep_header(&mut self, path: &Path) -> Result<()> {
        self.header = header_on_disk(path)?;
        self.header_maybe = None;
        Ok(())
    }
}
