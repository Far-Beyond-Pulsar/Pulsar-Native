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

/// It is finite and at least [`RegionSize::LOWEST`].
impl Eq for RegionSize {}

impl std::hash::Hash for RegionSize {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.to_bits().hash(state);
    }
}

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
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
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
    let is_open = |region: Option<Region>| region.is_none_or(|it| !closed.regions.contains(&it));
    read_chosen(path, closed.size, cache, is_open)
}

/// The split level `path` with the objects of the regions `regions` and nothing
/// else: only their files are read. For who has the rest of the level already,
/// such as a level that shows it. [`ReadInPart::regions`] says of every object
/// where it is.
///
/// `None` as [`read_in_part`] says.
pub fn read_only(
    path: &Path,
    size: RegionSize,
    regions: &BTreeSet<Region>,
    cache: Option<&Path>,
) -> Result<Option<ReadInPart>> {
    let is_wanted = |region: Option<Region>| region.is_some_and(|it| regions.contains(&it));
    read_chosen(path, size, cache, is_wanted)
}

/// The size of the regions of the split level `path`; `None` when it is in one
/// file.
pub fn region_size(path: &Path) -> Result<Option<RegionSize>> {
    let header: Value = serde_json::from_slice(&virtual_fs::read_file(path)?)?;
    Ok(is_split(&header).then(|| RegionSize::of(&header)))
}

/// Where the heads of the files of the level `level` of the project `project`
/// are kept ([`Index::open`]), so that the next read need not read those of
/// closed regions. `engine_fs::disk_budget` limits the folder. `None` for a
/// level outside the project.
pub fn heads_cache(project: &Path, level: &Path) -> Option<std::path::PathBuf> {
    let level = level.strip_prefix(project).ok()?.to_string_lossy();
    let name = level.replace(['\\', '/'], "__");
    let folder = project.join(".pulsar").join("cache").join("level_heads");
    Some(folder.join(name).with_extension("json"))
}

/// The split level `path` with the objects that `is_open` chooses by their
/// region, `None` for one that has no place.
fn read_chosen(
    path: &Path,
    size: RegionSize,
    cache: Option<&Path>,
    is_open: impl Fn(Option<Region>) -> bool,
) -> Result<Option<ReadInPart>> {
    journal::recover(path)?;
    let header: Value = serde_json::from_slice(&virtual_fs::read_file(path)?)?;
    if !is_split(&header) || size != RegionSize::of(&header) {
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
        if is_open(region) {
            open.push(object);
        } else {
            not_open.push(object.clone());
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

impl Descriptor {
    /// The region it is in when it is a topmost object of a level with regions of
    /// this `size`; `None` when it has no place.
    pub fn region(&self, size: RegionSize) -> Option<Region> {
        region_of(&self.transform, size).filter(|_| !self.placeless)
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
pub struct ReadFiles {
    files: Vec<(Descriptor, [u8; 32])>,
    /// Those of them that are at the top of the level, as the files of the
    /// objects they are under are gone.
    lost: Vec<String>,
    /// Objects whose files are not there.
    gone: Vec<String>,
}

impl ReadFiles {
    /// Leave out the objects whose ids `keep` refuses.
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.files.retain(|(descriptor, _)| keep(&descriptor.id));
        self.lost.retain(|id| keep(id));
        self.gone.retain(|id| keep(id));
    }
}

impl SplitLevel {
    /// The objects `ids` of the level `path` alone, read now. Ids the level does
    /// not have are left out, and objects whose files are gone: they do not keep
    /// the others out. A file that cannot be read is an error, and so is it when
    /// all objects are gone: the folder, or the level is one file by now.
    ///
    /// Who goes on with what was read has to call [`Self::know`]. Until then what
    /// another program changed in these files still counts as a change.
    pub fn read_some(&self, path: &Path, ids: &BTreeSet<String>) -> Result<ReadSome> {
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
                return Ok((id, None));
            }
            let bytes = virtual_fs::read_file(&file)?;
            Ok((id, Some((Object::from_text(&bytes)?, hash_of(&bytes)))))
        });
        let read: Vec<(&String, Option<(Object, [u8; 32])>)> = read.collect::<Result<_>>()?;
        // After the objects: they are deleted once the level is one file.
        let header: Value = serde_json::from_slice(&virtual_fs::read_file(path)?)?;
        anyhow::ensure!(
            ids.is_empty() || is_split(&header),
            "{} is one file by now: open it again",
            path.display()
        );
        let gone = read.iter().filter(|(_, object)| object.is_none());
        let gone = gone.map(|(id, _)| (*id).clone()).collect();
        let read: Vec<(Object, [u8; 32])> = read.into_iter().filter_map(|it| it.1).collect();
        let here: HashSet<String> = read.iter().map(|it| it.0.descriptor.id.clone()).collect();
        let mut objects = Vec::with_capacity(read.len());
        let mut files = Vec::with_capacity(read.len());
        let mut lost = Vec::new();
        for (mut object, hash) in read {
            let of = &mut object.descriptor;
            files.push((of.clone(), hash));
            // Of a ring of parents one is at the top.
            let is_lost = self.parent_of(&of.id).is_none();
            if is_lost || of.parent.as_ref().is_some_and(|it| !ids.contains(it)) {
                of.parent = None;
            }
            // Its parent is one of those that are gone.
            if of.parent.as_ref().is_some_and(|it| !here.contains(it)) {
                of.parent = None;
                lost.push(of.id.clone());
            }
            objects.push(object);
        }
        Ok(ReadSome {
            level: join(header, objects),
            files: ReadFiles { files, lost, gone },
        })
    }

    /// The objects whose files were not read yet: [`read_in_part`] leaves those of
    /// closed regions.
    pub fn unread(&self) -> BTreeSet<String> {
        let all = self.objects.iter();
        let unread = all.filter(|(_, known)| known.hash == UNKNOWN);
        unread.map(|(id, _)| id.clone()).collect()
    }

    /// The objects of `files` that another program changed or deleted: their files
    /// held something else than is known of them, or were gone. Nothing can be said
    /// of what a file holds that was not read before, so its object is none of
    /// these.
    pub fn differ(&self, files: &ReadFiles) -> HashSet<String> {
        let differs = |id: &str, hash: [u8; 32]| {
            let known = self.objects.get(id).filter(|known| known.hash != UNKNOWN);
            known.is_some_and(|known| !known.fits(Some(hash)))
        };
        let differ = files.files.iter();
        let differ = differ.filter(|(of, hash)| differs(&of.id, *hash));
        let gone = files.gone.iter().filter(|id| self.has(id));
        let differ = differ.map(|(of, _)| &of.id).chain(gone);
        differ.cloned().collect()
    }

    /// The level goes on with what `files` held: a save compares with that, and
    /// [`Self::outside`] tells of later changes only: also when the file of an
    /// object that was gone comes back. [`Self::differ`] says before what others
    /// changed.
    pub fn know(&mut self, files: &ReadFiles) {
        for (descriptor, hash) in &files.files {
            self.was_read(descriptor, *hash);
        }
        for id in &files.lost {
            self.lost_its_parent(id);
        }
        for id in &files.gone {
            self.objects.remove(id);
        }
    }
}
