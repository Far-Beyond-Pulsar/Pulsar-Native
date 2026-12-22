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
//! A saved game ([`TickLoop::load_game`]) is such a request too: its level is
//! patched with the save on the worker, and between hydration and the start
//! of gameplay the saved values are written onto it, on the same budget
//! (`tick::saves`).
//!
//! A level that streams hydrates the objects that always stay, then its starting cells.
//!
//! A blocking loop ([`TickLoop::set_blocking_level_loads`], the headless
//! runner and tests) does all of it inside one tick, so a run is the same
//! whatever the machine.
//!
//! How others do it: another engine's `OpenLevel` ("hard travel") destroys the
//! `UWorld` and keeps the `UGameInstance`, loading behind a loading screen;
//! Unity's `SceneManager.LoadSceneAsync` loads on a worker and activates in
//! one frame, with `DontDestroyOnLoad` objects surviving.

use engine_backend::scene::lock::SceneLockExt as _;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Duration;

use engine_backend::scene::hierarchy_transform::world_transform_of;
use engine_backend::scene::level_streaming::{LevelStreaming, StreamedCells};
use engine_backend::scene::{
    EditorCamera, LevelHydration, PreparedLevelFile, RuntimeLevel, SceneWorldExt,
};
use engine_backend::subsystems::render::helio_renderer::pipelines;
use pulsar_content::ContentRoot;
use pulsar_scenedb::{Entity, World};

use super::TickLoop;
use crate::game_control::LevelEvent;
use crate::save::format::SaveData;
use crate::save::restore::{patch_level, Restore};
use crate::save::{SaveStore, SlotInfo};

mod stages;

/// What one tick spends hydrating a level, so the frame keeps drawing and
/// answering input while it arrives.
pub const HYDRATION_BUDGET: Duration = Duration::from_millis(4);

/// What one tick spends bringing cells in and out while the game runs.
pub const STREAMING_BUDGET: Duration = Duration::from_millis(2);

/// What was asked for.
#[derive(Clone, Debug)]
enum Request {
    Level(String),
    /// The game saved in this slot.
    SavedGame(String),
}

/// A save, read and ready to be put onto its level.
struct SavedGame {
    info: SlotInfo,
    save: Arc<SaveData>,
}

/// What the prepare worker hands back.
struct Prepared {
    /// Content-relative.
    level: String,
    saved: Option<SavedGame>,
    prepared: PreparedLevelFile,
    cells: Option<StreamedCells>,
    roles: pulsar_traits::WorldRoles,
    pipeline: Option<String>,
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
    /// The initial cells are being hydrated.
    Surroundings { incoming: Incoming },
    /// The saved game's values are being written onto the whole level.
    Restoring {
        incoming: Incoming,
        restore: Restore,
    },
}

/// The level on its way into the world.
struct Incoming {
    /// Content-relative.
    level: String,
    roles: pulsar_traits::WorldRoles,
    editor_camera: Option<EditorCamera>,
    /// The saved game it is loaded from.
    saved: Option<SavedGame>,
}

/// The level requests of one tick loop; see the module doc.
#[derive(Default)]
pub(crate) struct LevelFlow {
    /// The latest level asked for and not started yet.
    requested: Option<Request>,
    stage: Stage,
    /// The level in the world, content-relative.
    current: Option<String>,
    /// Whether a level has been put into this world: only then is there an
    /// old level to end.
    active: bool,
    /// Levels read from another file than their own (Play-in-Editor: the
    /// open level is read from the snapshot of the unsaved editor world).
    sources: Vec<(String, PathBuf)>,
    blocking: bool,
    last_error: Option<String>,
    streaming: Option<LevelStreaming>,
}

impl LevelFlow {
    /// Whether a level is in the world.
    pub(super) fn has_level(&self) -> bool {
        self.active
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
fn same_level(a: &str, b: &str) -> bool {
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
pub(super) fn read_level(
    content: &ContentRoot,
    name: &str,
    source: Option<PathBuf>,
) -> Result<(PathBuf, PreparedLevelFile), String> {
    let path = match source {
        Some(path) => path,
        None => {
            if !content.exists(name) {
                return Err("there is no level file of that name".into());
            }
            content.path(name)
        }
    };
    // The project's file index is what components resolve an asset id through
    // while they hydrate on the tick thread. Its first open scans the project;
    // opened here, the tick finds it ready.
    if let Some(project) = engine_state::get_project_path() {
        profiling::profile_scope!("level-prepare: project file index");
        let _ = engine_fs::open_project_file_index(Path::new(&project));
    }
    let registry = pulsar_class::ClassRegistry::scan(content.root());
    let prepared = RuntimeLevel::prepare(&path, &registry).map_err(|e| e.to_string())?;
    Ok((path, prepared))
}

/// The slow, file-reading half of a switch. Runs on a worker.
fn prepare(
    content: &ContentRoot,
    request: &Request,
    sources: &[(String, PathBuf)],
    saves: Option<SaveStore>,
    streams: bool,
) -> Result<Prepared, String> {
    profiling::profile_scope!("level-prepare");
    let root = content.root().to_path_buf();
    let (level, saved) = match request {
        Request::Level(level) => (level.clone(), None),
        Request::SavedGame(slot) => {
            let store = saves.ok_or("the game has no place for saves")?;
            let (info, save) = store.read(slot).map_err(|e| e.to_string())?;
            let save = Arc::new(save);
            (save.level.clone(), Some(SavedGame { info, save }))
        }
    };
    let level = level_name(content.root(), &level)?;
    let source = sources
        .iter()
        .find(|(name, _)| same_level(name, &level))
        .map(|(_, file)| file.clone());
    let (path, mut prepared) = read_level(content, &level, source)?;
    if let Some(saved) = &saved {
        patch_level(&mut prepared, &saved.save);
    }
    prepared.validate().map_err(|e| e.to_string())?;
    let json = engine_fs::virtual_fs::read_to_string(&path).map_err(|e| format!("{e:#}"))?;
    let roles = pulsar_traits::WorldRoles::for_level(&json, &root);
    let pipeline = crate::standalone::level_pipeline_for(&root, Some(&json));
    let cells = (streams && saved.is_none())
        .then(|| prepared.split_for_streaming())
        .flatten();
    Ok(Prepared {
        level,
        saved,
        prepared,
        cells,
        roles,
        pipeline,
    })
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
    pub(super) fn request_saved_game(&mut self, slot: String) {
        tracing::info!(%slot, "Saved game requested");
        self.levels.requested = Some(Request::SavedGame(slot));
    }

    /// The level asked for and not started yet (a saved game's level too),
    /// content-relative when it is a path of the content.
    pub fn requested_level(&self) -> Option<String> {
        let requested = match self.levels.requested.as_ref()? {
            Request::Level(level) => level.clone(),
            Request::SavedGame(slot) => self.save_store()?.info(slot).ok()?.level,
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

    /// The host put `level` into the world itself (Play-in-Editor adopts the
    /// editor's world): its roles are set already ([`Self::load_world_roles`]),
    /// and a later switch ends it like any level.
    pub fn adopt_open_level(&mut self, level: &str) {
        self.levels.current = Some(level.to_owned());
        self.levels.active = true;
        if let Some(driver) = &self.scripts {
            driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .begin_level(level.to_owned());
        }
        self.follow_changes(None);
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

    /// Bring in the cells around where the level starts. `true` when they are
    /// in.
    fn stream_surroundings(&mut self, editor_camera: Option<EditorCamera>) -> bool {
        let Some(streaming) = &mut self.levels.streaming else {
            return true;
        };
        let start = editor_camera.map_or([0.0; 3], |camera| camera.position);
        let budget = if self.levels.blocking {
            Duration::MAX
        } else {
            HYDRATION_BUDGET
        };
        let mut store = self.scene_store.write_traced();
        // Until this level's first frame is drawn the viewer is where it
        // starts, not where the last level's camera was.
        store.world.set_asset_focus(start);
        streaming.step(&mut store.world, &[start], budget)
    }

    /// Bring the level's cells near the viewer and the player's view target in
    /// and take the others out.
    pub(super) fn stream_level(&mut self) {
        let Some(streaming) = &mut self.levels.streaming else {
            return;
        };
        profiling::profile_scope!("TickLoop::stream_level");
        let mut store = self.scene_store.write_traced();
        let world = &mut store.world;
        let mut sources = vec![world.asset_focus()];
        let target = self.view_targets.local();
        sources.extend(
            target
                .and_then(|target| world_transform_of(world, target))
                .map(|transform| transform.position),
        );
        let budget = if self.levels.blocking {
            Duration::MAX
        } else {
            STREAMING_BUDGET
        };
        streaming.step(world, &sources, budget);
    }

    /// The cells of the level in the world; `None` when it does not stream.
    pub fn level_streaming(&self) -> Option<&LevelStreaming> {
        self.levels.streaming.as_ref()
    }

    pub(super) fn content_for_levels(&self) -> Option<ContentRoot> {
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
        match request {
            Request::Level(level) => self.level_failed(level, error),
            Request::SavedGame(slot) => {
                let level = format!("saved game {slot}");
                self.game_not_loaded(slot, error.clone());
                self.no_new_level(level, error);
            }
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
        // With no level in the world, the game draws its fallback pipeline.
        if !self.levels.active {
            pipelines::set_level_pipeline(crate::standalone::no_level_pipeline());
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
    pub(super) fn end_level(&mut self) {
        profiling::profile_scope!("TickLoop::end_level");
        self.levels.streaming = None;
        let mut store = self.scene_store.write_traced();
        let world = &mut store.world;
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
        self.levels.active = false;
        self.forget_changes();
    }

    /// Drop a level request that is waiting or being loaded (the session is
    /// ending).
    pub(super) fn cancel_level_requests(&mut self) {
        self.levels.requested = None;
        self.levels.stage = Stage::Idle;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_backend::scene::level_streaming::StreamingClassRegistration;
    use engine_class_derive::{engine_class, register_world_component};

    #[test]
    fn level_names_are_relative_to_the_content() {
        let root = Path::new("C:/Games/My Game");
        for given in [
            "scene/a.level",
            "./scene/a.level",
            "scene\\a.level",
            "C:\\Games\\My Game\\scene\\a.level",
        ] {
            assert_eq!(
                level_name(root, given).as_deref(),
                Ok("scene/a.level"),
                "{given}"
            );
        }
        assert!(level_name(root, "").is_err());
        assert!(level_name(root, "../other/a.level").is_err());
        assert!(level_name(root, "D:/elsewhere/a.level").is_err());
    }
    /// Streams, `radius` around its object.
    #[engine_class(
        category = "Test",
        default,
        clone,
        debug,
        serialize,
        deserialize,
        no_register
    )]
    pub struct LevelFlowStreamed {
        #[property]
        pub radius: f32,
    }

    #[register_world_component]
    impl LevelFlowStreamed {}

    pulsar_plugins::inventory::submit! {
        StreamingClassRegistration {
            origin: "engine:level_flow_test",
            class_name: "LevelFlowStreamed",
            reach: |value| Some(value.downcast_ref::<LevelFlowStreamed>()?.radius),
        }
    }

    fn in_world(game: &TickLoop, id: &str) -> bool {
        let store = game.scene_store.read();
        engine_backend::scene::script_ref_bridge::entity_with_stable_id(&store.world, id).is_some()
    }

    /// A requested level streams around the camera while the game ticks, and
    /// the next level takes over whole.
    #[test]
    fn a_requested_level_streams_around_the_viewer() {
        let _content = crate::CONTENT_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let project = tempfile::tempdir().unwrap();
        let level = |name: &str, streams: bool| {
            let objects: Vec<_> = (0..100)
                .map(|n| {
                    serde_json::json!({
                        "id": format!("{name}{n}"), "name": "Block", "object_type": "Empty",
                        "transform": {
                            "position": [f64::from(n) * 10.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]
                        },
                        "visible": true, "locked": false, "props": {},
                        "component_instances":
                            [{"class_name": "LevelFlowStreamed", "data": {"radius": 1.0}}],
                    })
                })
                .collect();
            let json = serde_json::json!({
                "version": "2.3", "objects": objects, "components": {}, "metadata": {},
                "world_settings": {
                    "level_streaming": streams,
                    "streaming_cell_size": 10.0,
                    "streaming_load_range": 100.0
                },
            });
            std::fs::write(
                project.path().join(format!("{name}.level")),
                json.to_string(),
            )
            .unwrap();
        };
        level("a", true);
        level("b", false);

        let before = pulsar_content::current();
        pulsar_content::set_current(Some(ContentRoot::project(project.path())));
        let mut game = TickLoop::new(crate::TickMode::default(), 0);
        game.set_blocking_level_loads(true);
        game.request_level("a.level");
        game.tick_once();
        let loaded = game.current_level().map(str::to_owned);
        let start = (in_world(&game, "a0"), in_world(&game, "a90"));
        let out = game.level_streaming().map(|streaming| {
            (
                streaming.is_streamed_out("a0"),
                streaming.is_streamed_out("a90"),
            )
        });

        engine_backend::scene::set_asset_focus(&game.scene_store, [900.0, 0.0, 0.0]);
        game.tick_once();
        let there = (in_world(&game, "a0"), in_world(&game, "a90"));

        game.request_level("b.level");
        game.tick_once();
        let next = (
            in_world(&game, "a90"),
            in_world(&game, "b0"),
            in_world(&game, "b90"),
            game.level_streaming().is_some(),
        );
        // Nothing of the first level comes back.
        engine_backend::scene::set_asset_focus(&game.scene_store, [0.0; 3]);
        game.tick_once();
        let ghost = in_world(&game, "a0");
        pulsar_content::set_current(before);

        assert_eq!(loaded.as_deref(), Some("a.level"));
        assert_eq!(start, (true, false), "around the start");
        assert_eq!(out, Some((false, true)), "absent because its cell is out");
        assert_eq!(there, (false, true), "around the camera");
        assert_eq!(next, (false, true, true, false), "the next level is whole");
        assert!(!ghost);
    }
}
