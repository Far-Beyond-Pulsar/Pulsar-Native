//! Reading closed regions, and what a save and the undo history have to know of
//! them when they open.

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;

use level_files::{ReadFiles, Region};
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

/// What was read `from` closed regions comes into the level now, and a save
/// compares with it. The closed objects that another program had changed: the
/// undo history has to hear of them while they are still closed.
pub(crate) fn know_read(open: &Handle, mut from: ReadFrom) -> HashSet<ObjectId> {
    let (on_disk, mut changed) = {
        let mut files = lock(open);
        // What another read brought may be edited and saved since.
        let closed = &files.closed_objects;
        from.files.retain(|id| closed.contains_key(id));
        (files.on_disk.clone(), std::mem::take(&mut files.unheard))
    };
    let mut level = on_disk.level();
    changed.extend(level.differ(&from.files));
    level.know(&from.files);
    changed
}
