//! Regions of a shown sublevel. A sublevel whose own level is split into
//! regions can be shown in part: the editor chooses which regions of each
//! display stay closed, and only the files of the others are read. A region is
//! of the sublevel's own ground, so it turns and moves with the object that
//! shows it.
//!
//! What is chosen goes for the editor only. A game, and Play in the editor, have
//! the whole sublevel.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use level_files::{ClosedRegions, ReadInPart, Region, RegionSize};
use pulsar_scene_model::level_instances::{mark_member, LevelInstanceMember};
use pulsar_scene_model::world_ext::SceneWorldExt;
use pulsar_scene_model::Name;
use pulsar_scenedb::{Entity, World};
use serde::{Deserialize, Serialize};

use super::{member_prefix, normalized, resolve, GamePaced, LevelInstanceState};
use crate::scene::runtime_level::{PreparedLevelFile, RuntimeLevel};

/// The regions of one display that are left closed, and the level they are of:
/// a display that names another level since shows it whole.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    pub level: String,
    #[serde(flatten)]
    pub closed: ClosedRegions,
}

/// What is chosen for the displays of one world, by the id of the object that
/// shows each.
#[derive(Default)]
struct Chosen(Mutex<BTreeMap<String, Choice>>);

impl Chosen {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, Choice>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Whether the editor plays the world now.
#[derive(Default)]
struct Playing(AtomicBool);

/// What a display shows of a split level. Runtime only; never saved.
#[derive(Clone, Debug)]
pub struct ShownRegions {
    pub size: RegionSize,
    pub closed: BTreeSet<Region>,
    /// The region of every object of the level that is in one, by its id in the
    /// level's file.
    of: Arc<HashMap<String, Region>>,
}

/// One region of a display, for a map of them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayRegion {
    pub region: Region,
    /// The corner with the lowest x and z, in metres of the sublevel's own
    /// ground.
    pub corner: [f64; 2],
    pub objects: usize,
    pub is_open: bool,
}

/// The regions of one display.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayRegions {
    /// The id of the object that shows the level.
    pub owner: String,
    pub name: String,
    pub level: String,
    pub size: RegionSize,
    pub regions: Vec<DisplayRegion>,
}

/// Leave `closed` of the display on the object `owner`, which shows `level`,
/// closed; `None`: show it whole. The next sync brings in and takes out.
pub fn choose_closed(world: &World, owner: &str, level: &str, closed: Option<ClosedRegions>) {
    let chosen = world.extension::<Chosen>();
    let mut chosen = chosen.lock();
    match closed.filter(|closed| !closed.regions.is_empty()) {
        Some(closed) => {
            let level = normalized(level);
            chosen.insert(owner.to_owned(), Choice { level, closed });
        }
        None => {
            chosen.remove(owner);
        }
    }
}

/// What is chosen for the displays of `world`.
pub fn choices(world: &World) -> BTreeMap<String, Choice> {
    world.extension::<Chosen>().lock().clone()
}

/// Choose for all displays of `world` at once, as a level is opened.
pub fn set_choices(world: &World, choices: BTreeMap<String, Choice>) {
    *world.extension::<Chosen>().lock() = choices;
}

/// The editor plays `world` (`true`), which has every region, or no longer does.
pub fn set_playing(world: &World, playing: bool) {
    let flag = world.extension::<Playing>();
    flag.0.store(playing, Ordering::Relaxed);
}

fn shows_whole(world: &World) -> bool {
    let is_set = |flag: &AtomicBool| flag.load(Ordering::Relaxed);
    is_set(&world.extension::<Playing>().0) || is_set(&world.extension::<GamePaced>().0)
}

fn chosen_for(world: &World, owner: Entity, level: &str) -> Option<ClosedRegions> {
    if shows_whole(world) {
        return None;
    }
    let id = world.stable_id_of(owner)?;
    let chosen = world.extension::<Chosen>();
    let chosen = chosen.lock();
    let choice = chosen.get(id)?;
    (choice.level == normalized(level)).then(|| choice.closed.clone())
}

/// What the display on `owner` shows of `level`, when it is shown in regions.
fn shown_of<'a>(world: &'a World, owner: Entity, level: &str) -> Option<&'a ShownRegions> {
    let state = world.get::<LevelInstanceState>(owner)?;
    (state.loaded && state.level == level).then(|| world.get::<ShownRegions>(owner))?
}

/// The regions that are closed in what is shown and are to stay closed.
fn wanted(world: &World, owner: Entity, level: &str, size: RegionSize) -> BTreeSet<Region> {
    let chosen = chosen_for(world, owner, level).filter(|chosen| chosen.size == size);
    chosen.map_or_else(BTreeSet::new, |chosen| chosen.regions)
}

/// What a display that is shown in regions has to take out and bring in.
pub(super) struct Change {
    pub closing: BTreeSet<Region>,
    pub opening: BTreeSet<Region>,
}

/// `None` when the display on `owner` is not shown in regions, or not `level`.
pub(super) fn change(world: &World, owner: Entity, level: &str) -> Option<Change> {
    let shown = shown_of(world, owner, level)?;
    let wanted = wanted(world, owner, level, shown.size);
    Some(Change {
        closing: wanted.difference(&shown.closed).copied().collect(),
        opening: shown.closed.difference(&wanted).copied().collect(),
    })
}

/// The displays whose regions are not as they are chosen.
pub(super) fn out_of_date(world: &World) -> Vec<Entity> {
    let shown = world.query::<&ShownRegions>().map(|(owner, _)| owner);
    let differs = |owner: &Entity| {
        let level = world.get::<LevelInstanceState>(*owner).map(|it| &it.level);
        level
            .and_then(|level| change(world, *owner, level))
            .is_some_and(|it| !it.closing.is_empty() || !it.opening.is_empty())
    };
    shown.filter(differs).collect()
}

/// A part of a level file that a display waits for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Request {
    pub path: PathBuf,
    pub part: Part,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Part {
    /// What a display that shows nothing yet brings in: all but these regions.
    Shown(Option<ClosedRegions>),
    /// What opens: only these regions.
    Only(RegionSize, BTreeSet<Region>),
}

/// What the display on `owner` has to read to show `level`. `None` when it needs
/// no file: it only takes regions out, or there is no project.
pub(super) fn request(world: &World, owner: Entity, level: &str) -> Option<Request> {
    let part = match change(world, owner, level) {
        Some(change) if change.opening.is_empty() => return None,
        Some(change) => Part::Only(shown_of(world, owner, level)?.size, change.opening),
        None => Part::Shown(chosen_for(world, owner, level)),
    };
    let path = resolve(level)?;
    Some(Request { path, part })
}

/// A level, or a part of one, read and ready to come in.
pub(super) struct Fetch {
    pub level: PreparedLevelFile,
    /// Of a split level: the size of its regions, what was left out, and where
    /// every object is.
    regions: Option<(RegionSize, BTreeSet<Region>, Arc<HashMap<String, Region>>)>,
}

impl Fetch {
    /// What a display that brought this in keeps of it.
    pub(super) fn shown(&self) -> Option<ShownRegions> {
        let (size, closed, of) = self.regions.as_ref()?;
        Some(ShownRegions {
            size: *size,
            closed: closed.clone(),
            of: Arc::clone(of),
        })
    }
}

/// Read what `request` asks for. **Blocking**: for a worker, or a caller that
/// waits for files anyway.
pub(super) fn read(request: &Request) -> Result<Fetch, String> {
    let path = &request.path;
    let in_part = match &request.part {
        Part::Shown(chosen) => read_shown(path, chosen.as_ref())?,
        Part::Only(size, regions) => {
            let cache = heads_cache(path);
            let read = level_files::read_only(path, *size, regions, cache.as_deref());
            let read = read.map_err(|error| error.to_string())?;
            let read = read.ok_or("its regions cannot be read one by one")?;
            Some((*size, BTreeSet::new(), read))
        }
    };
    let Some((size, closed, read)) = in_part else {
        let level = RuntimeLevel::prepare_for_project(path).map_err(|error| error.to_string())?;
        return Ok(Fetch {
            level,
            regions: None,
        });
    };
    let registry = crate::scene::runtime_level::project_class_registry();
    let level = RuntimeLevel::prepare_value(read.level, path, &registry)
        .map_err(|error| error.to_string())?;
    let of = Arc::new(read.regions);
    Ok(Fetch {
        level,
        regions: Some((size, closed, of)),
    })
}

/// A split level without the regions of `chosen`. `None` when it has to be read
/// as a whole: it is in one file, or something is wrong with its files.
fn read_shown(
    path: &Path,
    chosen: Option<&ClosedRegions>,
) -> Result<Option<(RegionSize, BTreeSet<Region>, ReadInPart)>, String> {
    // What cannot be read here is reported by the read of the whole level.
    let Ok(Some(size)) = level_files::region_size(path) else {
        return Ok(None);
    };
    let chosen = chosen.filter(|chosen| chosen.size == size);
    let closed = chosen.map_or_else(|| ClosedRegions::none(size), Clone::clone);
    let cache = heads_cache(path);
    let read = level_files::read_in_part(path, &closed, cache.as_deref());
    let read = read.map_err(|error| error.to_string())?;
    Ok(read.map(|read| (size, closed.regions, read)))
}

fn heads_cache(level: &Path) -> Option<PathBuf> {
    let project = engine_state::get_project_path()?;
    level_files::heads_cache(Path::new(&project), level)
}

/// The id of `entity` in the file of the level that the display on `owner` shows.
fn id_in_file<'a>(world: &'a World, entity: Entity, prefix: &str) -> Option<&'a str> {
    world.stable_id_of(entity)?.strip_prefix(prefix)
}

/// Take the objects of `regions` out of what the display on `owner` shows.
pub(super) fn close(world: &mut World, owner: Entity, regions: &BTreeSet<Region>) {
    let Some(mut shown) = world.get::<ShownRegions>(owner).cloned() else {
        return;
    };
    let Some(prefix) = world.stable_id_of(owner).map(member_prefix) else {
        return;
    };
    // An object is in the region of its topmost parent, so whole trees go.
    let gone: Vec<Entity> = world
        .children_of(Some(owner))
        .into_iter()
        .filter(|&child| world.get::<LevelInstanceMember>(child).is_some())
        .filter(|&child| {
            id_in_file(world, child, &prefix)
                .and_then(|id| shown.of.get(id))
                .is_some_and(|region| regions.contains(region))
        })
        .collect();
    for object in gone {
        world.despawn_tree(object);
    }
    shown.closed.extend(regions);
    world.insert(owner, shown);
}

/// Put the objects of `regions`, read as `fetch`, into what the display on
/// `owner` shows. What is there already stays as it is.
pub(super) fn open(
    world: &mut World,
    owner: Entity,
    regions: &BTreeSet<Region>,
    fetch: &Fetch,
) -> Result<(), String> {
    let Some(mut shown) = world.get::<ShownRegions>(owner).cloned() else {
        return Ok(());
    };
    let Some(prefix) = world.stable_id_of(owner).map(member_prefix) else {
        return Ok(());
    };
    // An object that another program moved here from an open region is in the
    // world already.
    let here: HashSet<&str> = shown
        .of
        .keys()
        .filter(|id| world.entity_for(&format!("{prefix}{id}")).is_some())
        .map(String::as_str)
        .collect();
    let level = fetch.level.without(&here);
    let spawned = RuntimeLevel::apply_prepared_under(&level, world, owner, &prefix)
        .map_err(|error| error.to_string())?;
    for entity in spawned {
        mark_member(world, owner, entity);
    }
    if let Some((_, _, of)) = &fetch.regions {
        shown.of = Arc::clone(of);
    }
    shown.closed.retain(|region| !regions.contains(region));
    world.insert(owner, shown);
    Ok(())
}

/// Regions that a display has to open: what [`openings`] gives, for who reads
/// them away from the world's lock.
pub struct Opening {
    owner: Entity,
    level: String,
    request: Request,
}

/// What an [`Opening`] read.
pub struct Opened(Fetch);

impl Opening {
    /// **Blocking**: for a worker, and with no lock on the world.
    pub fn read(&self) -> Result<Opened, String> {
        read(&self.request).map(Opened)
    }

    /// Bring `opened` in, unless the display shows something else by now. The
    /// caller brings the spaces up to date (`frames::sync_spaces`).
    pub fn apply(&self, world: &mut World, opened: &Opened) -> Result<(), String> {
        if !world.is_alive(self.owner) {
            return Ok(());
        }
        let now = request(world, self.owner, &self.level);
        if now.as_ref() != Some(&self.request) {
            return Ok(());
        }
        let Part::Only(_, regions) = &self.request.part else {
            return Ok(());
        };
        open(world, self.owner, regions, &opened.0)
    }
}

/// The regions that are closed in what displays show and are not to stay so.
pub fn openings(world: &World) -> Vec<Opening> {
    let shown = world.query::<&ShownRegions>().map(|(owner, _)| owner);
    let opening = |owner: Entity| {
        let level = world.get::<LevelInstanceState>(owner)?.level.clone();
        let request = request(world, owner, &level)?;
        matches!(request.part, Part::Only(..)).then_some(Opening {
            owner,
            level,
            request,
        })
    };
    shown.filter_map(opening).collect()
}

/// The regions of every display of `world` that shows a split level, but not of
/// those in a shown level. It looks at every object they have: not for a frame.
pub fn displays_in_regions(world: &World) -> Vec<DisplayRegions> {
    let mut all: Vec<DisplayRegions> = world
        .query::<&ShownRegions>()
        .filter(|(owner, _)| world.get::<LevelInstanceMember>(*owner).is_none())
        .filter_map(|(owner, shown)| {
            let state = world
                .get::<LevelInstanceState>(owner)
                .filter(|it| it.loaded)?;
            let mut counted: BTreeMap<Region, usize> = BTreeMap::new();
            for region in shown.of.values() {
                *counted.entry(*region).or_default() += 1;
            }
            let regions = counted.into_iter().map(|(region, objects)| DisplayRegion {
                region,
                corner: shown.size.corner(region),
                objects,
                is_open: !shown.closed.contains(&region),
            });
            Some(DisplayRegions {
                owner: world.stable_id_of(owner)?.to_owned(),
                name: world
                    .get::<Name>(owner)
                    .map_or_else(String::new, |it| it.0.clone()),
                level: state.level.clone(),
                size: shown.size,
                regions: regions.collect(),
            })
        })
        .collect();
    all.sort_by(|a, b| (&a.name, &a.owner).cmp(&(&b.name, &b.owner)));
    all
}
