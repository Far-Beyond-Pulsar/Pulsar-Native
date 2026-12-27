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

use crate::object::{file_of, Object};
use crate::split::{join, SplitLevel};
use crate::{hash_of, objects_folder};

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
