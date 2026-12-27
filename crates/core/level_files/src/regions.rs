//! The regions an editor opens and closes one by one: squares of the ground.
//!
//! An object is in the region its topmost parent stands in, so what belongs
//! together opens together. No file says which region it is in: moving an
//! object changes its own file and nothing else.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use anyhow::Result;
use engine_fs::virtual_fs;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::index::Index;
use crate::object::{file_of, Descriptor, Object};
use crate::split::{join, SplitLevel};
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

/// The region of every object of a level in one file.
pub fn regions_of(level: &Value) -> HashMap<String, Region> {
    let objects = level["objects"].as_array().map_or(&[][..], Vec::as_slice);
    // Parents come before their children.
    let mut regions: HashMap<String, Region> = HashMap::with_capacity(objects.len());
    for object in objects {
        let Some(id) = object["id"].as_str() else {
            continue;
        };
        let above = object["parent"].as_str().and_then(|it| regions.get(it));
        let region = above.copied().unwrap_or_else(|| {
            let place = object["transform"]
                .get("position")
                .unwrap_or(&object["position"]);
            Region::of([0, 1, 2].map(|axis| place[axis].as_f64().unwrap_or(0.0)))
        });
        regions.insert(id.to_owned(), region);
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
    /// The region of every object.
    pub regions: HashMap<String, Region>,
}

/// The split level `path` without what is in the regions `closed`. With a
/// `cache` ([`Index::open`]) only the files of what is open are read, and those
/// that changed since.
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
    let mut next: Vec<(&Descriptor, Option<Region>)> =
        under(&mut children, None).map(|it| (it, None)).collect();
    while let Some((object, region)) = next.pop() {
        let Some(region) = region.or_else(|| region_of(&object.transform)) else {
            return Ok(None);
        };
        // Its file is from before its head had this.
        if object.object_type.is_null() {
            return Ok(None);
        }
        order.push(object.id.clone());
        regions.insert(object.id.clone(), region);
        if closed.contains(&region) {
            not_open.push(object.clone());
        } else {
            open.push(object);
        }
        let below = under(&mut children, Some(&object.id));
        next.extend(below.map(|below| (below, Some(region))));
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

impl SplitLevel {
    /// The objects `ids` of the level `path` alone, read now, as a level in one
    /// file. Ids the level does not have are left out.
    pub fn read_some(&mut self, path: &Path, ids: &BTreeSet<String>) -> Result<Value> {
        let header = serde_json::from_slice(&virtual_fs::read_file(path)?)?;
        let folder = objects_folder(path);
        let read = ids.par_iter().filter(|id| self.has(id)).map(|id| {
            let bytes = virtual_fs::read_file(&folder.join(file_of(id)))?;
            Ok((Object::from_text(&bytes)?, hash_of(&bytes)))
        });
        let read: Vec<(Object, [u8; 32])> = read.collect::<Result<_>>()?;
        let mut objects = Vec::with_capacity(read.len());
        for (mut object, hash) in read {
            let of = &mut object.descriptor;
            self.was_read(of, hash);
            if of.parent.as_ref().is_some_and(|it| !ids.contains(it)) {
                of.parent = None;
            }
            objects.push(object);
        }
        Ok(join(header, objects))
    }
}
