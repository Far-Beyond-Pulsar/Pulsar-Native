//! Reading closed regions, and what a save and the undo history have to know of
//! them when they open.

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;

use level_files::{ReadFiles, Region, SplitLevel};
use serde_json::Value;

use super::{lock, Handle, ObjectId};

/// What [`read_regions`] read.
pub(crate) struct ReadRegions {
    pub path: PathBuf,
    /// The objects, as a level in one file.
    pub level: Value,
    pub from: ReadFrom,
}

/// What closed regions were read from.
#[derive(Default)]
pub(crate) struct ReadFrom {
    files: ReadFiles,
    /// [`super::Files::followed`] before they were read.
    pub followed: u64,
}

/// The objects of `regions` that are not in the world, read from their files. It
/// needs no lock on the world.
pub(crate) fn read_regions(
    open: &Handle,
    regions: &BTreeSet<Region>,
) -> Result<ReadRegions, String> {
    let (on_disk, ids, followed) = {
        let files = lock(open);
        let ids = files.not_here(regions);
        (files.on_disk.clone(), ids, files.followed)
    };
    let read = on_disk.copy().read_some(&on_disk.path, &ids);
    let read = read.map_err(|error| format!("Failed to read the region: {error:#}"))?;
    Ok(ReadRegions {
        path: on_disk.path,
        level: read.level,
        from: ReadFrom {
            files: read.files,
            followed,
        },
    })
}

/// The closed objects that another program had changed: those of what was read
/// `from` closed regions, and those that a Save As took over. The undo history
/// has to hear of them while they are still closed.
pub(crate) fn changed_in(open: &Handle, from: &ReadFrom) -> HashSet<ObjectId> {
    let (on_disk, mut changed) = {
        let mut files = lock(open);
        (files.on_disk.clone(), std::mem::take(&mut files.unheard))
    };
    let mut differ = on_disk.level().differ(&from.files);
    // What another read brought may be edited and saved since.
    differ.retain(|id| lock(open).closed_objects.contains_key(id));
    changed.extend(differ);
    changed
}

/// What was read `from` closed regions is in the level now, and a save compares
/// with it. Before they count as open: only what is still closed came in.
pub(crate) fn know_read(open: &Handle, mut from: ReadFrom) {
    let on_disk = {
        let files = lock(open);
        let closed = &files.closed_objects;
        from.files.retain(|id| closed.contains_key(id));
        files.on_disk.clone()
    };
    on_disk.level().know(&from.files);
}

/// What a save of the level with the files `open` compares with, for an editor
/// that goes on with a copy of that level. It waits for a save that is written,
/// and reads the files that were not read yet. Ask before the copy is made: what
/// another program changes in between is then a change to the other editor.
pub(crate) fn comparison(open: &Handle) -> Result<SplitLevel, String> {
    let on_disk = lock(open).on_disk.clone();
    let mut level = on_disk.copy();
    let unread = level.unread();
    if !unread.is_empty() {
        let read = level.read_some(&on_disk.path, &unread);
        let read = read.map_err(|e| format!("Failed to read the closed regions: {e:#}"))?;
        level.know(&read.files);
    }
    Ok(level)
}
