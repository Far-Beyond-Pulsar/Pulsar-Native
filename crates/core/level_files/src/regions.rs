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
use crate::split::{join, SplitLevel, UNKNOWN};
use crate::{hash_of, is_split, journal, objects_folder};

/// A region, by its number along x and z.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
pub struct Region {
    pub x: i64,
    pub z: i64,
}

impl Region {
    /// The side of a region, in metres.
    pub const SIZE: f64 = 512.0;

    /// The one `position` is in.
    pub fn of(position: [f64; 3]) -> Self {
        let number = |at: f64| (at / Self::SIZE).floor() as i64;
        Self {
            x: number(position[0]),
            z: number(position[2]),
        }
    }

    /// Its corner with the lowest x and z, in metres.
    pub fn corner(self) -> [f64; 2] {
        [self.x as f64 * Self::SIZE, self.z as f64 * Self::SIZE]
    }
}

/// The region of every object of a level in one file, but for the topmost
/// objects `placeless` and what is under them.
pub fn regions_of(level: &Value, placeless: &HashSet<String>) -> HashMap<String, Region> {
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
                Some(Region::of(place))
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
/// `None` when something is wrong with the files, or the level is in one file:
/// [`crate::read`] says what, and reads it all. A closed object whose file is
/// damaged after its head is found when its region opens.
pub fn read_in_part(
    path: &Path,
    closed: &BTreeSet<Region>,
    cache: Option<&Path>,
) -> Result<Option<ReadInPart>> {
    journal::recover(path)?;
    let header: Value = serde_json::from_slice(&virtual_fs::read_file(path)?)?;
    if !is_split(&header) {
        return Ok(None);
    }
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
        let region = region_of(&object.transform);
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
        if region.is_some_and(|region| closed.contains(&region)) {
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
fn region_of(transform: &Value) -> Option<Region> {
    let place = transform.get("position")?;
    let at = |axis: usize| place[axis].as_f64();
    Some(Region::of([at(0)?, at(1)?, at(2)?]))
}

impl Descriptor {
    /// The region it is in when it is a topmost object; `None` when it has no
    /// place.
    pub fn region(&self) -> Option<Region> {
        region_of(&self.transform).filter(|_| !self.placeless)
    }
}

/// What [`SplitLevel::read_some`] read.
pub struct ReadSome {
    /// The objects, as a level in one file.
    pub level: Value,
    pub files: ReadFiles,
}

/// What the files of some objects held when they were read.
#[derive(Clone, Debug, Default)]
pub struct ReadFiles(Vec<(Descriptor, [u8; 32])>);

impl ReadFiles {
    /// Leave out the objects whose ids `keep` refuses.
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.0.retain(|(descriptor, _)| keep(&descriptor.id));
    }
}

impl SplitLevel {
    /// The objects `ids` of the level `path` alone, read now. Ids the level does
    /// not have are left out.
    ///
    /// Who goes on with what was read has to call [`Self::know`]. Until then what
    /// another program changed in these files still counts as a change.
    pub fn read_some(&self, path: &Path, ids: &BTreeSet<String>) -> Result<ReadSome> {
        let header = serde_json::from_slice(&virtual_fs::read_file(path)?)?;
        let folder = objects_folder(path);
        let read = ids.par_iter().filter(|id| self.has(id)).map(|id| {
            let bytes = virtual_fs::read_file(&folder.join(file_of(id)))?;
            Ok((Object::from_text(&bytes)?, hash_of(&bytes)))
        });
        let read: Vec<(Object, [u8; 32])> = read.collect::<Result<_>>()?;
        let mut objects = Vec::with_capacity(read.len());
        let mut files = Vec::with_capacity(read.len());
        for (mut object, hash) in read {
            let of = &mut object.descriptor;
            files.push((of.clone(), hash));
            // Of a ring of parents one is at the top.
            let is_lost = self.parent_of(&of.id).is_none();
            if is_lost || of.parent.as_ref().is_some_and(|it| !ids.contains(it)) {
                of.parent = None;
            }
            objects.push(object);
        }
        Ok(ReadSome {
            level: join(header, objects),
            files: ReadFiles(files),
        })
    }

    /// The objects whose files were not read yet: [`read_in_part`] leaves those of
    /// closed regions.
    pub fn unread(&self) -> BTreeSet<String> {
        let all = self.objects.iter();
        let unread = all.filter(|(_, known)| known.hash == UNKNOWN);
        unread.map(|(id, _)| id.clone()).collect()
    }

    /// The objects of `files` that another program changed: their files held
    /// something else than is known of them. Nothing can be said of a file that
    /// was not read before, so its object is none of these.
    pub fn differ(&self, files: &ReadFiles) -> HashSet<String> {
        let differs = |id: &str, hash: [u8; 32]| {
            let known = self.objects.get(id).filter(|known| known.hash != UNKNOWN);
            known.is_some_and(|known| !known.fits(Some(hash)))
        };
        let differ = files.0.iter().filter(|(of, hash)| differs(&of.id, *hash));
        differ.map(|(of, _)| of.id.clone()).collect()
    }

    /// The level goes on with what `files` held: a save compares with that, and
    /// [`Self::outside`] tells of later changes only. [`Self::differ`] says before
    /// what others changed.
    pub fn know(&mut self, files: &ReadFiles) {
        for (descriptor, hash) in &files.0 {
            self.was_read(descriptor, *hash);
        }
    }
}
