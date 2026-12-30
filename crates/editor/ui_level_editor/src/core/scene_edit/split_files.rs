//! The files of a split level (`level_files`) that is open in the editor.
//!
//! What a save compares with is kept beside the world the level is open in.

mod read;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use engine_backend::scene::level_streaming::{heads, layers};
use engine_backend::scene::{SceneWorldExt as _, SiblingIndex, StableId};
use engine_fs::virtual_fs;
use level_files::{ClosedRegions, Region, SplitLevel, Stamps};
use pulsar_scene_model::world_ext::set_unique_ids;
use pulsar_scenedb::World;
use pulsar_solids::absent;
use serde_json::Value;

pub(crate) use self::read::comparison;
pub(super) use self::read::{changed_in, know_read, read_regions, ReadFrom};
use super::left_out::left_out;
use super::{LevelFile, ObjectId, ObjectType};

/// What a world keeps of its level: the files, when it is split. Its lock is
/// only held to take the [`Handle`] out or put another one in.
#[derive(Default)]
struct Open(Mutex<Option<Handle>>);

/// The files of one level, from when it opens until another one does. A save or
/// a read that began before that still has those of its own level.
pub type Handle = Arc<Mutex<Files>>;

/// The files on the disk. They have a lock of their own: a save holds it for as
/// long as it writes, and what the editor draws does not wait for that.
#[derive(Clone)]
pub(super) struct OnDisk {
    pub path: PathBuf,
    pub level: Arc<Mutex<SplitLevel>>,
    /// Only for who looks at what other programs changed ([`super::outside`]).
    pub stamps: Arc<Mutex<Stamps>>,
}

impl OnDisk {
    fn new(path: &Path, level: SplitLevel) -> Self {
        Self {
            path: path.to_owned(),
            level: Arc::new(Mutex::new(level)),
            stamps: Arc::default(),
        }
    }

    pub fn level(&self) -> MutexGuard<'_, SplitLevel> {
        self.level.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// [`Self::level`] for who reads many files: an undo may need the lock.
    fn copy(&self) -> SplitLevel {
        self.level().clone()
    }

    /// `level` with the objects `closed`, which are not open. Copies of a level
    /// are whole. `places`: where the objects are among their siblings, those
    /// that are not open too. With it, the closed objects that another program
    /// changed: the copy has them as they are in their files.
    fn whole(
        &self,
        mut level: Value,
        closed: &BTreeSet<ObjectId>,
        places: &Places,
    ) -> Result<(Value, HashSet<ObjectId>), String> {
        if closed.is_empty() {
            return Ok((level, HashSet::new()));
        }
        let failed = |error| format!("Failed to read the closed regions: {error:#}");
        let known = self.copy();
        let rest = known.read_some(&self.path, closed).map_err(failed)?;
        let changed = known.differ(&rest.files);
        let mut rest = rest.level;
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
        Ok((level, changed))
    }
}

/// What the editor knows of the files of a level that is open ([`Handle`]).
pub struct Files {
    pub(super) on_disk: OnDisk,
    /// Objects of the files that are or were in the world: the level or a region
    /// brought them, a save wrote or tried to write them, or a change in the
    /// files was followed; and those that were deleted before a hand-over. One of
    /// these that is not there any more was deleted.
    pub(super) came_in: HashSet<ObjectId>,
    /// The region of every object the files have, but for those that are in
    /// none.
    pub(super) regions: HashMap<ObjectId, Region>,
    /// Its size is from when the level opened: a change of the setting is for
    /// the next time.
    pub(super) closed: ClosedRegions,
    /// What the Hierarchy shows of objects that are not open.
    pub(super) closed_objects: BTreeMap<ObjectId, ClosedObject>,
    /// Another one after each save, each change of regions and each change in
    /// the files that was followed.
    pub(super) revision: u64,
    /// See [`closings`].
    closings: u64,
    /// How often a change in the files was followed: what was read of a closed
    /// region before the last time may be older than what is known of its files.
    pub(super) followed: u64,
    /// Closed objects that another program had changed when a Save As took them
    /// over. The undo history does not know of it yet.
    unheard: HashSet<ObjectId>,
}

/// A number no other call gave.
pub(super) fn next_revision() -> u64 {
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
    /// As in its file.
    pub name: String,
    /// What the Hierarchy picks its icon by.
    pub object_type: ObjectType,
    /// The object it is under, which is closed too; `None` at the top.
    pub parent: Option<ObjectId>,
    /// The one that has to open for it.
    pub region: Region,
    /// Its [`SiblingIndex`], which it has again when it opens.
    pub place: u64,
    /// The streaming layer it is in.
    pub layer: Option<String>,
}

/// A region with something in it, as the Regions tab shows it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RegionInfo {
    /// Which one it is.
    pub region: Region,
    /// Its corner with the lowest x and z, in metres.
    pub corner: [f64; 2],
    /// How many objects it has in the files.
    pub objects: usize,
    /// Whether its objects are in the world.
    pub is_open: bool,
}

/// The level in `path` and its files; `None` for a level in one file.
pub(super) fn open(path: &Path) -> Result<Option<(Value, SplitLevel)>, String> {
    let read = level_files::read(path).map_err(|e| format!("Failed to read the level: {e:#}"))?;
    let Some(split) = read.split else {
        return Ok(None);
    };
    for problem in &read.problems {
        tracing::error!(level = %path.display(), "{problem}");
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
    let files = level.map(|level| {
        Arc::new(Mutex::new(Files {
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
            closings: 0,
            followed: 0,
            unheard: HashSet::new(),
        }))
    });
    let open = world.extension::<Open>();
    *open.0.lock().unwrap_or_else(PoisonError::into_inner) = files;
}

/// The objects of the files that were deleted from `world` and that no save has
/// deleted yet. An object that did not come in is none of them.
pub(crate) fn deleted(world: &World) -> Vec<ObjectId> {
    let Some(files) = files_of(world) else {
        return Vec::new();
    };
    let files = lock(&files);
    let gone = files.came_in.iter();
    let gone = gone.filter(|id| world.entity_for(id).is_none());
    gone.cloned().collect()
}

/// The objects `ids` are not in `world` because the editor before this one
/// [`deleted`] them.
pub(super) fn were_deleted(world: &World, ids: &[ObjectId]) {
    if let Some(files) = files_of(world) {
        lock(&files).came_in.extend(ids.iter().cloned());
    }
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
    let files = open.0.lock().unwrap_or_else(PoisonError::into_inner);
    files.clone()
}

pub(super) fn lock(files: &Handle) -> MutexGuard<'_, Files> {
    files.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The regions of the level that is open in `world`, in order; none when it is
/// in one file.
pub fn regions(world: &World) -> Vec<RegionInfo> {
    let Some(files) = files_of(world) else {
        return Vec::new();
    };
    let files = lock(&files);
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
    files_of(world).map_or(0, |files| lock(&files).revision)
}

/// The objects that are not open.
pub fn closed_objects(world: &World) -> BTreeMap<ObjectId, ClosedObject> {
    files_of(world).map_or_else(BTreeMap::new, |files| lock(&files).closed_objects.clone())
}

/// The streaming layers that the level's objects name, those that are not open
/// too. It looks at every object: for a menu that opens, not a frame.
pub fn layers_of(world: &World) -> BTreeSet<String> {
    let mut layers = layers::named_by_objects(world);
    if let Some(files) = files_of(world) {
        let files = lock(&files);
        let closed = files.closed_objects.values();
        layers.extend(closed.filter_map(|it| it.layer.clone()));
    }
    layers
}

/// The closed regions the objects `ids` are in: an edit of them has to open
/// these first.
pub fn closed_regions_of(world: &World, ids: &[ObjectId]) -> BTreeSet<Region> {
    let Some(files) = files_of(world) else {
        return BTreeSet::new();
    };
    let files = lock(&files);
    let of = ids.iter().filter(|id| !files.came_in.contains(*id));
    let of = of.filter_map(|id| files.regions.get(id).copied());
    of.filter(|region| files.closed.regions.contains(region))
        .collect()
}

/// The region the object `id` was in when the level was saved last. `None`: it
/// has no place, and is always open.
pub(super) fn region_of(world: &World, id: &str) -> Option<Region> {
    let files = files_of(world)?;
    let files = lock(&files);
    files.regions.get(id).copied()
}

/// Every closed region.
pub fn closed_regions(world: &World) -> BTreeSet<Region> {
    closed_with_size(world).map_or_else(BTreeSet::new, |closed| closed.regions)
}

/// [`closed_regions`] and the size they are of; `None` when the level is in one
/// file.
pub fn closed_with_size(world: &World) -> Option<ClosedRegions> {
    files_of(world).map(|files| closed_in(&files))
}

/// Every closed region of the level whose files these are, whether it is still
/// the open one or not, and the size of its regions. It needs no lock on the
/// world.
pub(crate) fn closed_in(files: &Handle) -> ClosedRegions {
    lock(files).closed.clone()
}

/// How often regions of this level were closed. What was read of its closed
/// regions before the last time may be older than their files: a region can have
/// been opened, edited, saved and closed since.
pub(crate) fn closings(files: &Handle) -> u64 {
    lock(files).closings
}

/// How often a change in the files `open` was followed ([`Files::followed`]).
pub(super) fn followed(open: &Handle) -> u64 {
    lock(open).followed
}

/// The objects `ids` of `regions` came into `world`.
pub(super) fn regions_opened(world: &World, regions: &BTreeSet<Region>, ids: &[ObjectId]) {
    let Some(files) = files_of(world) else {
        return;
    };
    let mut files = lock(&files);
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

/// `regions` are closed now, and the objects `gone` of the files are not in the
/// world any more.
pub(super) fn regions_closed(
    world: &World,
    regions: &BTreeSet<Region>,
    gone: BTreeMap<ObjectId, ClosedObject>,
) {
    let Some(files) = files_of(world) else {
        return;
    };
    let mut files = lock(&files);
    files.closed.regions.extend(regions);
    say_what_is_absent(world, &files.closed);
    for id in gone.keys() {
        files.came_in.remove(id);
    }
    files.closed_objects.extend(gone);
    files.revision = next_revision();
    files.closings += 1;
}

/// `level`, a copy of what is in the world, with the closed regions.
pub(super) fn with_closed_regions(
    open: &Handle,
    level: &LevelFile,
    mut places: Places,
) -> Result<Value, String> {
    let level = serde_json::to_value(level).map_err(|e| format!("Failed to serialize: {e}"))?;
    let (on_disk, closed) = {
        let files = lock(open);
        files.add_places(&mut places);
        (files.on_disk.clone(), files.not_here(&files.closed.regions))
    };
    on_disk.whole(level, &closed, &places).map(|it| it.0)
}

/// What a level that is saved as `path` replaces there: the files of a split one,
/// or none that are known. An error when there is one that cannot be read, or
/// objects of another level are where those of this one go.
fn replaced_at(path: &Path) -> Result<SplitLevel, String> {
    // Asked first: what is not there cannot be a level that is damaged.
    let is_there = virtual_fs::exists(path).unwrap_or(true);
    let there = match level_files::read(path) {
        Ok(read) => read.split,
        Err(error) if is_there && virtual_fs::is_dir(&level_files::objects_folder(path)) => {
            let name = path.display();
            return Err(format!(
                "{name} cannot be read, so it is not replaced: {error:#}"
            ));
        }
        // Nothing is there, or one file, which is replaced whole.
        Err(_) => None,
    };
    if there.is_none() {
        level_files::ensure_no_objects(path)
            .map_err(|error| format!("Failed to write the level: {error:#}"))?;
    }
    #[cfg(test)]
    if let Some(then) = BEFORE_SAVE_AS.take() {
        then();
    }
    Ok(there.unwrap_or_default())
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
        files.add_places(&mut places);
        (
            files.on_disk.clone(),
            files.came_in.clone(),
            files.not_here(&files.closed.regions),
            files.closed.size,
        )
    };
    let (mut elsewhere, mut unheard) = (None, HashSet::new());
    if on_disk.path != path {
        elsewhere = Some(replaced_at(path)?);
        (level, unheard) = on_disk.whole(level, &closed, &places)?;
        here.extend(closed.iter().cloned());
    }
    let mut deleted: HashSet<ObjectId> = match &elsewhere {
        // It replaces what is there.
        Some(there) => there.ids().map(str::to_owned).collect(),
        None => came_in.clone(),
    };
    deleted.retain(|id| !here.contains(id));
    let heads = heads(&level);
    let saved = match &mut elsewhere {
        Some(split) => split.save_in_order(path, &level, &deleted, &places, &heads),
        None => on_disk
            .level()
            .save_in_order(path, &level, &deleted, &places, &heads),
    };
    let saved = match saved {
        Ok(saved) => saved,
        Err(error) => {
            // The files may have some of these already. If they are taken back
            // before the next save, that one deletes them.
            if elsewhere.is_none() {
                lock(open).came_in.extend(here);
            }
            return Err(failed(&error));
        }
    };
    for id in &saved.missing {
        if closed.contains(id) {
            continue;
        }
        tracing::warn!("The object {id} did not come into the editor; its file is as it was");
    }
    let regions = level_files::regions_of(&level, size, &heads.placeless);

    let mut files = lock(open);
    // Another save may have put the level somewhere else by now.
    if !Arc::ptr_eq(&files.on_disk.level, &on_disk.level) {
        return left_out(&saved, &level);
    }
    if elsewhere.is_some() {
        // The editor stays at the level it has, so its files are those still.
        left_out(&saved, &level)?;
    }
    if let Some(split) = elsewhere {
        files.on_disk = OnDisk::new(path, split);
        files.unheard.extend(unheard);
    }
    // What has no place any more is in none.
    for id in here.iter().chain(&deleted) {
        files.regions.remove(id);
    }
    files.regions.extend(regions);
    here.retain(|id| !closed.contains(id));
    // What came in meanwhile is in the world too.
    here.extend(files.came_in.difference(&came_in).cloned());
    // Their deletion is still to be saved.
    let still_there = saved.conflicts.iter().filter(|id| deleted.contains(*id));
    here.extend(still_there.cloned());
    files.came_in = here;
    files.revision = next_revision();
    left_out(&saved, &level)
}

#[cfg(test)]
thread_local! {
    /// What another program does in the middle of this thread's next Save As:
    /// after it read the level it replaces and before it writes.
    pub(super) static BEFORE_SAVE_AS: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
}

/// Run `then` as if a save was writing the files of the level.
#[cfg(test)]
pub(super) fn while_it_is_written<T>(open: &Handle, then: impl FnOnce() -> T) -> T {
    let on_disk = lock(open).on_disk.clone();
    let _written = on_disk.level();
    then()
}

/// The header of a split level as a level without objects, so that what a save
/// keeps of the old file is found in it. Any other text as it is.
pub(super) fn header_as_level(text: String) -> String {
    if !level_files::is_split_text(&text) {
        return text;
    }
    let Ok(mut header) = serde_json::from_str::<Value>(&text) else {
        return text;
    };
    header["objects"] = Value::Array(Vec::new());
    header.to_string()
}
