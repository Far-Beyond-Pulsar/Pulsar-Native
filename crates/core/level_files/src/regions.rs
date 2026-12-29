//! The regions an editor opens and closes one by one: squares of the ground.
//!
//! An object is in the region its topmost parent stands in, so what belongs
//! together opens together. No file says which region it is in: moving an
//! object changes its own file and nothing else. What has no place, like the
//! sun, is in no region ([`Descriptor::placeless`]): it is always open.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use anyhow::Result;
use engine_fs::virtual_fs;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::index::Index;
use crate::object::{file_of, Descriptor, Object};
use crate::split::{join, SplitLevel};
use crate::{hash_of, is_split, is_split_now, journal, objects_folder};

/// A region, by its number along x and z. Which ground that is depends on the
/// [`RegionSize`].
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
pub struct Region {
    pub x: i64,
    pub z: i64,
}

/// The side of a level's regions, in metres. It is a setting of the level, and
/// a level that is open keeps the one it was opened with.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RegionSize(f64);

impl RegionSize {
    /// Its key in the level's `world_settings`.
    pub const KEY: &'static str = "streaming_region_size";
    /// Of a level that does not say.
    pub const DEFAULT: Self = Self(512.0);
    /// What is lower counts as this.
    pub const LOWEST: Self = Self(64.0);

    /// What `level`, or the header of a split level, says now.
    pub fn of(level: &Value) -> Self {
        let metres = level["world_settings"][Self::KEY].as_f64();
        let metres = metres.filter(|metres| metres.is_finite());
        metres.map_or(Self::DEFAULT, |it| Self(it.max(Self::LOWEST.0)))
    }

    pub const fn metres(self) -> f64 {
        self.0
    }

    /// The region `position` is in.
    pub fn region_at(self, position: [f64; 3]) -> Region {
        let number = |at: f64| (at / self.0).floor() as i64;
        Region {
            x: number(position[0]),
            z: number(position[2]),
        }
    }

    /// The corner of `region` with the lowest x and z, in metres.
    pub fn corner(self, region: Region) -> [f64; 2] {
        [region.x as f64 * self.0, region.z as f64 * self.0]
    }
}

/// The regions of a level that are closed, and the size they are of.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClosedRegions {
    pub size: RegionSize,
    pub regions: BTreeSet<Region>,
}

impl ClosedRegions {
    /// Everything is open.
    pub fn none(size: RegionSize) -> Self {
        Self {
            size,
            regions: BTreeSet::new(),
        }
    }
}

/// The region of every object of a level in one file, but for the topmost
/// objects `placeless` and what is under them.
pub fn regions_of(
    level: &Value,
    size: RegionSize,
    placeless: &HashSet<String>,
) -> HashMap<String, Region> {
    let objects = level["objects"].as_array().map_or(&[][..], Vec::as_slice);
    // Parents come before their children.
    let mut regions: HashMap<String, Region> = HashMap::with_capacity(objects.len());
    for object in objects {
        let Some(id) = object["id"].as_str() else {
            continue;
        };
        let region = match object["parent"].as_str() {
            Some(parent) => regions.get(parent).copied(),
            None if placeless.contains(id) => None,
            None => {
                let place = object["transform"]
                    .get("position")
                    .unwrap_or(&object["position"]);
                let place = [0, 1, 2].map(|axis| place[axis].as_f64().unwrap_or(0.0));
                Some(size.region_at(place))
            }
        };
        if let Some(region) = region {
            regions.insert(id.to_owned(), region);
        }
    }
    regions
}

/// A split level of which some regions are not read, but for the heads of their
/// files.
pub struct ReadInPart {
    /// What is open, as a level in one file.
    pub level: Value,
    pub split: SplitLevel,
    /// The objects that are not open.
    pub closed: Vec<Descriptor>,
    /// Every object, in the level's order.
    pub order: Vec<String>,
    /// The region of every object that is in one.
    pub regions: HashMap<String, Region>,
}

/// The split level `path` without what is in the regions `closed`. With a
/// `cache` ([`Index::open`]) only the files of what is open are read, and those
/// that changed since. Like [`crate::read`] it may finish a save or wait for one:
/// not for the UI thread.
///
/// `None` when something is wrong with the files, the level is in one file, or
/// `closed` are regions of another size than it has: [`crate::read`] says what
/// is wrong, and reads it all. A closed object whose file is damaged after its
/// head is found when its region opens.
pub fn read_in_part(
    path: &Path,
    closed: &ClosedRegions,
    cache: Option<&Path>,
) -> Result<Option<ReadInPart>> {
    journal::recover(path)?;
    let header: Value = serde_json::from_slice(&virtual_fs::read_file(path)?)?;
    let size = RegionSize::of(&header);
    if !is_split(&header) || closed.size != size {
        return Ok(None);
    }
    #[cfg(test)]
    crate::header_was_read();
    let (index, problems) = Index::open(path, cache)?;
    if !problems.is_empty() {
        return Ok(None);
    }
    let Some(mut split) = SplitLevel::of_index(&header, &index)? else {
        return Ok(None);
    };

    let mut children = Children::new();
    for object in index.iter() {
        let siblings = children.entry(object.parent.as_deref()).or_default();
        siblings.push(object);
    }
    for siblings in children.values_mut() {
        siblings.sort_by_key(|it| (&it.order, &it.id));
    }
    let mut order = Vec::with_capacity(index.len());
    let mut regions = HashMap::with_capacity(index.len());
    let (mut not_open, mut open) = (Vec::new(), Vec::new());
    let mut next: Vec<(&Descriptor, Option<Region>)> = Vec::new();
    for object in under(&mut children, None) {
        let region = region_of(&object.transform, size);
        if region.is_none() && !object.placeless {
            return Ok(None);
        }
        next.push((object, region.filter(|_| !object.placeless)));
    }
    while let Some((object, region)) = next.pop() {
        // Its file is from before its head had this.
        if object.object_type.is_null() {
            return Ok(None);
        }
        order.push(object.id.clone());
        if let Some(region) = region {
            regions.insert(object.id.clone(), region);
        }
        if region.is_some_and(|region| closed.regions.contains(&region)) {
            not_open.push(object.clone());
        } else {
            open.push(object);
        }
        let below = under(&mut children, Some(&object.id));
        next.extend(below.map(|below| (below, region)));
    }

    let folder = objects_folder(path);
    let read = open.into_par_iter().map(|head| {
        let bytes = virtual_fs::read_file(&folder.join(file_of(&head.id))).ok()?;
        let object = Object::from_text(&bytes).ok()?;
        // Another program wrote it in between.
        (object.descriptor == *head).then(|| (object, hash_of(&bytes)))
    });
    let Some(read) = read.collect::<Option<Vec<_>>>() else {
        return Ok(None);
    };
    let objects = read.into_iter().map(|(object, hash)| {
        split.was_read(&object.descriptor, hash);
        object
    });
    let objects = objects.collect();
    // It became one file meanwhile, and objects may be deleted already.
    if !is_split_now(path)? {
        return Ok(None);
    }
    Ok(Some(ReadInPart {
        level: join(header, objects),
        split,
        closed: not_open,
        order,
        regions,
    }))
}

/// Objects by the one they are under, siblings in their order.
type Children<'a> = HashMap<Option<&'a str>, Vec<&'a Descriptor>>;

/// Take the objects under `parent` out of `children`, the last one first.
fn under<'a>(
    children: &mut Children<'a>,
    parent: Option<&'a str>,
) -> impl Iterator<Item = &'a Descriptor> {
    let below = children.remove(&parent).unwrap_or_default();
    below.into_iter().rev()
}

/// The region of a topmost object with this transform.
fn region_of(transform: &Value, size: RegionSize) -> Option<Region> {
    let place = transform.get("position")?;
    let at = |axis: usize| place[axis].as_f64();
    Some(size.region_at([at(0)?, at(1)?, at(2)?]))
}

impl SplitLevel {
    /// The objects `ids` of the level `path` alone, read now, as a level in one
    /// file. Ids the level does not have are left out, and objects whose files
    /// are gone: they do not keep the others out. A file that cannot be read is
    /// an error, and so is it when all objects are gone: the folder, or the level
    /// is one file by now.
    pub fn read_some(&mut self, path: &Path, ids: &BTreeSet<String>) -> Result<Value> {
        let folder = objects_folder(path);
        anyhow::ensure!(
            ids.is_empty() || virtual_fs::is_dir(&folder),
            "{} is gone",
            folder.display()
        );
        let read = ids.par_iter().filter(|id| self.has(id)).map(|id| {
            let file = folder.join(file_of(id));
            if !virtual_fs::exists(&file)? {
                tracing::warn!("The object {id} is left out: {} is gone", file.display());
                return Ok(None);
            }
            let bytes = virtual_fs::read_file(&file)?;
            Ok(Some((Object::from_text(&bytes)?, hash_of(&bytes))))
        });
        let read: Vec<Option<(Object, [u8; 32])>> = read.collect::<Result<_>>()?;
        // After the objects: they are deleted once the level is one file.
        let header: Value = serde_json::from_slice(&virtual_fs::read_file(path)?)?;
        anyhow::ensure!(
            ids.is_empty() || is_split(&header),
            "{} is one file by now: open it again",
            path.display()
        );
        let read: Vec<(Object, [u8; 32])> = read.into_iter().flatten().collect();
        let here: HashSet<String> = read.iter().map(|it| it.0.descriptor.id.clone()).collect();
        let mut objects = Vec::with_capacity(read.len());
        for (mut object, hash) in read {
            let of = &mut object.descriptor;
            self.was_read(of, hash);
            if of.parent.as_ref().is_some_and(|it| !ids.contains(it)) {
                of.parent = None;
            }
            // Its parent is one of those that are gone.
            if of.parent.as_ref().is_some_and(|it| !here.contains(it)) {
                of.parent = None;
                self.lost_its_parent(&of.id);
            }
            objects.push(object);
        }
        Ok(join(header, objects))
    }
}
