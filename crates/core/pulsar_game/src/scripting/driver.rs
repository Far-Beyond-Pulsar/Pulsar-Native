//! The script driver: the script runtime follows the world.
//!
//! A placed class is an entity carrying a [`ClassInstance`] component, and
//! `ClassInstance` is a normal component of the component lifecycle
//! (`pulsar_class::lifecycle`, `pulsar_component_lifecycle`): the session
//! delivers `begin_play`, `construct` and `end_play` for it like for any
//! other class, and posts them to the [`ClassInbox`] the driver drains. The
//! driver follows nothing of the world itself (no journal cursors, no scan);
//! it keeps exactly one script instance per class instance:
//!
//! - **begin** (level load, editor placement during Play-in-Editor, a
//!   script's `world::spawn`, an enabled instance): the class's compiled
//!   module is loaded if it is not yet, a script instance is spawned bound
//!   to the entity with the instance's `variable_overrides`, its
//!   component-slot handles are bound ([`bind_class_slots`]) and its
//!   `begin_play` is queued;
//! - **end** (the instance disabled or removed, its entity despawned, the
//!   session ended): `end_play` runs (if `begin_play` did) and the instance
//!   is dropped with its waiting calls;
//! - **construct** (the component re-written: the editor rebuilding the
//!   instance's components): with the same class the slot handles are bound
//!   again and the script keeps its state; with a different class, the old
//!   instance ends and a new one starts, once.
//!
//! The component lifecycle's first pump finds every instance already in the
//! world, which is how a level's instances start, whether the level was
//! loaded before the session existed (Play-in-Editor adopts the editor's
//! world) or after (standalone). A driver used without a tick loop pumps a
//! lifecycle of its own ([`ScriptDriver::attach_session`]).
//!
//! An object may also leave the world for a while without ending
//! ([`ScriptDriver::put_away`], `away`).
//!
//! # One frame
//!
//! [`ScriptDriver::run_frame`] is the script phase:
//!
//! 1. class reloads requested since the last frame are applied;
//! 2. **reconcile**: start and stop instances as above;
//! 3. `begin_play` of every instance started in step 2, in start order;
//! 4. event handler calls queued by the event hub since the last script
//!    phase, in delivery order (see [`super::events`]);
//! 5. `tick` of every running instance, in start order, then due timers;
//! 6. world changes scripts queued ([`WorldCommand`]s: spawn, destroy) are
//!    applied, in the order they were queued.
//!
//! With an event hub attached ([`ScriptDriver::attach_events`], done by
//! the tick loop), instances subscribe to their class's events when they
//! start and drop the subscriptions when they stop, and the driver
//! publishes the lifecycle built-ins: `BeginPlay` after an instance's
//! `begin_play`, `EndPlay` after its `end_play`, `LevelLoaded` once after
//! the first frame's instances began, `EntitySpawned` / `EntityDestroyed`.
//!
//! # Ordering (deterministic)
//!
//! - **Global scripts** ([`ScriptingConfig::global_scripts`]) start first,
//!   in the order the config lists them.
//! - **Instances the lifecycle began in one frame** (the level, or objects
//!   spawned by scripts) start by hierarchy depth (parents before
//!   children), then by StableId.
//! - `end_play` for `world::destroy` runs before the object's components
//!   are removed. When something else despawns an entity (the editor
//!   deleting it during Play-in-Editor), the journal only reports it after
//!   the fact, so that `end_play` runs at the next frame with `self`
//!   already dead: component access resolves to nothing, it never
//!   panics.
//!
//! # Identity
//!
//! A bound instance's id is `<entity StableId>::<class GUID>`
//! ([`instance_id_for`]), stable across loads, PIE and standalone runs; a
//! global script's is `global::<class GUID>`. [`ScriptDriver::instance_of`]
//! maps an entity to its instance id (for save games and events).

mod away;
mod calls;
mod classes;
mod config;
mod copies;
mod event_hub;
mod frame;
mod game_instance;
mod kept;
pub(crate) mod match_state;
mod mirrored;
mod modules;
mod moving;
mod native_libs;
mod player;
mod plugin_scripts;
mod possession;
mod problems;
mod reconcile;
mod report;
mod restore;
mod returning;
mod roles;
mod streamed;
mod world_commands;

pub use away::AwayScript;
pub(crate) use calls::{ArrivedCall, Caller};
pub use config::{
    global_instance_id, instance_id_for, module_file, scripting_config_path, ScriptingConfig,
    MODULE_BINARY_FILE, MODULE_JSON_FILE, SCRIPTING_CONFIG_FILE,
};
pub(crate) use event_hub::read_class_modules;
pub use game_instance::{GameInstanceEntity, GAME_INSTANCE_STABLE_ID};
pub(crate) use kept::Found;
pub(crate) use mirrored::replicated_schema;
pub(crate) use modules::ClassModules;
pub(crate) use moving::{Bundle, Going};
pub(crate) use player::PlayerSpawn;
pub(crate) use possession::PossessionAttachment;
pub use report::{DriverReport, LockTimes};
#[cfg(test)]
pub(crate) use restore::KEPT_CLOCK_STEP;
pub(crate) use streamed::StreamedScripts;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use pulsar_class::{ClassDefinition, ClassEvent, ClassId, ClassInbox, ClassRegistry};
use pulsar_project_trust::ProjectTrust;
use pulsar_scenedb::{Entity, World};
use pulsar_script_runtime::{InstanceRuntimeStats, ScriptRuntime};
use pulsar_script_vm::{DebugCommand, DebugSnapshot, LibraryId};

use super::events::ScriptEvents;
use super::traits::RuntimeTraits;
use crate::save::format::SaveData;
use calls::Calls;
pub(crate) use native_libs::{allowed_native_libraries, NativeArtifacts};
use possession::Players;
use pulsar_script_runtime::RuntimeError;
use roles::{RoleHook, SessionRole};

/// Rounds of queued world commands applied per frame: `end_play` of a
/// destroyed object may queue more, but a chain never runs forever.
const MAX_COMMAND_ROUNDS: usize = 16;

/// One class instance the driver follows.
#[derive(Clone, Debug)]
struct Tracked {
    class: ClassId,
    class_name: String,
    /// `None` while the class has no compiled script (or cannot be
    /// resolved): the object is known, nothing runs.
    instance: Option<String>,
}

/// Class reloads requested from outside the script phase (asset updates),
/// applied at the start of the next frame.
pub type ReloadRequests = Arc<Mutex<Vec<pulsar_events::AssetUpdated>>>;

/// Keeps the script runtime in step with the world. See the module doc.
pub struct ScriptDriver {
    runtime: ScriptRuntime,
    /// Which debugger stop is shown (`super::debug`).
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) debug_cursor: super::debug::DebugCursor,
    /// The classes the editor's debugger looked at last.
    pub(super) debug_classes: Vec<String>,
    project_root: PathBuf,
    registry: ClassRegistry,
    /// Rescan `project_root` when a class is not in the registry (a class
    /// created after startup). Off for a registry given by the caller.
    rescan_registry: bool,
    /// Compiled modules held, so that loading a class reads no file.
    modules: ClassModules,
    config: ScriptingConfig,
    /// What the component lifecycle told the driver about placed classes
    /// (`pulsar_class::lifecycle`). The session scope holds a clone as a
    /// resource, so the lifecycle callbacks reach the driver without locking
    /// it.
    inbox: ClassInbox,
    /// The lifecycle the driver pumps itself, when no host session does (a
    /// tool or test driving `run_frame` directly). `None` once a tick loop
    /// attached its session ([`attach_session`](Self::attach_session)).
    own_lifecycle: Option<reconcile::OwnLifecycle>,
    /// The host's component session and hub while it runs the driver
    /// ([`lend_components`](Self::lend_components)), so that an object's
    /// components end before the object is despawned.
    lent_components: Option<(
        pulsar_world_registry::ComponentRuntimeState,
        pulsar_events::EventHub,
    )>,
    /// The objects whose class the driver runs (a script, or a class
    /// without a compiled module), by object entity.
    tracked: HashMap<Entity, Tracked>,
    by_instance: HashMap<String, Entity>,
    /// The scripts of the level's objects that are out, by stable id
    /// (`streamed`).
    away: HashMap<String, AwayScript>,
    /// What the lifecycle said of objects that do not have all their components
    /// yet.
    arriving: Vec<ClassEvent>,
    /// Objects that are back and whose scripts have not started (`away`).
    coming_back: HashMap<Entity, AwayScript>,
    /// Instances that came back and are due their `on_return`, with the
    /// seconds they were away.
    returns_due: Vec<(String, f64)>,
    /// Class GUID → the runtime's class name (the module name).
    loaded: HashMap<ClassId, String>,
    /// Class GUID → its template (slot defaults decoded once), for
    /// `world::spawn`. Dropped on a class reload or registry rescan.
    templates: HashMap<ClassId, Arc<pulsar_class::ClassTemplate>>,
    globals: Vec<String>,
    globals_started: bool,
    /// The Blueprints the level assigned to the engine roles; started with
    /// the globals (see `start_roles`).
    world_roles: pulsar_traits::WorldRoles,
    roles_started: bool,
    /// No level is in the world: the roles and `LevelLoaded` wait for one.
    roles_held: bool,
    /// The level began: tell the game instance after the next script start.
    level_loaded_pending: bool,
    /// The level that begins was played before, up to this save (`restore`).
    saved_level: Option<restore::SavedLevel>,
    /// What of a save the scripts could not take back, until the tick loop
    /// asks.
    pub(crate) not_restored: Vec<String>,
    /// The players who left this level, by who they are, each as they left.
    records: BTreeMap<String, Arc<SaveData>>,
    /// The records are in a store, and only some of them here (`kept`).
    kept: Option<kept::KeptRecords>,
    /// A server of one zone of its world: which (`moving`).
    zone: Option<moving::InZone>,
    /// Those of them who came back and whose scripts have not begun.
    returning: Vec<returning::Returning>,
    /// The game instance's object (`game_instance`), kept across levels.
    game_instance: Option<Entity>,
    /// What scripts asked of the host, for the tick loop.
    host_requests: Vec<crate::game_control::HostRequest>,
    /// `GameBegan` is announced after the start hooks queued with the roles.
    game_began_pending: bool,
    /// Trait hooks of role entities, run after `begin_play`.
    role_hooks: Vec<RoleHook>,
    /// The entities this session spawned for the roles; despawned when it
    /// ends. Tracked, not inferred (see `start_roles`).
    role_entities: Vec<SessionRole>,
    /// Who plays, and what they control.
    players: Players,
    /// Calls from and to other machines.
    calls: Calls,
    /// Where the player's character spawns instead of the level's start
    /// (`game::set_spawn_point`).
    spawn_point: Option<[f64; 3]>,
    /// The same for one player (`game::set_player_spawn_point`); it comes
    /// before the level's.
    player_spawn_points: BTreeMap<pulsar_class::replication::PlayerId, [f64; 3]>,
    /// The level's match result (`game::end_match`).
    match_result: Option<bool>,
    /// Set while `possessed`; read by the hosts' free cameras.
    possession_gate: crate::possession::PossessionGate,
    /// The entity each player's view follows; shared with the hosts.
    view_targets: crate::view_target::ViewTargets,
    /// Seconds the running frame advances by, for `on_input`.
    frame_delta: f64,
    /// What classes implement; see [`super::traits`].
    traits: RuntimeTraits,
    /// Contract violations already reported, so a hook that runs every frame
    /// says it once.
    noted: HashSet<String>,
    spawn_serial: u64,
    /// Whether this game is the server (or alone): a client spawns no game mode.
    authority: bool,
    /// Whether someone plays here: a dedicated server has no player of its own.
    local_player: bool,
    /// What the server says of this client's objects.
    mirror: mirrored::Mirror,
    /// What copies of other zones' objects hold, until their scripts are there.
    copied: Vec<Arc<crate::save::format::SaveData>>,
    /// The objects whose script started, once a server asked for them.
    starts: Option<Vec<Entity>>,
    /// What plugins run themselves (`plugin_scripts`).
    plugin_scripts: plugin_scripts::PluginScripts,
    reloads: ReloadRequests,
    /// Event hub integration, once attached.
    events: Option<ScriptEvents>,
    /// Level name reported by `LevelLoaded`.
    level: String,
    /// Native project libraries found below `native/target/{debug,release}`.
    /// The source path remains stable while Cargo replaces the build artifact;
    /// ScriptRuntime maps a shadow copy on each reload.
    native_libraries: HashMap<PathBuf, (LibraryId, PathBuf, std::time::SystemTime)>,
    /// Watches for rebuilt native libraries, from the first frame on.
    native_watch: Option<native_libs::NativeWatch>,
    /// Class definitions read ahead of the first spawn of each class.
    definitions: HashMap<ClassId, ClassDefinition>,
    /// What the class update subscription read since the last frame.
    scanned: Arc<Mutex<Option<ScannedClasses>>>,
}

/// The classes as the thread that announced an update read them.
pub(crate) struct ScannedClasses {
    registry: ClassRegistry,
    definitions: HashMap<ClassId, ClassDefinition>,
}

/// What a Play session reads for its driver before making it. What is left
/// empty is read when first needed.
#[derive(Clone, Default)]
pub(crate) struct ReadAhead {
    pub(crate) definitions: HashMap<ClassId, ClassDefinition>,
    pub(crate) native_libraries: Option<NativeArtifacts>,
}

impl ReadAhead {
    /// The definitions of `registry`'s classes and the project's built native
    /// libraries. Reads the disk.
    pub(crate) fn read(project_root: &Path, registry: &ClassRegistry) -> Self {
        let definitions = registry
            .entries()
            .iter()
            // One that does not read is reported when it is spawned.
            .filter_map(|entry| Some((entry.id.clone(), entry.load_definition().ok()?)))
            .collect();
        Self {
            definitions,
            native_libraries: Some(allowed_native_libraries(
                project_root,
                &ProjectTrust::user(),
            )),
        }
    }
}

impl ScriptDriver {
    /// A driver for the project at `project_root`: its classes
    /// (`src/classes/*`) and scripting config.
    pub fn new(runtime: ScriptRuntime, project_root: impl Into<PathBuf>) -> Self {
        let project_root = project_root.into();
        let registry = ClassRegistry::scan(&project_root);
        let config = ScriptingConfig::load(&project_root);
        let mut driver = Self::with_parts(runtime, project_root, registry, config);
        driver.rescan_registry = true;
        driver.load_project_native_libraries(None);
        driver
    }

    /// [`new`](Self::new) over classes, config and traits already read.
    pub(crate) fn with_read_parts(
        runtime: ScriptRuntime,
        project_root: impl Into<PathBuf>,
        registry: ClassRegistry,
        config: ScriptingConfig,
        traits: Arc<pulsar_traits::TraitIndex>,
        modules: ClassModules,
        read_ahead: ReadAhead,
    ) -> Self {
        let mut driver = Self::with_parts(runtime, project_root, registry, config);
        driver.rescan_registry = true;
        driver.traits.seed(traits);
        driver.modules = modules;
        driver.definitions = read_ahead.definitions;
        driver.load_project_native_libraries(read_ahead.native_libraries);
        driver
    }

    /// A driver over an explicit registry and config (tools, tests).
    pub fn with_parts(
        runtime: ScriptRuntime,
        project_root: impl Into<PathBuf>,
        registry: ClassRegistry,
        config: ScriptingConfig,
    ) -> Self {
        Self {
            runtime,
            project_root: project_root.into(),
            registry,
            rescan_registry: false,
            modules: ClassModules::default(),
            config,
            inbox: ClassInbox::default(),
            #[cfg(not(target_arch = "wasm32"))]
            debug_cursor: Default::default(),
            debug_classes: Vec::new(),
            own_lifecycle: Some(reconcile::OwnLifecycle::new()),
            lent_components: None,
            tracked: HashMap::new(),
            by_instance: HashMap::new(),
            away: HashMap::new(),
            arriving: Vec::new(),
            coming_back: HashMap::new(),
            returns_due: Vec::new(),
            loaded: HashMap::new(),
            templates: HashMap::new(),
            globals: Vec::new(),
            globals_started: false,
            world_roles: pulsar_traits::WorldRoles::default(),
            roles_started: false,
            roles_held: false,
            level_loaded_pending: false,
            saved_level: None,
            not_restored: Vec::new(),
            records: BTreeMap::new(),
            kept: None,
            zone: None,
            returning: Vec::new(),
            game_instance: None,
            host_requests: Vec::new(),
            game_began_pending: false,
            role_hooks: Vec::new(),
            role_entities: Vec::new(),
            players: Players::default(),
            calls: Calls::default(),
            spawn_point: None,
            player_spawn_points: BTreeMap::new(),
            match_result: None,
            possession_gate: crate::possession::PossessionGate::new(),
            view_targets: crate::view_target::ViewTargets::new(),
            frame_delta: 0.0,
            traits: RuntimeTraits::default(),
            noted: HashSet::new(),
            spawn_serial: 0,
            authority: true,
            local_player: true,
            mirror: Default::default(),
            copied: Vec::new(),
            starts: None,
            plugin_scripts: Default::default(),
            reloads: Arc::new(Mutex::new(Vec::new())),
            events: None,
            level: String::new(),
            native_libraries: HashMap::new(),
            native_watch: None,
            definitions: HashMap::new(),
            scanned: Arc::new(Mutex::new(None)),
        }
    }

    /// A host session drives the component lifecycle from now on: returns
    /// the inbox it must register in its session scope as a resource
    /// (`SessionScope::insert_resource`). The driver stops pumping a
    /// lifecycle of its own.
    pub fn attach_session(&mut self) -> ClassInbox {
        self.own_lifecycle = None;
        self.inbox.clone()
    }

    pub fn runtime(&self) -> &ScriptRuntime {
        &self.runtime
    }

    /// The entity held by exported class variable `name` of the script instance
    /// running on `owner`: an entity, or the owner of a component reference. `None`
    /// when the object has no running script, no such variable or it is unset.
    /// Animation notifies aimed at a class variable resolve through this.
    pub fn entity_variable(&self, owner: Entity, name: &str) -> Option<Entity> {
        let instance = self.tracked.get(&owner)?.instance.as_deref()?;
        match self.runtime.variable(instance, name)? {
            pulsar_script_vm::Value::Entity(entity) => Some(*entity),
            pulsar_script_vm::Value::Component(reference) => Some(reference.entity),
            _ => None,
        }
    }

    pub fn runtime_mut(&mut self) -> &mut ScriptRuntime {
        &mut self.runtime
    }

    /// Per-instance lifetime instruction counters for the live script runtime.
    pub fn runtime_stats(&self) -> Vec<InstanceRuntimeStats> {
        self.runtime.instance_stats()
    }

    /// Set a bytecode breakpoint on one live script instance.
    pub fn set_breakpoint(
        &mut self,
        instance: &str,
        function: impl Into<String>,
        pc: usize,
    ) -> Result<(), RuntimeError> {
        self.runtime.set_breakpoint(instance, function, pc)
    }

    /// Set breakpoints on all instructions emitted from a graph node.
    pub fn set_node_breakpoint(
        &mut self,
        instance: &str,
        function: &str,
        file: &str,
        node: &str,
    ) -> Result<usize, RuntimeError> {
        self.runtime
            .set_node_breakpoint(instance, function, file, node)
    }

    /// Remove one bytecode breakpoint from a live script instance.
    pub fn remove_breakpoint(
        &mut self,
        instance: &str,
        function: &str,
        pc: usize,
    ) -> Result<bool, RuntimeError> {
        self.runtime.remove_breakpoint(instance, function, pc)
    }

    /// Snapshot paused script calls, by instance id and in arrival order.
    pub fn take_debug_events(&mut self) -> Vec<(String, DebugSnapshot)> {
        self.runtime.take_debug_events()
    }

    /// The stop snapshot for one paused call on `instance`.
    pub fn debug_snapshot(&self, instance: &str, index: usize) -> Option<&DebugSnapshot> {
        self.runtime.debug_snapshot(instance, index)
    }

    /// Resume one paused call with a debugger command.
    pub fn resume_paused(
        &mut self,
        instance: &str,
        index: usize,
        command: DebugCommand,
        world: &mut World,
    ) -> Result<(), RuntimeError> {
        self.runtime.resume_paused(instance, index, command, world)
    }

    pub fn registry(&self) -> &ClassRegistry {
        &self.registry
    }

    pub fn config(&self) -> &ScriptingConfig {
        &self.config
    }

    pub fn project_root(&self) -> &Path {
        &self.project_root
    }

    // ---- identity -----------------------------------------------------------

    /// The id of the script instance running on `entity`, if any.
    pub fn instance_of(&self, entity: Entity) -> Option<&str> {
        self.tracked.get(&entity)?.instance.as_deref()
    }

    /// The entity instance `instance_id` is bound to.
    pub fn entity_of_instance(&self, instance_id: &str) -> Option<Entity> {
        self.by_instance.get(instance_id).copied()
    }

    /// Ids of the global script instances, in start order.
    pub fn global_instances(&self) -> &[String] {
        &self.globals
    }

    /// Every bound instance as `(entity, instance id)`, in start order.
    pub fn bound_instances(&self) -> Vec<(Entity, String)> {
        self.runtime
            .instance_ids()
            .iter()
            .filter_map(|id| Some((self.entity_of_instance(id)?, id.clone())))
            .collect()
    }
}
