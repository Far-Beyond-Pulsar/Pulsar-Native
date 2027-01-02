//! Loading and switching levels, the same for every host (windowed, headless,
//! Play-in-Editor).
//!
//! A level is asked for with [`TickLoop::request_level`] (scripts: the
//! `game::load_level` native). Each tick first advances the request:
//!
//! 1. **Prepare**, on a worker, while the level being played runs on: read,
//!    parse, migrate and validate the file, scan the classes, resolve the
//!    roles and the render pipeline. A failure here leaves the level being
//!    played exactly as it is and is reported.
//! 2. **Commit**, at the tick boundary: the old level ends completely
//!    ([`TickLoop::end_level`]): possession, the game mode, its roles and
//!    scripts, its components' `end_play`, its objects (their GPU rows and
//!    sublevels with them) and what plugins keep for a level
//!    (`LevelEndRegistration`: physics and its gravity, sounds). The game
//!    instance, its components, timers and variables, global scripts and
//!    native script actors go on. The new level's render pipeline is selected.
//! 3. **Hydrate**, [`HYDRATION_BUDGET`] a tick. Nothing of gameplay runs
//!    until the level is whole: no system, component or script ticks on a
//!    partial level. The renderer keeps drawing. Then the level's roles and
//!    world settings become the session's, and the next script phase starts
//!    its scripts and roles and tells the game instance (`on_level_loaded`).
//!
//! A host that draws can cover all of this with a loading screen
//! ([`TickLoop::set_loading_screen`], `loading`): then gameplay also waits for
//! the assets of the new level.
//!
//! A saved game ([`TickLoop::load_game`]) is such a request too: its level is
//! patched with the save on the worker, and between hydration and the start
//! of gameplay the saved values are written onto it, on the same budget
//! (`tick::saves`). So is a level the player left earlier in the session,
//! from memory (`tick::saves::left`).
//!
//! A level that streams (`engine_backend::scene::level_streaming`) hydrates what
//! always stays and then the cells around where it starts; from then on each
//! tick brings cells in and out ([`TickLoop::stream_level`]). The level the
//! editor has open does too when it is played, and so does one that has only
//! layers: it is taken out of the editor's
//! world and loaded from the snapshot of it
//! ([`TickLoop::take_out_streaming_level`]).
//!
//! A blocking loop ([`TickLoop::set_blocking_level_loads`], the headless
//! runner and tests) does all of it inside one tick, so a run is the same
//! whatever the machine.
//!
//! How others do it: another engine's `OpenLevel` ("hard travel") destroys the
//! `UWorld` and keeps the `UGameInstance`, loading behind a loading screen;
//! Unity's `SceneManager.LoadSceneAsync` loads on a worker and activates in
//! one frame, with `DontDestroyOnLoad` objects surviving.

use engine_backend::scene::frames;
use engine_backend::scene::lock::SceneLockExt as _;
use std::collections::HashSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use engine_backend::scene::level_streaming::squares::{bake::find_level, FarSquares};
use engine_backend::scene::level_streaming::{
    self as level_streaming, bodies, events, layers, missed, sources, LevelStreaming,
    StreamedCells, StreamingSettings,
};
use engine_backend::scene::{
    EditorCamera, LevelHydration, PreparedLevelFile, RuntimeLevel, SceneWorldExt,
};
use pulsar_content::ContentRoot;
use pulsar_scenedb::{Entity, World};
use pulsar_settings::project::Watch;
use pulsar_solids::absent;

use super::TickLoop;
use crate::game_control::LevelEvent;
use crate::save::format::SaveData;
use crate::save::restore::{patch_all_but, Restore};
use crate::save::sublevels::{self, Sublevel};
use crate::save::{SaveStore, SlotInfo};
use crate::zones::{Zone, ZoneMap};

mod loading;
mod pace;
mod stages;
mod streaming;

pub(super) use streaming::viewed_from;

/// What one tick spends hydrating a level, so the frame keeps drawing and
/// answering input while it arrives.
pub const HYDRATION_BUDGET: Duration = Duration::from_millis(4);

/// What one tick spends bringing cells of a streaming level in and out, while
/// the game runs. A guess: an eighth of a frame at 60 frames a second.
pub const STREAMING_BUDGET: Duration = Duration::from_millis(2);

/// A saved game, read.
type SavedWorld = (SlotInfo, SaveData);

/// What was asked for.
#[derive(Clone, Debug)]
enum Request {
    Level(String),
    /// The game saved in this slot of the game's own store, or of this one.
    SavedGame(String, Option<SaveStore>),
    /// The world this server kept, as the one before it left it.
    KeptWorld(Arc<SavedWorld>),
}

/// How a level was when it was last played, ready to be put onto it.
pub(super) struct SavedLevel {
    /// The saved game it comes from; `None`: the player left it earlier.
    pub(super) game: Option<SlotInfo>,
    pub(super) save: Arc<SaveData>,
    /// The sublevels it speaks of.
    sublevels: Vec<Sublevel>,
}

impl SavedLevel {
    fn new(game: Option<SlotInfo>, save: Arc<SaveData>) -> Self {
        Self {
            game,
            save,
            sublevels: Vec::new(),
        }
    }
}

/// What the prepare worker hands back.
struct Prepared {
    /// Content-relative.
    level: String,
    saved: Option<SavedLevel>,
    /// The other levels of the saved game.
    left: Vec<SaveData>,
    prepared: PreparedLevelFile,
    /// Of a world in zones: how the level is divided.
    part: super::zones::Part,
    cells: Option<StreamedCells>,
    /// The names of all layers of the level, also of those nothing in this
    /// zone is in.
    layers: Vec<String>,
    roles: pulsar_traits::WorldRoles,
    pipeline: Option<String>,
    /// [`TickLoop::level_hash`].
    hash: Option<u64>,
}

#[derive(Default)]
enum Stage {
    #[default]
    Idle,
    Preparing {
        request: Request,
        result: Receiver<Result<Prepared, String>>,
    },
    /// The level's components are being attached.
    Hydrating {
        incoming: Incoming,
        hydration: Box<LevelHydration>,
    },
    /// The saved values are being written onto the whole level.
    Restoring {
        incoming: Incoming,
        restore: Restore,
    },
    /// What always stays is in the world; the cells around the start follow.
    Surroundings { incoming: Incoming },
    /// The level is whole, behind the loading screen; its assets follow.
    Assets {
        incoming: Incoming,
        wait: loading::AssetWait,
    },
}

/// The level on its way into the world.
struct Incoming {
    /// Content-relative.
    level: String,
    roles: pulsar_traits::WorldRoles,
    editor_camera: Option<EditorCamera>,
    saved: Option<SavedLevel>,
    hash: Option<u64>,
}

/// The level requests of one tick loop; see the module doc.
#[derive(Default)]
pub(crate) struct LevelFlow {
    /// The latest level asked for and not started yet.
    requested: Option<Request>,
    stage: Stage,
    /// The level in the world, content-relative.
    current: Option<String>,
    /// [`TickLoop::level_hash`].
    hash: Option<u64>,
    /// Whether a level has been put into this world: only then is there an
    /// old level to end.
    active: bool,
    /// Levels read from another file than their own (Play-in-Editor: the
    /// open level is read from the snapshot of the unsaved editor world).
    sources: Vec<(String, PathBuf)>,
    /// The level the game starts with instead of the startup level
    /// (`TickLoop::start_from_level`).
    start: Option<String>,
    blocking: bool,
    last_error: Option<String>,
    /// The cells of the level in the world, when it streams.
    pub(super) streaming: Option<LevelStreaming>,
    /// What is shown and told of the level on its way.
    pub(super) loading: loading::Loading,
    /// Of the project's settings about it, which may change while it plays.
    streaming_settings: Option<Watch>,
    /// How fast the places it streams around move.
    paces: pace::Paces,
    /// Do as little as possible of a load in each tick.
    #[cfg(test)]
    is_slow: bool,
}

impl LevelFlow {
    /// Whether a level is in the world.
    pub(super) fn has_level(&self) -> bool {
        self.active
    }

    /// Whether a level that is played, or comes into the world already, makes
    /// way for another one.
    pub(super) fn is_before_another(&self) -> bool {
        let is_asked_for = self.requested.is_some();
        match self.stage {
            Stage::Idle => self.active && is_asked_for,
            Stage::Preparing { .. } => self.active,
            Stage::Hydrating { .. }
            | Stage::Restoring { .. }
            | Stage::Surroundings { .. }
            | Stage::Assets { .. } => is_asked_for,
        }
    }

    /// The level in the world, content-relative.
    pub(super) fn current_level(&self) -> Option<&str> {
        self.current.as_deref()
    }

    pub(super) fn is_blocking(&self) -> bool {
        self.blocking
    }

    /// The file `level` is read from when it is not its own.
    pub(super) fn source_of(&self, level: &str) -> Option<PathBuf> {
        self.sources
            .iter()
            .find(|(name, _)| same_level(name, level))
            .map(|(_, file)| file.clone())
    }
}

/// Whether two content-relative level paths name the same level.
pub(crate) fn same_level(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// `level` as a content-relative path: forward slashes, and a path inside the
/// content root made relative to it.
pub(crate) fn level_name(root: &Path, level: &str) -> Result<String, String> {
    let slashed = level.trim().replace('\\', "/");
    if slashed.is_empty() {
        return Err("no level was named".into());
    }
    let root = root.to_string_lossy().replace('\\', "/");
    let root = root.trim_end_matches('/');
    let inside = (!root.is_empty()
        && slashed.len() > root.len()
        && slashed.is_char_boundary(root.len())
        && same_level(&slashed[..root.len()], root)
        && slashed.as_bytes()[root.len()] == b'/')
        .then(|| slashed[root.len() + 1..].to_owned());
    let relative = inside.unwrap_or(slashed);
    pulsar_content::normalize_rel(&relative)
        .ok_or_else(|| format!("`{level}` is not a path inside the project"))
}

/// Read the level `name` as a load does, from `source` when it is given.
/// Returns the file it came from too.
pub(crate) fn read_level(
    content: &ContentRoot,
    name: &str,
    source: Option<PathBuf>,
) -> Result<PreparedLevelFile, String> {
    let path = match source {
        Some(path) => path,
        None => {
            if !content.exists(name) {
                return Err("there is no level file of that name".into());
            }
            content.path(name)
        }
    };
    open_file_index();
    let registry = pulsar_class::ClassRegistry::scan(content.root());
    RuntimeLevel::prepare(&path, &registry).map_err(|e| e.to_string())
}

/// The level as its package has it split, if it does: read without reading all
/// of it.
fn open_cooked(content: &ContentRoot, level: &str) -> Option<(PreparedLevelFile, StreamedCells)> {
    let path = content.path(level);
    if !engine_fs::virtual_fs::is_file(&level_streaming::cooked_path(&path)) {
        return None;
    }
    open_file_index();
    let registry = pulsar_class::ClassRegistry::scan(content.root());
    match level_streaming::open_cooked(&path, &registry) {
        Ok(Some((prepared, cells))) => {
            tracing::info!(
                cells = cells.len(),
                "The level was split when it was packaged"
            );
            Some((prepared, cells))
        }
        Ok(None) => None,
        Err(error) => {
            tracing::warn!("The cells of {level} cannot be used, so it is split again: {error}");
            None
        }
    }
}

/// What shows the far places of the level in `path`, as its package has it.
fn packaged_squares(path: &Path) -> Option<FarSquares> {
    FarSquares::open(path).unwrap_or_else(|error| {
        tracing::warn!(
            "The far places of {} are not shown: {error}",
            path.display()
        );
        None
    })
}

/// The project's file index is what components resolve an asset id through
/// while they hydrate on the tick thread. Its first open scans the project;
/// opened by a worker, the tick finds it ready.
fn open_file_index() {
    if let Some(project) = engine_state::get_project_path() {
        profiling::profile_scope!("level-prepare: project file index");
        let _ = engine_fs::open_project_file_index(Path::new(&project));
    }
}

/// How much of a level is taken.
#[derive(Clone)]
struct Shape {
    /// Only what this zone has.
    zone: Option<(Arc<ZoneMap>, Zone)>,
    /// A player's copy, which the server does not answer for, or a zone, which
    /// hands objects on to other servers: no script leaves the world.
    classes_stay: bool,
}

/// The slow, file-reading half of a switch. Runs on a worker. `left`: how the
/// player left the requested level.
fn prepare(
    content: &ContentRoot,
    request: &Request,
    left: Option<Arc<SaveData>>,
    sources: &[(String, PathBuf)],
    saves: Option<SaveStore>,
    shape: Shape,
) -> Result<Prepared, String> {
    profiling::profile_scope!("level-prepare");
    let root = content.root().to_path_buf();
    let mut others = Vec::new();
    let (level, mut saved) = match request {
        Request::Level(level) => (level.clone(), left.map(|save| SavedLevel::new(None, save))),
        Request::SavedGame(slot, store) => {
            let store = store
                .clone()
                .or(saves)
                .ok_or("the game has no place for saves")?;
            let (info, mut save) = store.read(slot).map_err(|e| e.to_string())?;
            others = std::mem::take(&mut save.left);
            let saved = SavedLevel::new(Some(info), Arc::new(save));
            (saved.save.level.clone(), Some(saved))
        }
        Request::KeptWorld(kept) => {
            let (info, mut save) = SavedWorld::clone(kept);
            others = std::mem::take(&mut save.left);
            (
                info.level.clone(),
                Some(SavedLevel::new(Some(info), Arc::new(save))),
            )
        }
    };
    let level = level_name(content.root(), &level)?;
    let source = sources
        .iter()
        .find(|(name, _)| same_level(name, &level))
        .map(|(_, file)| file.clone());
    // One read from another file is the editor's, which other games do not have.
    let hash = match source {
        Some(_) => None,
        None => content_hash(&content.path(&level)),
    };
    if let (None, None, None) = (&source, &saved, &shape.zone) {
        // The objects of classes in its cells would come and go.
        let is_usable = |cells: &StreamedCells| !(shape.classes_stay && cells.has_classes());
        let cooked = open_cooked(content, &level).filter(|(_, cells)| is_usable(cells));
        if let Some((mut prepared, mut cells)) = cooked {
            cells.show_far(packaged_squares(&content.path(&level)));
            prepared.read_classes();
            prepared.validate().map_err(|e| e.to_string())?;
            let settings = settings_alone(&prepared);
            return Ok(Prepared {
                roles: pulsar_traits::WorldRoles::for_level(&settings, &root),
                pipeline: crate::level_pipeline::level_pipeline_for(&root, Some(&settings)),
                level,
                saved: None,
                left: others,
                prepared,
                part: Default::default(),
                layers: cells.layers().to_vec(),
                cells: Some(cells),
                hash,
            });
        }
    }
    let started = Instant::now();
    let mut prepared = read_level(content, &level, source)?;
    let read_ms = started.elapsed().as_millis() as u64;
    // Here, not as the tick builds the instances. Before the sublevels take
    // a copy of the registry.
    prepared.read_classes();
    let assets_ms = started.elapsed().as_millis() as u64 - read_ms;
    if shape.classes_stay {
        prepared.keep_classes_loaded();
    }
    let layers = prepared.layers();
    let zone = shape.zone.as_ref();
    if saved.is_some() || zone.is_some() {
        // Both change the level's objects, and its cells are to stay the size
        // they have in a new game.
        prepared.settle_streaming_sizes();
    }
    let part = zone.map(|(map, me)| super::zones::take_part(&mut prepared, map, *me));
    let part = part.transpose().map_err(|e| e.to_string())?;
    let part = part.unwrap_or_default();
    let mut gone = HashSet::new();
    if let Some(saved) = &mut saved {
        saved.sublevels = sublevels::prepare(&saved.save, prepared.registry());
        let layered = prepared.objects_in_layers();
        gone = patch_all_but(&mut prepared, &saved.save, &layered);
    }
    prepared.validate().map_err(|e| e.to_string())?;
    let settings = settings_alone(&prepared);
    let roles = pulsar_traits::WorldRoles::for_level(&settings, &root);
    let pipeline = crate::level_pipeline::level_pipeline_for(&root, Some(&settings));
    // What the save knows about is there from the start, and leaves later like
    // anything play changed. What only this zone has stays: no other server
    // could say where it is. Its folders stay too, in every zone, for it to
    // come to. The scenery of a level is on
    // every server, and each has what is around its players.
    //
    // Limit: what is in a layer leaves with it, also under an object that one
    // zone has and that is no folder. What is out when that object goes to
    // another zone does not go with it and is lost there.
    let known = saved
        .as_ref()
        .map_or_else(HashSet::new, |saved| saved.save.strings());
    let kept = part.shared_out.iter().chain(part.folders.ids());
    let kept = kept.cloned().collect();
    let cells = prepared.split_for_save(&kept, &known).map(|cells| {
        let mut cells = cells.without(&gone);
        // No zone has all that a square shows.
        if zone.is_none() {
            let packaged = packaged_squares(&content.path(&level));
            let found = || find_level(&prepared, &cells, &root);
            let (squares, missing) = match packaged {
                Some(squares) => (Some(squares), None),
                None => found().map_or((None, None), |(squares, missing)| (Some(squares), missing)),
            };
            cells.show_far(squares);
            cells.make_far(missing);
        }
        keep_cells_on_disk(cells, content)
    });
    if !gone.is_empty() {
        // Those that are in no cell never come back.
        prepared.patch_objects(&|object| gone.contains(&object.id), Vec::new());
    }
    let ms = started.elapsed().as_millis() as u64;
    tracing::info!(level, read_ms, assets_ms, ms, "Level prepared");
    Ok(Prepared {
        level,
        saved,
        left: others,
        prepared,
        part,
        cells,
        layers,
        roles,
        pipeline,
        hash,
    })
}

/// A number for what the file in `path` holds, read a piece at a time (FNV-1a).
/// Carriage returns are left out: a checkout on another system has others.
fn content_hash(path: &Path) -> Option<u64> {
    profiling::profile_scope!("level-prepare: hash");
    let mut file = engine_fs::virtual_fs::open_read(path).ok()?;
    let mut piece = vec![0; 64 * 1024];
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    loop {
        let read = file.read(&mut piece).ok()?;
        if read == 0 {
            return Some(hash);
        }
        for byte in piece[..read].iter().filter(|byte| **byte != b'\r') {
            hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

/// The text of a level that has the settings of `prepared` and nothing else: for
/// who reads settings from a level's file, which need not be read again.
fn settings_alone(prepared: &PreparedLevelFile) -> String {
    serde_json::json!({ "world_settings": prepared.world_settings() }).to_string()
}

/// The cells of a level wait on disk while they are out. Where they cannot, the
/// level plays all the same, with them in memory.
fn keep_cells_on_disk(mut cells: StreamedCells, content: &ContentRoot) -> StreamedCells {
    let Some(cache) = crate::save::store::cache_folder(content) else {
        return cells;
    };
    match cells.keep_on_disk(&cache.join("level_cells")) {
        Ok(bytes) => tracing::info!(bytes, "The level's cells wait on disk"),
        Err(error) => tracing::warn!("The level's cells stay in memory: {error}"),
    }
    cells
}

/// Every scene object of `world`, by root tree, except the trees of `keep`.
fn level_trees(world: &World, keep: &HashSet<Entity>) -> (Vec<Entity>, HashSet<Entity>) {
    let roots: Vec<Entity> = world
        .children_of(None)
        .into_iter()
        .filter(|root| !keep.contains(root))
        // A native script actor's owner is the game code's, not the level's.
        .filter(|root| world.get::<crate::scripts::ScriptTag>(*root).is_none())
        .collect();
    let mut objects = HashSet::new();
    let mut next: Vec<Entity> = roots.clone();
    while let Some(object) = next.pop() {
        if keep.contains(&object) || !objects.insert(object) {
            continue;
        }
        next.extend(world.children_of(Some(object)));
    }
    (roots, objects)
}

impl TickLoop {
    /// Ask for the level `level` (content-relative, or a path inside the
    /// content). It replaces the level being played; asking again before it
    /// started replaces the earlier request. See the `tick::levels` module doc.
    pub fn request_level(&mut self, level: impl Into<String>) {
        let level = level.into();
        tracing::info!(%level, "Level requested");
        self.levels.requested = Some(Request::Level(level));
    }

    /// Ask for the game saved in `slot`, like a level. See
    /// [`load_game`](Self::load_game), which checks it first.
    pub(super) fn request_saved_game(&mut self, slot: String, store: Option<SaveStore>) {
        tracing::info!(%slot, "Saved game requested");
        self.levels.requested = Some(Request::SavedGame(slot, store));
    }

    /// Ask for the world this server keeps, as the server before it left it.
    /// `false`: there is none ([`keep_world`](Self::keep_world)).
    pub fn request_kept_world(&mut self) -> bool {
        let kept = self.take_kept_world();
        let request = kept.map(Request::KeptWorld);
        let known = request.is_some();
        self.levels.requested = request.or(self.levels.requested.take());
        known
    }

    /// The level asked for and not started yet (a saved game's level too),
    /// content-relative when it is a path of the content.
    pub fn requested_level(&self) -> Option<String> {
        let requested = match self.levels.requested.as_ref()? {
            Request::Level(level) => level.clone(),
            Request::SavedGame(slot, Some(store)) => store.info(slot).ok()?.level,
            Request::SavedGame(slot, None) => self.save_store()?.info(slot).ok()?.level,
            Request::KeptWorld(kept) => kept.0.level.clone(),
        };
        let requested = requested.as_str();
        let name = self
            .content_for_levels()
            .and_then(|content| level_name(content.root(), requested).ok());
        Some(name.unwrap_or_else(|| requested.to_owned()))
    }

    /// The level in the world, content-relative; `None` before the first one.
    pub fn current_level(&self) -> Option<&str> {
        self.levels.current.as_deref()
    }

    /// A number for what the file of the current level holds: games that have
    /// the same level have the same. `None`: the level was not read from its
    /// own file.
    pub fn level_hash(&self) -> Option<u64> {
        self.levels.hash
    }

    /// Whether a level request is waiting or being loaded.
    pub fn level_load_pending(&self) -> bool {
        self.levels.requested.is_some() || !matches!(self.levels.stage, Stage::Idle)
    }

    /// Load levels inside the tick that finds the request, however long it
    /// takes (a headless run, a test), instead of on a worker across ticks.
    pub fn set_blocking_level_loads(&mut self, blocking: bool) {
        self.levels.blocking = blocking;
    }

    /// Read the level `level` from `file` whenever it is loaded (Play-in-Editor:
    /// the open level is the snapshot of the editor's world, unsaved edits
    /// included).
    pub fn set_level_source(&mut self, level: impl Into<String>, file: impl Into<PathBuf>) {
        let level = level.into();
        self.levels
            .sources
            .retain(|(name, _)| !same_level(name, &level));
        self.levels.sources.push((level, file.into()));
    }

    /// Start with the level `level`, read from `file`, instead of the startup
    /// level (the editor's Play in a game of its own). Loading `level` again
    /// reads `file` too.
    pub fn start_from_level(&mut self, level: impl Into<String>, file: impl Into<PathBuf>) {
        let level = level.into();
        self.set_level_source(level.clone(), file);
        self.levels.start = Some(level);
    }

    /// The level [`Self::start_from_level`] named, once.
    pub(crate) fn take_start_level(&mut self) -> Option<String> {
        self.levels.start.take()
    }

    /// The host put `level` into the world itself (Play-in-Editor adopts the
    /// editor's world): its roles are set already ([`Self::load_world_roles`]),
    /// and a later switch ends it like any level.
    pub fn adopt_open_level(&mut self, level: &str) {
        self.levels.current = Some(level.to_owned());
        self.levels.hash = None;
        self.levels.active = true;
        self.pace_sublevels(!self.paused);
        if let Some(driver) = &self.scripts {
            driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .begin_level(level.to_owned());
        }
        self.follow_changes(None);
    }

    /// Take the level the host put into the world out of it again when it
    /// streams or has layers, so that it can be loaded a cell at a time like any other
    /// (Play-in-Editor: from the snapshot, [`Self::set_level_source`]; Stop
    /// restores the editor's world). Its settings are the session's already
    /// ([`Self::load_world_roles`]). Call it before anything of the level
    /// played. `false`, and the world untouched, when nothing in it comes and
    /// goes.
    pub(crate) fn take_out_streaming_level(&mut self) -> bool {
        let streams = StreamingSettings::is_on(self.world_roles.settings())
            || layers::are_named_in(&self.scene_store.read_traced().world);
        if !streams {
            return false;
        }
        self.end_level();
        true
    }

    /// Load every requested level now, blocking: for a host that has nothing
    /// to draw yet (the headless runner, a test). Returns why the last one
    /// failed.
    pub fn process_level_requests(&mut self) -> Result<(), String> {
        let blocking = std::mem::replace(&mut self.levels.blocking, true);
        self.levels.last_error = None;
        while self.level_load_pending() {
            self.advance_level_flow();
        }
        self.levels.blocking = blocking;
        match self.levels.last_error.take() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Read the level in the world from its file again, or `sublevel`, one it
    /// shows: as a load does, on a worker.
    pub(crate) fn read_level_again(
        &self,
        sublevel: Option<String>,
    ) -> Receiver<Result<PreparedLevelFile, String>> {
        let content = self.content_for_levels();
        let level = self.levels.current_level().map(str::to_owned);
        let source = level.as_ref().and_then(|name| self.levels.source_of(name));
        let read = move || {
            let content = content.ok_or("no game content is installed")?;
            match sublevel {
                Some(level) => {
                    sublevels::read(&level, &pulsar_class::ClassRegistry::scan(content.root()))
                }
                None => {
                    let level = level.ok_or("no level is loaded")?;
                    read_level(&content, &level, source)
                }
            }
        };
        let (send, result) = std::sync::mpsc::channel();
        if self.levels.blocking {
            let _ = send.send(read());
            return result;
        }
        let spec = editor_task_queue::ThreadSpec::new(
            "level-read-again",
            editor_task_queue::ThreadRole::Io,
        );
        let worker = move || {
            let _ = send.send(read());
        };
        if let Err(error) = editor_task_queue::spawn_thread(spec.owner("pulsar_game"), worker) {
            tracing::error!("No thread to read the level: {error}");
        }
        result
    }

    pub(crate) fn content_for_levels(&self) -> Option<ContentRoot> {
        pulsar_content::current().or_else(|| {
            let driver = self.scripts.as_ref()?;
            let root = driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .project_root()
                .to_path_buf();
            Some(ContentRoot::project(root))
        })
    }

    /// The request came to nothing, and the level being played goes on.
    fn request_failed(&mut self, request: Request, error: String) {
        if !self.levels.active && self.levels.requested.is_none() {
            self.forget_start();
        }
        match request {
            Request::Level(level) => self.level_failed(level, error),
            Request::SavedGame(slot, _) => {
                let level = format!("saved game {slot}");
                self.game_not_loaded(slot, error.clone());
                self.no_new_level(level, error);
            }
            Request::KeptWorld(kept) => self.level_failed(kept.0.level.clone(), error),
        }
    }

    fn level_failed(&mut self, level: String, error: String) {
        let message = format!("Load Level '{level}' failed: {error}");
        tracing::error!("{message}");
        if self.collect_problems {
            self.script_problems.push(pulsar_events::ScriptProblem {
                severity: pulsar_events::ProblemSeverity::Error,
                message: message.clone(),
                ..Default::default()
            });
        }
        self.levels.last_error = Some(message);
        self.no_new_level(level, error);
    }

    /// Tell the host that `level` is not coming.
    fn no_new_level(&mut self, level: String, error: String) {
        if self.levels.requested.is_none() && self.frames_to_come.take().is_some() {
            // It was that level's time.
            self.frame_time = None;
        }
        // With no level in the world, the game draws its fallback pipeline.
        if !self.levels.active {
            crate::level_pipeline::set_level_pipeline(crate::level_pipeline::no_level_pipeline());
        }
        self.levels.last_error.get_or_insert_with(|| error.clone());
        self.control
            .publish_level(LevelEvent::Failed { level, error });
    }

    /// End the level in the world completely, and nothing else: possession,
    /// the game mode's `on_game_end`, the level's scripts (`end_play`) and
    /// roles, its components' `end_play` (in the world, the components still
    /// in it), its objects, and what plugins keep for a level. The game
    /// instance and its components, global scripts, timers they own and
    /// native script actors go on.
    pub(crate) fn end_level(&mut self) {
        profiling::profile_scope!("TickLoop::end_level");
        let streaming = self.levels.streaming.take();
        let mut store = self.scene_store.write_traced();
        let world = &mut store.world;
        // The next level starts running at full speed, also when a pause menu
        // or a slow-motion effect asked for it.
        if let Some(presentation) =
            pulsar_world_registry::pulsar_scene_model::presentation::get(world)
        {
            presentation.set_game_paused(false);
            presentation.set_game_time_scale(1.0);
        }
        if let Some(mut streaming) = streaming {
            streaming.end_far(world);
            let gone = streaming.end();
            events::tell(world, self.component_runtime.scope_mut(), &gone);
        }
        sources::clear(world);
        layers::clear(world);
        bodies::clear(world);
        frames::forget_kept(world);
        missed::listen(world, false);
        absent::set(world, &[]);
        let mut keep = HashSet::new();
        if let Some(driver) = &self.scripts {
            let mut driver = driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let report = driver.end_level(world);
            self.script_stats.absorb(&report);
            if self.collect_problems && report.has_problems() {
                self.script_problems.extend(driver.problems(&report));
            }
            keep = driver.game_instance_objects(world);
        }
        let (roots, objects) = level_trees(world, &keep);
        let ended = self
            .component_runtime
            .end_owned(world, &self.events, &|owner| objects.contains(&owner));
        // What the ends queued leaves the world's outboxes before the owners go.
        pulsar_world_registry::flush_component_events(world, &self.events);
        for root in roots {
            if world.is_alive(root) {
                world.despawn_tree(root);
            }
        }
        pulsar_world_registry::process_component_removals_mut(
            world,
            &self.events,
            &mut self.component_runtime,
        );
        // The old level's settings go before plugins rebuild what they keep.
        self.component_runtime.set_settings(serde_json::Value::Null);
        for hook in engine_backend::scene::game_hooks::level_end_hooks() {
            (hook.level_ended)(world, self.component_runtime.scope_mut());
        }
        drop(store);
        self.world_roles = pulsar_traits::WorldRoles::default();
        self.static_moves = None;
        tracing::info!(
            level = self.levels.current.as_deref().unwrap_or(""),
            objects = objects.len(),
            components = ended,
            "Level ended"
        );
        self.levels.current = None;
        self.levels.hash = None;
        self.levels.active = false;
        self.frames_started = None;
        self.forget_changes();
    }

    /// Drop a level request that is waiting or being loaded (the session is
    /// ending).
    pub(crate) fn cancel_level_requests(&mut self) {
        self.levels.requested = None;
        self.levels.stage = Stage::Idle;
        self.frames_to_come = None;
    }
}

#[cfg(test)]
mod tests;
