//! Showing level instances: what `SubLevelDisplayComponent` does.
//!
//! The component names a level file. [`sync_level_instances`] makes the world
//! match: for each object with an enabled display it instantiates that file's
//! objects under the object (`RuntimeLevel::load_under`), as generated children
//! (`LevelInstanceMember`): rebuilt from the file, never saved with the level
//! that shows them. The object becomes a rigid frame (a [`SpaceDefiner`]
//! registered here), so moving it moves the whole sublevel with one matrix.
//!
//! The same file may be shown by any number of objects; each gets its own copy
//! of the objects (ids prefixed by the object's id). A file that contains a
//! display of itself, directly or through others, is refused rather than
//! expanded forever.
//!
//! Run it whenever displays may have changed: after a load, after an edit (the
//! editor's command executor does), and from the game's tick. It is idempotent
//! and [`needs_level_instance_sync`] is a cheap read-only check.
//!
//! In a game, only the game's tick does it ([`set_game_paced`]): a sublevel
//! comes and goes between two ticks, never while a level is still loading, and
//! a saved game knows it from what play did.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use helio_component::components::SubLevelDisplayComponent;
use pulsar_scene_model::attachments::enabled_components;
use pulsar_scene_model::frames::{sync_spaces, SpaceDefiner};
use pulsar_scene_model::level_instances::{clear_members, mark_member, LevelInstanceMember};
use pulsar_scene_model::world_ext::SceneWorldExt;
use pulsar_scene_model::Parent;
use pulsar_scenedb::{Entity, World};

use crate::scene::runtime_level::{PreparedLevelFile, RuntimeLevel};

/// How deep displays may nest (a level that shows a level that shows a level ...).
const MAX_DEPTH: usize = 8;

/// What a display object has instantiated: the level it was built from, and
/// whether that worked (a failed load is not retried until the path changes).
/// Runtime only; never saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LevelInstanceState {
    pub level: String,
    pub loaded: bool,
}

/// The enabled displays: `(owner, level)`. An empty level shows nothing.
fn desired(world: &World) -> HashMap<Entity, String> {
    let mut found = HashMap::new();
    for (_, owner, display) in enabled_components::<SubLevelDisplayComponent>(world) {
        if display.enabled {
            found
                .entry(owner)
                .or_insert_with(|| display.level.trim().to_string());
        }
    }
    found
}

fn display_owners(world: &World) -> Vec<Entity> {
    desired(world).into_keys().collect()
}

inventory::submit! {
    SpaceDefiner {
        name: "sublevel display",
        entities: display_owners,
        is_normalized: None,
        normalize: None,
    }
}

/// The objects whose state differs from what their display asks for.
fn out_of_date(world: &World) -> Vec<Entity> {
    let want = desired(world);
    let mut stale = Vec::new();
    for (owner, level) in &want {
        let have = world.get::<LevelInstanceState>(*owner);
        let up_to_date = match (level.is_empty(), have) {
            (true, None) => true,
            (true, Some(_)) => false,
            (false, Some(state)) => state.level == *level,
            (false, None) => false,
        };
        if !up_to_date {
            stale.push(*owner);
        }
    }
    // A display that was removed or disabled leaves its contents behind.
    for (owner, _) in world.query::<&LevelInstanceState>() {
        if !want.contains_key(&owner) {
            stale.push(owner);
        }
    }
    stale.sort_by_key(|entity| entity.bits());
    stale.dedup();
    stale
}

/// A level file a display needs, on its way from the disk. The reading,
/// parsing, migration and class scan happen on a worker thread; the world is
/// touched only to apply the result.
enum Slot {
    Pending,
    Ready(Arc<PreparedLevelFile>),
    Failed(String),
}

type Fetched = Result<Arc<PreparedLevelFile>, String>;

/// The files on their way for one world's displays (its extension, so they go
/// with it). A file no display wants any more is dropped by the next sync
/// ([`unwanted`]): kept, it would hold a whole level and show an old
/// version of the file to whoever asked for it next.
#[derive(Default)]
struct OnTheWay(Mutex<HashMap<PathBuf, Slot>>);

impl OnTheWay {
    fn slots(&self) -> MutexGuard<'_, HashMap<PathBuf, Slot>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A worker's result, unless nobody waits for it any more.
    fn arrived(&self, path: &Path, slot: Slot) {
        if let Some(waiting) = self.slots().get_mut(path) {
            *waiting = slot;
        }
    }
}

/// Whether the display of `level` has nothing to do yet because its file is
/// still being prepared.
fn is_waiting(world: &World, level: &str) -> bool {
    resolve(level).is_some_and(|path| {
        matches!(
            world.extension::<OnTheWay>().slots().get(&path),
            Some(Slot::Pending)
        )
    })
}

/// The files on their way that none of the `stale` displays waits for: the
/// display went, or names another level now.
fn unwanted(world: &World, want: &HashMap<Entity, String>, stale: &[Entity]) -> Vec<PathBuf> {
    let on_the_way = world.extension::<OnTheWay>();
    let slots = on_the_way.slots();
    if slots.is_empty() {
        return Vec::new();
    }
    let wanted: HashSet<PathBuf> = stale
        .iter()
        .filter_map(|owner| resolve(want.get(owner)?))
        .collect();
    slots
        .keys()
        .filter(|path| !wanted.contains(*path))
        .cloned()
        .collect()
}

/// Start preparing `path` on a worker (once: the slot is already `Pending`).
fn start_prepare(on_the_way: &Arc<OnTheWay>, path: PathBuf) {
    let worker_path = path.clone();
    let asked = Arc::downgrade(on_the_way);
    let spawned = editor_task_queue::spawn_thread(
        editor_task_queue::ThreadSpec::new("sublevel-prepare", editor_task_queue::ThreadRole::Io)
            .owner("engine_backend"),
        move || {
            let slot = match RuntimeLevel::prepare_for_project(&worker_path) {
                Ok(prepared) => Slot::Ready(Arc::new(prepared)),
                Err(error) => Slot::Failed(error.to_string()),
            };
            if let Some(on_the_way) = asked.upgrade() {
                on_the_way.arrived(&worker_path, slot);
            }
        },
    );
    if let Err(error) = spawned {
        on_the_way.arrived(
            &path,
            Slot::Failed(format!("no thread to load it: {error}")),
        );
    }
}

/// How a sync gets the level files: on the spot (`Blocking`: loads, tools,
/// tests), or from a worker that it asks and then moves on from (`Deferred`:
/// every frame thread and the UI).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Blocking,
    Deferred,
}

/// The prepared level at `path`, or `None` while a worker still has it (the
/// display keeps what it shows and is looked at again next sync).
fn fetch(
    world: &World,
    path: &Path,
    mode: Mode,
    taken: &mut HashMap<PathBuf, Fetched>,
) -> Option<Fetched> {
    if let Some(done) = taken.get(path) {
        return Some(done.clone());
    }
    let result: Fetched = match mode {
        Mode::Blocking => RuntimeLevel::prepare_for_project(path)
            .map(Arc::new)
            .map_err(|error| error.to_string()),
        Mode::Deferred => {
            let on_the_way = world.extension::<OnTheWay>();
            let mut slots = on_the_way.slots();
            match slots.remove(path) {
                Some(Slot::Ready(prepared)) => Ok(prepared),
                Some(Slot::Failed(error)) => Err(error),
                Some(Slot::Pending) => {
                    slots.insert(path.to_path_buf(), Slot::Pending);
                    return None;
                }
                None => {
                    slots.insert(path.to_path_buf(), Slot::Pending);
                    drop(slots);
                    start_prepare(&on_the_way, path.to_path_buf());
                    return None;
                }
            }
        }
    };
    taken.insert(path.to_path_buf(), result.clone());
    Some(result)
}

/// Whether a sync has anything to do. Read-only and cheap. A display whose
/// level file is still being prepared does not count: there is nothing to apply
/// until it arrives, and this is polled every frame.
pub fn needs_level_instance_sync(world: &World) -> bool {
    let want = desired(world);
    let stale = out_of_date(world);
    stale.iter().any(|owner| {
        want.get(owner)
            .filter(|level| !level.is_empty())
            .is_none_or(|level| !is_waiting(world, level))
    }) || !unwanted(world, &want, &stale).is_empty()
}

/// Whether a running game says when displays bring their levels in.
#[derive(Default)]
struct GamePaced(AtomicBool);

/// A game runs in `world` and syncs its displays itself (`true`), or no longer
/// does.
pub fn set_game_paced(world: &World, paced: bool) {
    world
        .extension::<GamePaced>()
        .0
        .store(paced, Ordering::Relaxed);
}

/// Whether a renderer that draws `world` has to sync its displays: there is
/// something to do ([`needs_level_instance_sync`]) and no game that does it.
pub fn renderer_must_sync(world: &World) -> bool {
    needs_level_instance_sync(world) && !world.extension::<GamePaced>().0.load(Ordering::Relaxed)
}

/// The path of a level file named by a display: project-relative, or absolute.
pub fn resolve(level: &str) -> Option<PathBuf> {
    let path = Path::new(level);
    if path.is_absolute() {
        return Some(path.to_path_buf());
    }
    engine_state::get_project_path().map(|root| Path::new(&root).join(path))
}

/// A level path as comparable text: one separator, no leading `./`.
fn normalized(level: &str) -> String {
    let slashed = level.trim().replace('\\', "/");
    slashed.strip_prefix("./").unwrap_or(&slashed).to_string()
}

/// Why a display cannot show its level (other than the file failing to load).
fn refused(world: &World, owner: Entity, level: &str) -> Option<&'static str> {
    let mut depth = 0;
    let mut at = world.get::<Parent>(owner).map(|p| p.0);
    while let Some(ancestor) = at {
        if let Some(state) = world.get::<LevelInstanceState>(ancestor) {
            if normalized(&state.level) == normalized(level) {
                return Some("it would show itself");
            }
            depth += 1;
        }
        at = world.get::<Parent>(ancestor).map(|p| p.0);
    }
    (depth >= MAX_DEPTH).then_some("levels are nested too deeply")
}

/// One pass: rebuild every display that is out of date. Returns whether
/// anything changed.
fn pass(world: &mut World, mode: Mode, taken: &mut HashMap<PathBuf, Fetched>) -> bool {
    let want = desired(world);
    let stale = out_of_date(world);
    let gone = unwanted(world, &want, &stale);
    if !gone.is_empty() {
        let on_the_way = world.extension::<OnTheWay>();
        let mut slots = on_the_way.slots();
        for path in gone {
            slots.remove(&path);
        }
    }
    let mut changed = false;
    for owner in stale {
        let Some(level) = want.get(&owner).filter(|level| !level.is_empty()) else {
            // Removed, disabled or emptied: its contents go.
            clear_members(world, owner);
            world.remove::<LevelInstanceState>(owner);
            changed = true;
            continue;
        };
        let refusal = refused(world, owner, level);
        let path = if refusal.is_none() {
            resolve(level)
        } else {
            None
        };
        // The level file, from a worker in deferred mode. While it is not
        // there, the display keeps what it shows and is visited again.
        let fetched = match &path {
            Some(path) => match fetch(world, path, mode, taken) {
                Some(fetched) => Some(fetched),
                None => continue,
            },
            None => None,
        };
        clear_members(world, owner);
        world.remove::<LevelInstanceState>(owner);
        changed = true;
        let state = |loaded| LevelInstanceState {
            level: level.clone(),
            loaded,
        };
        if let Some(reason) = refusal {
            tracing::warn!(level = %level, "sublevel display refused: {reason}");
            world.insert(owner, state(false));
            continue;
        }
        let Some(fetched) = fetched else {
            tracing::warn!(level = %level, "sublevel display: no project is open to resolve the path");
            world.insert(owner, state(false));
            continue;
        };
        match fetched {
            Ok(prepared) => show(world, owner, level, &prepared),
            Err(error) => {
                tracing::warn!(level = %level, "sublevel display could not load its level: {error}");
                world.insert(owner, state(false));
            }
        }
    }
    changed
}

/// What precedes the ids of the objects the display on `owner` shows.
pub fn member_prefix(owner: &str) -> String {
    format!("{owner}/")
}

/// Bring `prepared`, the file of `level`, in under `owner`, whose display shows
/// nothing yet. A sync with nothing else to show then leaves it as it is. The
/// caller brings the spaces up to date (`frames::sync_spaces`).
pub fn show(world: &mut World, owner: Entity, level: &str, prepared: &PreparedLevelFile) {
    let prefix = member_prefix(world.stable_id_of(owner).unwrap_or("instance"));
    let applied = RuntimeLevel::apply_prepared_under(prepared, world, owner, &prefix);
    let loaded = applied.is_ok();
    match applied {
        Ok(spawned) => {
            for entity in spawned {
                mark_member(world, owner, entity);
            }
        }
        Err(error) => {
            tracing::warn!(level = %level, "sublevel display could not load its level: {error}");
        }
    }
    world.insert(
        owner,
        LevelInstanceState {
            level: level.to_owned(),
            loaded,
        },
    );
}

/// Whether `object` belongs to a level shown from its file, whose objects a
/// load brings back under the same ids; not to one made in memory, or in one.
pub fn is_from_file(world: &World, object: Entity) -> bool {
    let root_of = |object| world.get::<LevelInstanceMember>(object).map(|m| m.root);
    let Some(mut root) = root_of(object) else {
        return false;
    };
    loop {
        let shown = world
            .get::<LevelInstanceState>(root)
            .is_some_and(|state| state.loaded);
        if !shown {
            return false;
        }
        match root_of(root) {
            Some(outer) => root = outer,
            None => return true,
        }
    }
}

/// The levels displays show now: each display's object id, and its level.
pub fn shown(world: &World) -> Vec<(String, String)> {
    world
        .query::<&LevelInstanceState>()
        .filter(|(_, state)| state.loaded)
        .filter(|(owner, _)| {
            world.get::<LevelInstanceMember>(*owner).is_none() || is_from_file(world, *owner)
        })
        .filter_map(|(owner, state)| {
            Some((world.stable_id_of(owner)?.to_owned(), state.level.clone()))
        })
        .collect()
}

static APPLIED: AtomicU64 = AtomicU64::new(0);

/// How many syncs changed a world's displayed levels, ever. A level that comes
/// from a worker lands during some frame's sync, not in the call that asked
/// for it, so a view of the hierarchy compares this to know it must refresh.
pub fn applied_generation() -> u64 {
    APPLIED.load(Ordering::Relaxed)
}

fn sync(world: &mut World, mode: Mode) -> bool {
    let changed = sync_passes(world, mode);
    if changed {
        APPLIED.fetch_add(1, Ordering::Relaxed);
    }
    changed
}

fn sync_passes(world: &mut World, mode: Mode) -> bool {
    let mut changed = false;
    let mut taken = HashMap::new();
    // A shown level may itself contain displays: follow them, to a bounded depth.
    for _ in 0..=MAX_DEPTH {
        if !pass(world, mode, &mut taken) {
            break;
        }
        changed = true;
        sync_spaces(world);
    }
    changed
}

/// Make every display show its level, reading the files on the spot.
/// **Blocking**: for loads that already wait, tools and tests. Returns whether
/// anything changed.
pub fn sync_level_instances(world: &mut World) -> bool {
    sync(world, Mode::Blocking)
}

/// Make every display show its level without ever waiting for a file: a level
/// that is not read yet is requested from a worker thread and applied by a
/// later call (the frame threads call this every frame while
/// [`needs_level_instance_sync`] says there is work). Returns whether
/// anything changed.
pub fn sync_level_instances_deferred(world: &mut World) -> bool {
    sync(world, Mode::Deferred)
}

#[cfg(test)]
mod tests;
