//! The files of a split level (`level_files`) that is open in the editor.
//!
//! What a save compares with is kept beside the world the level is open in.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use engine_backend::scene::level_streaming::placeless;
use engine_backend::scene::{SceneWorldExt as _, SiblingIndex, StableId};
use level_files::{ClosedRegions, Problem, Region, SplitLevel};
use pulsar_scene_model::world_ext::set_unique_ids;
use pulsar_scenedb::World;
use pulsar_solids::absent;
use serde_json::Value;

use super::{LevelFile, ObjectId, ObjectType};

/// The split level that is open in a world.
#[derive(Default)]
pub struct Open(Mutex<Option<Files>>);

pub type Handle = Arc<Open>;

/// The files on the disk. They have a lock of their own: a save holds it for as
/// long as it writes, and what the editor draws does not wait for that.
#[derive(Clone)]
struct OnDisk {
    path: PathBuf,
    level: Arc<Mutex<SplitLevel>>,
}

impl OnDisk {
    fn new(path: &Path, level: SplitLevel) -> Self {
        Self {
            path: path.to_owned(),
            level: Arc::new(Mutex::new(level)),
        }
    }

    fn level(&self) -> MutexGuard<'_, SplitLevel> {
        self.level.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `level` with the objects `closed`, which are not open. Copies of a level
    /// are whole. `places`: where the objects are among their siblings, those
    /// that are not open too.
    fn whole(
        &self,
        mut level: Value,
        closed: &BTreeSet<ObjectId>,
        places: &Places,
    ) -> Result<Value, String> {
        if closed.is_empty() {
            return Ok(level);
        }
        let failed = |error| format!("Failed to read the closed regions: {error:#}");
        let rest = self.level().read_some(&self.path, closed);
        let mut rest = rest.map_err(failed)?;
        if let (Some(all), Value::Array(rest)) =
            (level["objects"].as_array_mut(), rest["objects"].take())
        {
            all.extend(rest);
            in_order(all, places);
        }
        if let (Some(all), Value::Object(rest)) = (
            level["components"].as_object_mut(),
            rest["components"].take(),
        ) {
            all.extend(rest);
        }
        Ok(level)
    }
}

struct Files {
    on_disk: OnDisk,
    /// Objects the world was given when the level opened. One of these that is
    /// not there any more was deleted.
    came_in: HashSet<ObjectId>,
    /// The region of every object the files have, but for those that are in
    /// none.
    regions: HashMap<ObjectId, Region>,
    /// Its size is from when the level opened: a change of the setting is for
    /// the next time.
    closed: ClosedRegions,
    /// What the Hierarchy shows of objects that are not open.
    closed_objects: BTreeMap<ObjectId, ClosedObject>,
    /// Another one after each change of regions.
    revision: u64,
}

/// A number no other call gave.
fn next_revision() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    LAST.fetch_add(1, Ordering::Relaxed) + 1
}

impl Files {
    /// Those of the objects that are not open.
    fn add_places(&self, places: &mut Places) {
        let closed = self.closed_objects.iter();
        places.extend(closed.map(|(id, object)| (id.clone(), object.place)));
    }

    /// The objects of `regions` that are only in their files.
    fn not_here(&self, regions: &BTreeSet<Region>) -> BTreeSet<ObjectId> {
        let of = self.regions.iter();
        let of = of.filter(|(id, region)| regions.contains(region) && !self.came_in.contains(*id));
        of.map(|(id, _)| id.clone()).collect()
    }
}

/// Where objects are among their siblings ([`SiblingIndex`]).
pub type Places = HashMap<ObjectId, u64>;

/// Put the trees of `objects`, each of which is in one piece, in order.
fn in_order(objects: &mut [Value], places: &Places) {
    let mut trees: HashMap<String, u64> = HashMap::with_capacity(objects.len());
    for object in objects.iter() {
        let Some(id) = object["id"].as_str() else {
            continue;
        };
        let above = object["parent"].as_str().and_then(|it| trees.get(it));
        let place = above.or_else(|| places.get(id)).copied();
        trees.insert(id.to_owned(), place.unwrap_or(u64::MAX));
    }
    objects.sort_by_key(|object| object["id"].as_str().and_then(|id| trees.get(id)).copied());
}

/// Where everything in `world` is among its siblings; nothing when its level is
/// in one file, which needs none.
pub(super) fn places(world: &World) -> Places {
    if files_of(world).is_none() {
        return Places::new();
    }
    let all = world.query::<(&StableId, &SiblingIndex)>();
    all.map(|(_, (id, place))| (id.0.clone(), place.0))
        .collect()
}

/// An object that is only in its file.
#[derive(Clone, Debug)]
pub struct ClosedObject {
    pub name: String,
    pub object_type: ObjectType,
    pub parent: Option<ObjectId>,
    pub region: Region,
    /// Its [`SiblingIndex`], which it has again when it opens.
    pub place: u64,
}

/// A region with something in it, as the Regions tab shows it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RegionInfo {
    pub region: Region,
    /// Its corner with the lowest x and z, in metres.
    pub corner: [f64; 2],
    /// How many objects it has in the files.
    pub objects: usize,
    pub is_open: bool,
}

/// The level in `path` and its files; `None` for a level in one file.
pub(super) fn open(path: &Path) -> Result<Option<(Value, SplitLevel)>, String> {
    let read = level_files::read(path).map_err(|e| format!("Failed to read the level: {e:#}"))?;
    let Some(split) = read.split else {
        return Ok(None);
    };
    for problem in &read.problems {
        tracing::error!(level = %path.display(), "{}", describe(problem));
    }
    Ok(Some((read.level, split)))
}

/// The level in `path` without what is in the regions `closed`, whose files are
/// not read. `None` when it has to be read whole ([`open`]).
pub(super) fn open_in_part(
    path: &Path,
    closed: &ClosedRegions,
    cache: Option<&Path>,
) -> Option<level_files::ReadInPart> {
    if closed.regions.is_empty() {
        return None;
    }
    match level_files::read_in_part(path, closed, cache) {
        Ok(read) => read,
        Err(error) => {
            // Reading it whole says what is wrong with it.
            tracing::debug!("The level cannot be read in part: {error:#}");
            None
        }
    }
}

/// What is wrong, for the log.
fn describe(problem: &Problem) -> String {
    match problem {
        Problem::Unreadable { file, error } => {
            format!(
                "Not in the level: {} cannot be read: {error}",
                file.display()
            )
        }
        Problem::Duplicate { file, id } => {
            format!(
                "Not used: {} is a second file of the object {id}",
                file.display()
            )
        }
        Problem::NoParent { id, parent } => {
            format!("The parent {parent} of the object {id} is not in the level")
        }
        Problem::UnderItself { id, parent } => {
            format!("The object {id} is under itself, through {parent}")
        }
    }
}

/// `world` has the level `path` now, and should have `objects`.
pub(super) fn opened(
    world: &World,
    path: &Path,
    level: Option<SplitLevel>,
    objects: &[ObjectId],
    regions: HashMap<ObjectId, Region>,
    closed: ClosedRegions,
    closed_objects: BTreeMap<ObjectId, ClosedObject>,
) {
    set_unique_ids(world, level.is_some());
    say_what_is_absent(world, &closed);
    let files = level.map(|level| Files {
        on_disk: OnDisk::new(path, level),
        came_in: objects
            .iter()
            .filter(|id| world.entity_for(id).is_some())
            .cloned()
            .collect(),
        regions,
        closed,
        closed_objects,
        revision: next_revision(),
    });
    let open = world.extension::<Open>();
    *open.0.lock().unwrap_or_else(PoisonError::into_inner) = files;
}

/// What is solid in closed regions is not known, for who asks (a navmesh).
fn say_what_is_absent(world: &World, closed: &ClosedRegions) {
    let area = |region: &Region| {
        let min = closed.size.corner(*region);
        let max = min.map(|at| at + closed.size.metres());
        absent::Area { min, max }
    };
    let areas: Vec<_> = closed.regions.iter().map(area).collect();
    absent::set(world, &areas);
}

/// The files of the level open in `world`; `None` when it is in one file.
pub fn files_of(world: &World) -> Option<Handle> {
    let open = world.extension::<Open>();
    let is_split = open
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some();
    is_split.then_some(open)
}

fn lock(open: &Open) -> MutexGuard<'_, Option<Files>> {
    open.0.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The regions of the level that is open in `world`, in order; none when it is
/// in one file.
pub fn regions(world: &World) -> Vec<RegionInfo> {
    let open = world.extension::<Open>();
    let files = lock(&open);
    let Some(files) = files.as_ref() else {
        return Vec::new();
    };
    let mut counted: BTreeMap<Region, usize> = BTreeMap::new();
    for region in files.regions.values() {
        *counted.entry(*region).or_default() += 1;
    }
    let info = |(region, objects)| RegionInfo {
        region,
        corner: files.closed.size.corner(region),
        objects,
        is_open: !files.closed.regions.contains(&region),
    };
    counted.into_iter().map(info).collect()
}

/// Changes when [`regions`] may.
pub fn regions_revision(world: &World) -> u64 {
    let open = world.extension::<Open>();
    let files = lock(&open);
    files.as_ref().map_or(0, |files| files.revision)
}

/// The objects that are not open.
pub fn closed_objects(world: &World) -> BTreeMap<ObjectId, ClosedObject> {
    let open = world.extension::<Open>();
    let files = lock(&open);
    let closed = files.as_ref().map(|files| files.closed_objects.clone());
    closed.unwrap_or_default()
}

/// The closed regions the objects `ids` are in: an edit of them has to open
/// these first.
pub fn closed_regions_of(world: &World, ids: &[ObjectId]) -> BTreeSet<Region> {
    let open = world.extension::<Open>();
    let files = lock(&open);
    let Some(files) = files.as_ref() else {
        return BTreeSet::new();
    };
    let of = ids.iter().filter(|id| !files.came_in.contains(*id));
    let of = of.filter_map(|id| files.regions.get(id).copied());
    of.filter(|region| files.closed.regions.contains(region))
        .collect()
}

/// The region the object `id` was in when the level was saved last. `None`: it
/// has no place, and is always open.
pub(super) fn region_of(world: &World, id: &str) -> Option<Region> {
    let open = world.extension::<Open>();
    let files = lock(&open);
    files.as_ref()?.regions.get(id).copied()
}

/// Every closed region.
pub fn closed_regions(world: &World) -> BTreeSet<Region> {
    closed_with_size(world).map_or_else(BTreeSet::new, |closed| closed.regions)
}

/// [`closed_regions`] and the size they are of; `None` when the level is in one
/// file.
pub fn closed_with_size(world: &World) -> Option<ClosedRegions> {
    let open = world.extension::<Open>();
    let files = lock(&open);
    files.as_ref().map(|files| files.closed.clone())
}

/// The objects of `regions` that are not in the world, read from their files,
/// as a level in one file. It needs no lock on the world.
pub(super) fn read_regions(
    open: &Handle,
    regions: &BTreeSet<Region>,
) -> Result<(PathBuf, Value), String> {
    let (on_disk, ids) = {
        let files = lock(open);
        let files = files.as_ref().ok_or("The level was closed")?;
        (files.on_disk.clone(), files.not_here(regions))
    };
    let level = on_disk.level().read_some(&on_disk.path, &ids);
    let level = level.map_err(|error| format!("Failed to read the region: {error:#}"))?;
    Ok((on_disk.path, level))
}

/// The objects `ids` of `regions` came into `world`.
pub(super) fn regions_opened(world: &World, regions: &BTreeSet<Region>, ids: &[ObjectId]) {
    let open = world.extension::<Open>();
    let mut files = lock(&open);
    if let Some(files) = files.as_mut() {
        files
            .closed
            .regions
            .retain(|region| !regions.contains(region));
        let is_closed = |object: &ClosedObject| !regions.contains(&object.region);
        files.closed_objects.retain(|_, object| is_closed(object));
        files.revision = next_revision();
        say_what_is_absent(world, &files.closed);
        let here = ids.iter().filter(|id| world.entity_for(id).is_some());
        files.came_in.extend(here.cloned());
    }
}

/// `regions` are closed now, and the objects `gone` of the files are not in the
/// world any more.
pub(super) fn regions_closed(
    world: &World,
    regions: &BTreeSet<Region>,
    gone: BTreeMap<ObjectId, ClosedObject>,
) {
    let open = world.extension::<Open>();
    let mut files = lock(&open);
    if let Some(files) = files.as_mut() {
        files.closed.regions.extend(regions);
        say_what_is_absent(world, &files.closed);
        for id in gone.keys() {
            files.came_in.remove(id);
        }
        files.closed_objects.extend(gone);
        files.revision = next_revision();
    }
}

/// `level`, a copy of what is in the world, with the closed regions.
pub(super) fn with_closed_regions(
    open: &Handle,
    level: &LevelFile,
    mut places: Places,
) -> Result<Value, String> {
    let level = serde_json::to_value(level).map_err(|e| format!("Failed to serialize: {e}"))?;
    let (on_disk, closed) = match lock(open).as_ref() {
        Some(files) => {
            files.add_places(&mut places);
            (files.on_disk.clone(), files.not_here(&files.closed.regions))
        }
        None => return Ok(level),
    };
    on_disk.whole(level, &closed, &places)
}

/// Write `level` to `path`: the files that changed, or all of them when it is
/// saved somewhere else.
pub(super) fn save(
    open: &Handle,
    path: &Path,
    level: &LevelFile,
    mut places: Places,
) -> Result<(), String> {
    let failed = |error: &dyn std::fmt::Display| format!("Failed to write the level: {error:#}");
    // Through its text: numbers read as they do from a file.
    let text = serde_json::to_vec(level).map_err(|e| failed(&e))?;
    let mut level: Value = serde_json::from_slice(&text).map_err(|e| failed(&e))?;
    let objects = level["objects"].as_array().into_iter().flatten();
    let mut here: HashSet<ObjectId> = objects
        .filter_map(|it| it["id"].as_str().map(str::to_owned))
        .collect();

    // The editor asks for its regions while this goes on: see `OnDisk`.
    let (on_disk, came_in, closed, size) = {
        let files = lock(open);
        let files = files
            .as_ref()
            .ok_or("The level was closed before it was saved")?;
        files.add_places(&mut places);
        (
            files.on_disk.clone(),
            files.came_in.clone(),
            files.not_here(&files.closed.regions),
            files.closed.size,
        )
    };
    let mut elsewhere = None;
    if on_disk.path != path {
        let there = level_files::read(path).ok().and_then(|read| read.split);
        elsewhere = Some(there.unwrap_or_default());
        level = on_disk.whole(level, &closed, &places)?;
        here.extend(closed.iter().cloned());
    }
    let mut deleted: HashSet<ObjectId> = match &elsewhere {
        // It replaces what is there.
        Some(there) => there.ids().map(str::to_owned).collect(),
        None => came_in.clone(),
    };
    deleted.retain(|id| !here.contains(id));
    let placeless = placeless(&level);
    let describe = |_: &Value, head: &mut level_files::Descriptor| {
        head.placeless = placeless.contains(&head.id);
    };
    let saved = match &mut elsewhere {
        Some(split) => split.save_in_order(path, &level, &deleted, &places, &describe),
        None => on_disk
            .level()
            .save_in_order(path, &level, &deleted, &places, &describe),
    };
    let saved = saved.map_err(|e| failed(&e))?;
    for id in &saved.missing {
        if closed.contains(id) {
            continue;
        }
        tracing::warn!("The object {id} did not come into the editor; its file is as it was");
    }
    let regions = level_files::regions_of(&level, size, &placeless);

    let mut files = lock(open);
    // Another level may be open by now, or this one from somewhere else.
    let is_same = |files: &&mut Files| Arc::ptr_eq(&files.on_disk.level, &on_disk.level);
    let Some(files) = files.as_mut().filter(is_same) else {
        return Ok(());
    };
    if let Some(split) = elsewhere {
        files.on_disk = OnDisk::new(path, split);
    }
    // What has no place any more is in none.
    for id in here.iter().chain(&deleted) {
        files.regions.remove(id);
    }
    files.regions.extend(regions);
    here.retain(|id| !closed.contains(id));
    // What came in meanwhile is in the world too.
    here.extend(files.came_in.difference(&came_in).cloned());
    files.came_in = here;
    files.revision = next_revision();
    Ok(())
}

/// Run `then` as if a save was writing the files of the level.
#[cfg(test)]
pub(super) fn while_it_is_written<T>(open: &Handle, then: impl FnOnce() -> T) -> T {
    let on_disk = lock(open).as_ref().unwrap().on_disk.clone();
    let _written = on_disk.level();
    then()
}

/// The header of a split level as a level without objects, so that what a save
/// keeps of the old file is found in it. Any other text as it is.
pub(super) fn header_as_level(text: String) -> String {
    // A header is small: no need to look into a large level.
    if text.len() > 1 << 20 {
        return text;
    }
    let Ok(mut header) = serde_json::from_str::<Value>(&text) else {
        return text;
    };
    if level_files::is_split(&header) {
        header["objects"] = Value::Array(Vec::new());
        return header.to_string();
    }
    text
}
