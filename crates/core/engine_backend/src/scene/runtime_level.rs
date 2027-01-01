//! Play-mode level bootstrap: hydrate a `.level` file into
//! the scene `World`.
//!
//! This is the runtime counterpart of the editor's own load path
//! (`scene_edit::level_io::load_from_file`): one authoritative copy of the scene,
//! owned by SceneDB, that renderers and gameplay share -- NOT a direct
//! imperative load into a Helio `Scene` (that was `pulsar_scene::
//! SceneLoader`, now legacy/import-only).
//!
//! Hydration mirrors the editor exactly:
//!
//! - Objects/transforms/hierarchy/visibility are spawned straight into the
//!   world with [`SceneWorldExt::spawn_object`].
//! - Every component record becomes a component-instance entity attached
//!   to its object through `pulsar_world_registry::
//!   attach_records`, enabled or not: a `#[register_world_component]` class
//!   holds its typed value (`StaticMeshComponent`'s decode loads its mesh
//!   asset here -- it resolves paths via `engine_state::get_project_path()`,
//!   so callers must have set that before calling [`RuntimeLevel::load`]).
//! - A class this build does not register is attached as an explicit
//!   `UnresolvedComponent` that keeps its JSON for lossless saving; a
//!   registered class whose data does not decode fails the load.
//!
//! Component data source precedence matches the editor's ("persisted
//! components are authoritative when present"): a top-level
//! `components` entry for an object wins over that object's own
//! `component_instances`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use parking_lot::RwLock;
use pulsar_scene::component_instances_from_props;
use pulsar_scene::format::{ObjectType as FileObjectType, SceneFile, SceneObject};
use pulsar_world_registry::instances::INSTANCE_ID_KEY;
use serde::Deserialize;
use serde_json::Value;

use pulsar_scenedb::{Entity, World};

use crate::scene::frames::{frame_key, frame_of, marks_frame, FrameError, FramesRead};
use crate::scene::game_hooks;
use crate::scene::hierarchy_transform;
use crate::scene::level_streaming::{HowFar, BUILT_KEY, REACH_KEY};
use crate::scene::{
    ObjectType, RenderProps, SceneWorldExt, SharedScene, SpawnObject, TransformValue, Visibility,
};

/// Errors from [`RuntimeLevel::load`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RuntimeLevelError {
    #[error("failed to read '{path}': {message}")]
    Io { path: String, message: String },
    #[error("failed to parse '{path}': {message}")]
    Parse { path: String, message: String },
    #[error("unsupported scene version '{0}': one above 2.3 was saved by a newer Pulsar")]
    UnsupportedVersion(String),
    #[error("failed to hydrate component {class_name} on object {object_id}: {message}")]
    ComponentHydration {
        object_id: String,
        class_name: String,
        message: String,
    },
    #[error(transparent)]
    Frame(#[from] FrameError),
}

/// Editor camera state persisted in the level file (`editor.camera`) --
/// position (f64: a planet's surface is millions of metres out) + world
/// yaw/pitch in radians, the convention `FlyCamera::new` takes. Lets a
/// play-mode camera start where the editor view was.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EditorCamera {
    pub position: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
}

/// What a level load reports beyond hydration itself: the editor camera
/// seed. Which scripts run is not an extra: placed classes are
/// `ClassInstance` components in the world, which the script driver
/// (`pulsar_game::scripting::ScriptDriver`) follows.
#[derive(Clone, Debug, Default)]
pub struct LevelExtras {
    /// The camera saved under `editor.camera`, if any.
    pub editor_camera: Option<EditorCamera>,
}

/// A level file read, parsed and migrated, ready to hydrate
/// ([`RuntimeLevel::prepare`]). It holds no world: it is plain data, so it can
/// be built on any thread and handed to the one that applies it.
#[derive(Clone)]
pub struct PreparedLevelFile {
    pub(super) file: Arc<SceneFile>,
    registry: pulsar_class::ClassRegistry,
    /// The objects under others in a file from before parent-relative
    /// transforms: theirs are world-space values.
    world_space: HashSet<String>,
    /// What hydrating it asks about assets, answered ahead
    /// ([`Self::read_classes`]).
    pub(super) ahead: engine_fs::read_ahead::ReadAhead,
    /// See [`Self::keep_classes_loaded`].
    pub(super) classes_stay: bool,
}

impl PreparedLevelFile {
    fn new(file: SceneFile, registry: &pulsar_class::ClassRegistry) -> Self {
        let old =
            hierarchy_transform::file_has_world_space_transforms(&version_string(&file.version));
        Self {
            world_space: file
                .objects
                .iter()
                .filter(|obj| old && obj.parent.is_some())
                .map(|obj| obj.id.clone())
                .collect(),
            file: Arc::new(file),
            registry: registry.clone(),
            ahead: Default::default(),
            classes_stay: false,
        }
    }

    /// The level `file`, whose classes are migrated already.
    pub(super) fn of_file(mut file: SceneFile, registry: &pulsar_class::ClassRegistry) -> Self {
        migrate_scene_file(&mut file, registry);
        Self::new(file, registry)
    }

    /// A level with nothing in it, to put objects into
    /// ([`patch_objects`](Self::patch_objects)).
    pub fn empty(registry: &pulsar_class::ClassRegistry) -> Self {
        Self::new(SceneFile::default(), registry)
    }

    /// Put the objects of this level into `world`, which has a level already.
    /// Pure in-memory work, like [`RuntimeLevel::apply_prepared`]. An object
    /// `world` has already is an error, and then nothing is added.
    pub fn add_to(self, world: &mut World) -> Result<(), RuntimeLevelError> {
        let mut hydration = LevelHydration::new(self.file, self.registry)?;
        hydration.ahead = self.ahead;
        hydration.part = true;
        while let HydrationProgress::More = hydration.step(world, std::time::Duration::MAX)? {}
        crate::scene::frames::sync_spaces(world);
        Ok(())
    }

    /// Whether the file holds the transform `object` gets, relative to its
    /// parent. Not in an old file, for an object under another.
    pub fn has_local_transform(&self, object: &SceneObject) -> bool {
        !self.world_space.contains(&object.id)
    }

    /// The camera saved under `editor.camera`, if any.
    pub fn editor_camera(&self) -> Option<EditorCamera> {
        editor_camera(&self.file.editor)
    }

    /// The level's own settings, as its file has them.
    pub fn world_settings(&self) -> &Value {
        &self.file.world_settings
    }

    /// Read the definitions of the classes now, so that hydrating this level,
    /// or a part of it, reads none, and ask what its components will about
    /// their assets ([`game_hooks::read_assets_ahead`]). Reads the disk.
    pub fn read_classes(&mut self) {
        self.registry.read_definitions();
        let records = self.component_records(&|_| true);
        let records: Vec<_> = records.values().flatten().collect();
        let classes: Vec<_> = records
            .iter()
            .filter(|record| record.class_name == pulsar_class::CLASS_INSTANCE)
            .filter_map(|record| pulsar_class::ClassInstance::from_json(&record.data))
            .filter_map(|instance| self.registry.definition_for(&instance))
            .collect();
        let of_classes = classes
            .iter()
            .flat_map(|class| class.prefab.components.iter())
            .map(|component| (component.class_name.as_str(), &component.data));
        let own = records
            .iter()
            .map(|record| (record.class_name.as_str(), &record.data));
        game_hooks::read_assets_ahead(&self.ahead, own.chain(of_classes));
    }

    /// Objects of classes stay in the world while the level streams, also those
    /// that say they may leave ([`pulsar_class::streaming_rule`]): someone else
    /// follows what their scripts do. For before the level is split.
    pub fn keep_classes_loaded(&mut self) {
        self.classes_stay = true;
    }

    /// The classes this level was prepared with.
    pub fn registry(&self) -> &pulsar_class::ClassRegistry {
        &self.registry
    }

    /// The file's objects, parents before children.
    pub fn objects(&self) -> &[SceneObject] {
        &self.file.objects
    }

    /// The component records hydration attaches to each object `wanted`
    /// selects, by object id.
    pub fn component_records(
        &self,
        wanted: &dyn Fn(&str) -> bool,
    ) -> HashMap<String, Vec<pulsar_scene_model::ComponentInstance>> {
        let mut persisted = persisted_components(&self.file.components);
        self.file
            .objects
            .iter()
            .filter(|obj| wanted(&obj.id))
            .map(|obj| {
                let records = take_component_records_of(&mut persisted, obj)
                    .into_iter()
                    .map(ComponentRecord::into_instance)
                    .collect();
                (obj.id.clone(), records)
            })
            .collect()
    }

    /// Change which objects the level has before it is hydrated (a saved
    /// game): `remove` leaves out the objects it selects, and `add` appends
    /// objects with their component records. An object whose parent was
    /// removed becomes a root object. An added object whose id the file has
    /// is skipped.
    pub fn patch_objects(
        &mut self,
        remove: &dyn Fn(&SceneObject) -> bool,
        add: Vec<(SceneObject, Value)>,
    ) {
        let file = Arc::make_mut(&mut self.file);
        file.objects.retain(|obj| !remove(obj));
        let mut present: HashSet<String> = file.objects.iter().map(|obj| obj.id.clone()).collect();
        for obj in &mut file.objects {
            if obj.parent.as_ref().is_some_and(|id| !present.contains(id)) {
                obj.parent = None;
            }
        }
        if !file.components.is_object() {
            file.components = Value::Object(Default::default());
        }
        for (obj, records) in add {
            if !present.insert(obj.id.clone()) {
                continue;
            }
            file.components[obj.id.as_str()] = records;
            file.objects.push(obj);
        }
    }

    /// Leave out the components that `drop` selects by their object's id and
    /// their class.
    pub fn drop_components(&mut self, drop: &dyn Fn(&str, &str) -> bool) {
        let persisted = persisted_components(&self.file.components);
        let mut left: Vec<(String, Value)> = Vec::new();
        for object in &self.file.objects {
            let mut records = component_records_of(&persisted, object);
            let had = records.len();
            records.retain(|record| !drop(&object.id, &record.class_name));
            if records.len() != had {
                let entries = records.into_iter().map(ComponentRecord::into_entry);
                left.push((object.id.clone(), entries.collect()));
            }
        }
        if left.is_empty() {
            return;
        }
        let file = Arc::make_mut(&mut self.file);
        if !file.components.is_object() {
            file.components = Value::Object(Default::default());
        }
        for (id, entries) in left {
            file.components[id.as_str()] = entries;
        }
    }

    /// This level's file with `prefix` before every object id, as a level that
    /// is shown under an object has them. Its component instances get ids made
    /// from `prefix` and their own ([`derived_instance_id`]): a world holds an
    /// instance id once, and the file may be shown any number of times.
    fn prefixed(&self, prefix: &str) -> SceneFile {
        let mut file = SceneFile::clone(&self.file);
        let prefixed = |id: &str| format!("{prefix}{id}");
        for obj in &mut file.objects {
            obj.id = prefixed(&obj.id);
            obj.parent = obj.parent.as_deref().map(prefixed);
        }
        if let Some(map) = file.components.as_object_mut() {
            for record in map.values_mut().filter_map(Value::as_array_mut).flatten() {
                if let Some(Value::String(id)) = record
                    .get_mut("data")
                    .and_then(|data| data.get_mut(INSTANCE_ID_KEY))
                {
                    *id = derived_instance_id(prefix, id);
                }
            }
            *map = std::mem::take(map)
                .into_iter()
                .map(|(id, value)| (prefixed(&id), value))
                .collect();
        }
        file.blueprint_bindings = std::mem::take(&mut file.blueprint_bindings)
            .into_iter()
            .map(|(id, bindings)| (prefixed(&id), bindings))
            .collect();
        file
    }

    /// Append the objects of `shown` as the display on the object `owner` shows
    /// them ([`crate::scene::sublevel_display`]), so this level says what both
    /// put into a world. For comparing, not for hydrating: a display brings its
    /// level in itself.
    pub fn append_shown(&mut self, owner: &str, shown: &PreparedLevelFile) {
        let prefix = crate::scene::sublevel_display::member_prefix(owner);
        let old = shown.world_space.iter().map(|id| format!("{prefix}{id}"));
        self.world_space.extend(old);
        let mut shown = shown.prefixed(&prefix);
        for obj in &mut shown.objects {
            obj.parent.get_or_insert_with(|| owner.to_owned());
        }
        let file = Arc::make_mut(&mut self.file);
        file.objects.append(&mut shown.objects);
        if !file.components.is_object() {
            file.components = Value::Object(Default::default());
        }
        if let (Value::Object(all), Value::Object(more)) = (&mut file.components, shown.components)
        {
            all.extend(more);
        }
    }

    /// Check, without a world, what hydrating this level would refuse: its
    /// version, its objects' ids and parent order, its frames' keys, its
    /// components' ids, and that every registered component's data decodes. A
    /// level switch calls it on the worker, so a level that cannot load leaves
    /// the one being played as it is. (Ids that something in a world has
    /// already are only checked by the hydration itself, and are no failure of
    /// one that [takes them](LevelHydration::taking_ids).) Slow for a large level: not for a frame thread.
    pub fn validate(&self) -> Result<(), RuntimeLevelError> {
        profiling::profile_scope!("runtime_level::validate");
        check_version(&version_string(&self.file.version))?;
        let nothing = World::new();
        let mut seen = HashSet::new();
        let mut frames = FramesRead::default();
        for obj in &self.file.objects {
            validate_object(&nothing, &mut seen, obj)?;
            frames.add(&nothing, &obj.id, &obj.name, &obj.props)?;
        }
        let mut persisted = persisted_components(&self.file.components);
        let mut component_ids = HashSet::new();
        for obj in &self.file.objects {
            for record in take_component_records_of(&mut persisted, obj) {
                let record = record.into_instance();
                if let Some(id) = pulsar_world_registry::instances::record_id(&record.data) {
                    if !component_ids.insert(id) {
                        return Err(RuntimeLevelError::ComponentHydration {
                            object_id: obj.id.clone(),
                            class_name: record.class_name,
                            message: format!("another component has its id {id}"),
                        });
                    }
                }
                pulsar_world_registry::instances::check_record(&record).map_err(|message| {
                    RuntimeLevelError::ComponentHydration {
                        object_id: obj.id.clone(),
                        class_name: record.class_name.clone(),
                        message,
                    }
                })?;
            }
        }
        Ok(())
    }

    /// Start hydrating this level a little at a time ([`LevelHydration`]), for
    /// a frame thread that can spend only a few milliseconds per frame.
    pub fn begin_hydration(self) -> Result<LevelHydration, RuntimeLevelError> {
        let mut hydration = LevelHydration::new(self.file, self.registry)?;
        hydration.ahead = self.ahead;
        Ok(hydration)
    }
}

/// Where a [`LevelHydration`] stands after a step.
pub enum HydrationProgress {
    /// Call `step` again (next frame).
    More,
    /// The level is in the world.
    Done(LevelExtras),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HydrationStage {
    Validate,
    Objects,
    Frames,
    Props,
    Components,
    Classes,
    Finish,
    Done,
}

/// How many class roots one expansion handles at once.
const CLASS_ROOTS_PER_UNIT: usize = 16;
/// One object whose components take this long to hydrate is reported.
const SLOW_OBJECT: std::time::Duration = std::time::Duration::from_millis(8);
/// How many objects one pass of the property stage covers.
const PROPS_PER_UNIT: usize = 128;

/// A level hydrated in bounded steps. Each [`step`](Self::step) does whole
/// units of work (one object spawned, one object's components attached, a
/// handful of class roots expanded) until its time budget is spent, then
/// returns, so a frame thread holds the world's write lock for a few
/// milliseconds at a time however large the level is. The world is partial
/// between steps: renderers show what has arrived, and gameplay must not tick
/// until [`HydrationProgress::Done`].
///
/// Hydrating all at once is this run with an unlimited budget
/// (`RuntimeLevel::hydrate_migrated`), so there is one implementation.
pub struct LevelHydration {
    file: Arc<SceneFile>,
    registry: pulsar_class::ClassRegistry,
    version: String,
    stage: HydrationStage,
    cursor: usize,
    spawned: Vec<Entity>,
    /// Stable ids validated so far (the duplicate check spans the whole file).
    seen: HashSet<String>,
    /// The rigid frames validated so far.
    frames: FramesRead,
    persisted: HashMap<String, Vec<ComponentRecord>>,
    roots: Vec<Entity>,
    extras: LevelExtras,
    /// Objects added to a level that is in the world already (a streaming
    /// cell): the rules a whole level is repaired by do not run.
    part: bool,
    /// The components of the placed classes are in the file.
    classes_built: bool,
    /// See [`Self::taking_ids`].
    takes_ids: bool,
    ahead: engine_fs::read_ahead::ReadAhead,
}

impl LevelHydration {
    /// Hydrate `file`, objects of the level that is in `world` already
    /// ([`crate::scene::level_streaming`]). A placed class in it has its
    /// components already, and nothing in it defines a space.
    pub(super) fn of_part(file: Arc<SceneFile>) -> Result<Self, RuntimeLevelError> {
        let mut hydration = Self::new(file, pulsar_class::ClassRegistry::default())?;
        hydration.part = true;
        hydration.classes_built = true;
        Ok(hydration)
    }

    /// The objects spawned so far.
    pub(super) fn spawned(&self) -> &[Entity] {
        &self.spawned
    }

    fn new(
        file: Arc<SceneFile>,
        registry: pulsar_class::ClassRegistry,
    ) -> Result<Self, RuntimeLevelError> {
        let version = version_string(&file.version);
        check_version(&version)?;
        let extras = LevelExtras {
            editor_camera: editor_camera(&file.editor),
        };
        Ok(Self {
            persisted: persisted_components(&file.components),
            file,
            registry,
            version,
            stage: HydrationStage::Validate,
            cursor: 0,
            spawned: Vec::new(),
            seen: HashSet::new(),
            frames: FramesRead::default(),
            roots: Vec::new(),
            extras,
            part: false,
            classes_built: false,
            takes_ids: false,
            ahead: Default::default(),
        })
    }

    /// Its objects and components have the ids of the file also where one in the
    /// world has one of them already, which gets another. For a game: what stays from
    /// level to level counts its ids from the start of the program, and so may
    /// have one that an earlier run gave to an object of the save.
    pub fn taking_ids(mut self) -> Self {
        self.takes_ids = true;
        self
    }

    /// How far along it is, 0 to 1 (by units of work, not time).
    pub fn fraction(&self) -> f32 {
        let objects = self.file.objects.len().max(1) as f32;
        match self.stage {
            HydrationStage::Validate => 0.0,
            HydrationStage::Objects => 0.3 * self.cursor as f32 / objects,
            HydrationStage::Frames | HydrationStage::Props => 0.3,
            HydrationStage::Components => 0.3 + 0.5 * self.cursor as f32 / objects,
            HydrationStage::Classes => 0.8 + 0.15 * self.cursor as f32 / objects,
            HydrationStage::Finish => 0.95,
            HydrationStage::Done => 1.0,
        }
    }

    /// Do units of work until `budget` is spent (always at least one, so a
    /// zero budget still makes progress). Validates before it changes the
    /// world, so a malformed level leaves nothing behind.
    pub fn step(
        &mut self,
        world: &mut World,
        budget: std::time::Duration,
    ) -> Result<HydrationProgress, RuntimeLevelError> {
        profiling::profile_scope!("level_hydration::step");
        let ahead = self.ahead.clone();
        let progress = ahead.during(|| self.work_until(world, budget));
        pulsar_scene_model::follow_indexes(world);
        progress
    }

    fn work_until(
        &mut self,
        world: &mut World,
        budget: std::time::Duration,
    ) -> Result<HydrationProgress, RuntimeLevelError> {
        let started = crate::clock::Instant::now();
        loop {
            match self.stage {
                HydrationStage::Validate => {
                    // Parent-before-child order is the format's own DFS
                    // guarantee (see `SceneFile::objects` doc), which is what
                    // spawning requires. One object a unit: a level of tens of
                    // thousands of objects is not one frame's work.
                    let Some(obj) = self.file.objects.get(self.cursor) else {
                        self.spawned.reserve(self.file.objects.len());
                        self.seen = HashSet::new();
                        self.advance(HydrationStage::Objects);
                        continue;
                    };
                    if self.takes_ids {
                        if let Some(holder) = world.entity_for(&obj.id) {
                            tracing::debug!(id = %obj.id, "An object that stays gets another id");
                            pulsar_scene_model::give_new_id(world, holder);
                        }
                    }
                    validate_object(world, &mut self.seen, obj)?;
                    if self.takes_ids && marks_frame(&obj.props) {
                        // Two ids can have one key.
                        if let Some(holder) = frame_of(world, frame_key(&obj.id)) {
                            pulsar_scene_model::give_new_id(world, holder);
                        }
                    }
                    self.frames.add(world, &obj.id, &obj.name, &obj.props)?;
                    self.cursor += 1;
                }
                HydrationStage::Objects => {
                    let Some(obj) = self.file.objects.get(self.cursor) else {
                        self.advance(HydrationStage::Frames);
                        continue;
                    };
                    profiling::profile_scope!("level_hydration::spawn_object");
                    self.spawned.push(spawn_file_object(world, obj)?);
                    self.cursor += 1;
                }
                HydrationStage::Frames => {
                    // A level saved before parent-relative transforms holds
                    // world-space values for parented objects: make them local,
                    // in place.
                    // (A format version that predates parent-relative
                    // transforms only; it converts parents and children
                    // together, so it is one unit.)
                    if hierarchy_transform::file_has_world_space_transforms(&self.version) {
                        profiling::profile_scope!("level_hydration::legacy_transforms");
                        hierarchy_transform::convert_legacy_world_transforms(world, &self.spawned);
                    }
                    self.advance(HydrationStage::Props);
                }
                HydrationStage::Props => {
                    // Rigid frames (an object prop) become frame components and
                    // the content-space tag follows its prop: per object, a
                    // chunk at a time. The frames' slots are allocated once, in
                    // the finish stage.
                    if self.cursor >= self.spawned.len() {
                        self.advance(HydrationStage::Components);
                        continue;
                    }
                    let end = (self.cursor + PROPS_PER_UNIT).min(self.spawned.len());
                    let chunk = &self.spawned[self.cursor..end];
                    crate::scene::frames::mark_frames_from_props(world, chunk);
                    for &entity in chunk {
                        crate::scene::partitions::apply_space_prop(world, entity);
                    }
                    self.cursor = end;
                }
                HydrationStage::Components => {
                    let Some(obj) = self.file.objects.get(self.cursor) else {
                        if self.classes_built {
                            self.advance(HydrationStage::Finish);
                            continue;
                        }
                        self.roots = self
                            .file
                            .objects
                            .iter()
                            .filter_map(|obj| world.entity_for(&obj.id))
                            .collect();
                        self.advance(HydrationStage::Classes);
                        continue;
                    };
                    self.cursor += 1;
                    let Some(entity) = world.entity_for(&obj.id) else {
                        continue;
                    };
                    let instances = component_records_of(&self.persisted, obj);
                    // Legacy shapes were migrated with the file
                    // (`pulsar_class::records`).
                    profiling::profile_scope!("level_hydration::components");
                    let unit_started = crate::clock::Instant::now();
                    if self.takes_ids {
                        take_component_ids(world, &instances);
                    }
                    hydrate_components(world, entity, &obj.id, &instances)?;
                    // One object's components are the smallest unit there is: one
                    // that outlasts the frame's budget is named, so it can be fixed
                    // where it is slow (its class's own hydration).
                    let took = unit_started.elapsed();
                    if took >= SLOW_OBJECT {
                        tracing::warn!(
                            object = %obj.id,
                            name = %obj.name,
                            classes = ?instances.iter().map(|record| record.class_name.as_str()).collect::<Vec<_>>(),
                            took_ms = took.as_secs_f64() * 1000.0,
                            "One object's components took longer than a frame's hydration budget"
                        );
                    }
                }
                HydrationStage::Classes => {
                    // Placed classes: rebuild each instance from the current
                    // class definition, then apply its overrides. Unresolved
                    // classes keep their ClassInstance and are only warned about.
                    if self.cursor >= self.roots.len() {
                        self.advance(HydrationStage::Finish);
                        continue;
                    }
                    profiling::profile_scope!("level_hydration::classes");
                    let end = (self.cursor + CLASS_ROOTS_PER_UNIT).min(self.roots.len());
                    let report = pulsar_class::world::expand_roots(
                        world,
                        &self.registry,
                        &self.roots[self.cursor..end],
                    );
                    for id in &report.unresolved {
                        tracing::warn!(object = %id, "Placed class instance has no class in this project");
                    }
                    self.cursor = end;
                }
                HydrationStage::Finish if self.part => self.advance(HydrationStage::Done),
                HydrationStage::Finish => {
                    // Plugin singleton rules are repaired on load; directional
                    // lights are unrestricted.
                    {
                        profiling::profile_scope!("level_hydration::enforce_rules");
                        crate::scene::level_rules::enforce_on_load(world);
                    }
                    // Components are hydrated now: everything that defines a
                    // space (a sublevel placement is a component) gets its slot.
                    {
                        profiling::profile_scope!("level_hydration::sync_spaces");
                        crate::scene::frames::sync_spaces(world);
                    }
                    // What the migration could not turn into a ClassInstance (a
                    // second class bound to one object) has no script instance
                    // any more.
                    for (stable_id, bindings) in &self.file.blueprint_bindings {
                        for binding in bindings {
                            tracing::warn!(
                                object = %stable_id,
                                class = %binding.class_name,
                                "Legacy script binding not migrated (one class per object); it does not run"
                            );
                        }
                    }
                    self.advance(HydrationStage::Done);
                }
                HydrationStage::Done => return Ok(HydrationProgress::Done(self.extras.clone())),
            }
            if started.elapsed() >= budget && self.stage != HydrationStage::Done {
                return Ok(HydrationProgress::More);
            }
        }
    }

    fn advance(&mut self, stage: HydrationStage) {
        self.stage = stage;
        self.cursor = 0;
    }
}

/// A scene loaded for runtime use: one shared SceneDB scene plus
/// the level-file extras gameplay cares about (editor camera seed).
pub struct RuntimeLevel {
    scene: SharedScene,
    extras: LevelExtras,
}

impl RuntimeLevel {
    /// Load and hydrate a level file. See the module doc for the hydration
    /// contract; call `engine_state::set_project_path` first so asset-
    /// resolving hydrates (`StaticMeshComponent`) can find project files.
    pub fn load(path: &Path) -> Result<Self, RuntimeLevelError> {
        Self::load_with_classes(path, &project_class_registry())
    }

    /// [`load`](Self::load) with an explicit class registry instead of the
    /// current project's (tools, tests).
    pub fn load_with_classes(
        path: &Path,
        registry: &pulsar_class::ClassRegistry,
    ) -> Result<Self, RuntimeLevelError> {
        let file = load_scene_file(path, registry)?;
        Self::from_scene_file_with_classes(file, registry)
    }
    /// Load a level file and hydrate it into an EXISTING world -- the
    /// one-world play-mode path: the tick loop's
    /// shared store is authoritative, so the level merges INTO it
    /// (additively; setup-time-registered actors survive) instead of the
    /// level constructing its own store. Duplicate stable ids between the
    /// file and live state are errors, never silent re-spawns.
    ///
    /// Returns the file's extras ([`LevelExtras`]: the editor camera). Call
    /// `engine_state::set_project_path` first so asset-resolving hydrates
    /// (`StaticMeshComponent`) can find project files and placed classes
    /// resolve against the project's classes.
    pub fn load_into(path: &Path, world: &mut World) -> Result<LevelExtras, RuntimeLevelError> {
        Self::load_into_with_classes(path, world, &project_class_registry())
    }

    /// [`load_into`](Self::load_into) with an explicit class registry
    /// (tools, tests).
    ///
    /// **Blocking**: it reads the file, waits for the level's assets (up to
    /// [`crate::scene::LEVEL_ASSET_WAIT`]) and loads sublevels inline. It is for
    /// headless runs, tools and tests. A host with a window or a UI uses
    /// [`prepare`](Self::prepare) on a worker and [`apply_prepared`](Self::apply_prepared)
    /// instead.
    pub fn load_into_with_classes(
        path: &Path,
        world: &mut World,
        registry: &pulsar_class::ClassRegistry,
    ) -> Result<LevelExtras, RuntimeLevelError> {
        let prepared = Self::prepare(path, registry)?;
        let editor_camera = prepared.editor_camera();
        Self::hydrate_migrated(prepared.file, world, registry)?;
        crate::scene::sublevel_display::sync_level_instances(world);
        crate::scene::resolve_level_assets(world);
        Ok(LevelExtras { editor_camera })
    }

    /// Read, parse and migrate a level file, and nothing else: no world, no
    /// lock, no asset work. This is the slow, I/O-bound half of a load, so
    /// it runs on a worker; [`apply_prepared`](Self::apply_prepared) is the
    /// half that touches the world.
    pub fn prepare(
        path: &Path,
        registry: &pulsar_class::ClassRegistry,
    ) -> Result<PreparedLevelFile, RuntimeLevelError> {
        profiling::profile_scope!("runtime_level::prepare");
        // Reading it migrated its classes.
        let file = load_scene_file(path, registry)?;
        Ok(PreparedLevelFile::new(file, registry))
    }

    /// [`prepare`](Self::prepare) of a level that is read already, such as
    /// [`level_files::read_in_part`] gives it; `path` is where it is from.
    pub fn prepare_value(
        level: Value,
        path: &Path,
        registry: &pulsar_class::ClassRegistry,
    ) -> Result<PreparedLevelFile, RuntimeLevelError> {
        let mut file = scene_file_of(level, path, registry)?;
        migrate_scene_file(&mut file, registry);
        Ok(PreparedLevelFile::new(file, registry))
    }

    /// A prepared level from an already-parsed file (tests).
    #[cfg(test)]
    fn prepare_from_file_for_test(
        mut file: SceneFile,
        registry: &pulsar_class::ClassRegistry,
    ) -> PreparedLevelFile {
        migrate_scene_file(&mut file, registry);
        PreparedLevelFile::new(file, registry)
    }

    /// [`prepare`](Self::prepare) against the current project's classes. The
    /// class scan reads the disk, so this too belongs on a worker.
    pub fn prepare_for_project(path: &Path) -> Result<PreparedLevelFile, RuntimeLevelError> {
        Self::prepare(path, &project_class_registry())
    }

    /// Hydrate a prepared level into `world`. Pure in-memory work: no file is
    /// read and no asset is waited for (the renderer's per-frame pump binds
    /// them as they finish), so it is safe under a world write lock on a
    /// frame thread. Sublevels are requested in the background
    /// ([`crate::scene::sublevel_display::sync_level_instances_deferred`]).
    pub fn apply_prepared(
        prepared: PreparedLevelFile,
        world: &mut World,
    ) -> Result<LevelExtras, RuntimeLevelError> {
        profiling::profile_scope!("runtime_level::apply_prepared");
        let editor_camera = prepared.editor_camera();
        let PreparedLevelFile {
            file,
            registry,
            ahead,
            ..
        } = prepared;
        ahead.during(|| Self::hydrate_migrated(file, world, &registry))?;
        crate::scene::sublevel_display::sync_level_instances_deferred(world);
        Ok(LevelExtras { editor_camera })
    }
    /// Instantiate a level file's objects **under** `parent`: the file's origin
    /// is `parent`'s origin, its top-level objects become `parent`'s children
    /// (their transforms are the file's own, relative to its origin), and every
    /// object id gets `id_prefix` so a level can be placed more than once. This
    /// is how a level instance is shown (`SubLevelDisplayComponent`).
    ///
    /// Returns every object this created, class-generated children included.
    /// Call `engine_state::set_project_path` first, as for [`load_into`].
    /// Assets resolve through the host's normal asset pump. This path mutates
    /// a live shared world, so it must never wait for asset workers.
    pub fn load_under(
        path: &Path,
        world: &mut World,
        parent: Entity,
        id_prefix: &str,
    ) -> Result<Vec<Entity>, RuntimeLevelError> {
        let prepared = Self::prepare_for_project(path)?;
        Self::apply_prepared_under(&prepared, world, parent, id_prefix)
    }

    /// [`load_under`](Self::load_under) from a level prepared on a worker
    /// ([`prepare`](Self::prepare)); the same prepared level can be placed any
    /// number of times.
    pub fn apply_prepared_under(
        prepared: &PreparedLevelFile,
        world: &mut World,
        parent: Entity,
        id_prefix: &str,
    ) -> Result<Vec<Entity>, RuntimeLevelError> {
        let registry = &prepared.registry;
        let file = prepared.prefixed(id_prefix);
        let top_level: Vec<String> = file
            .objects
            .iter()
            .filter(|obj| obj.parent.is_none())
            .map(|obj| obj.id.clone())
            .collect();

        let mut before: HashSet<Entity> = world.descendants_of(Some(parent)).into_iter().collect();
        before.insert(parent);
        Self::hydrate_migrated(Arc::new(file), world, registry)?;
        for id in top_level {
            if let Some(entity) = world.entity_for(&id) {
                // The file's transform is already relative to its origin.
                let _ = world.reparent(entity, Some(parent));
            }
        }
        Ok(world
            .descendants_of(Some(parent))
            .into_iter()
            .filter(|entity| !before.contains(entity))
            .collect())
    }

    /// Hydrate from an already-parsed [`SceneFile`] into a fresh store
    /// (import/legacy callers that get their JSON from somewhere other than
    /// disk).
    pub fn from_scene_file(file: SceneFile) -> Result<Self, RuntimeLevelError> {
        Self::from_scene_file_with_classes(file, &project_class_registry())
    }

    /// [`from_scene_file`](Self::from_scene_file) with an explicit class
    /// registry.
    pub fn from_scene_file_with_classes(
        file: SceneFile,
        registry: &pulsar_class::ClassRegistry,
    ) -> Result<Self, RuntimeLevelError> {
        let editor_camera = editor_camera(&file.editor);
        let mut scene = crate::scene::new_scene();
        Self::hydrate_scene_file(file, &mut scene.world, registry)?;
        crate::scene::sublevel_display::sync_level_instances(&mut scene.world);
        crate::scene::resolve_level_assets(&mut scene.world);
        let extras = LevelExtras { editor_camera };
        Ok(Self {
            scene: Arc::new(RwLock::new(scene)),
            extras,
        })
    }

    /// Shared hydration core: version gate + class migration + objects +
    /// components + class instances into `world`.
    fn hydrate_scene_file(
        mut file: SceneFile,
        world: &mut World,
        registry: &pulsar_class::ClassRegistry,
    ) -> Result<(), RuntimeLevelError> {
        migrate_scene_file(&mut file, registry);
        Self::hydrate_migrated(Arc::new(file), world, registry)
    }

    /// Hydrate a file that already went through [`migrate_scene_file`] (a
    /// prepared level), all at once: [`LevelHydration`] run to the end.
    fn hydrate_migrated(
        file: Arc<SceneFile>,
        world: &mut World,
        registry: &pulsar_class::ClassRegistry,
    ) -> Result<(), RuntimeLevelError> {
        let mut hydration = LevelHydration::new(file, registry.clone())?;
        loop {
            match hydration.step(world, std::time::Duration::MAX) {
                Ok(HydrationProgress::More) => {}
                Ok(HydrationProgress::Done(_)) => return Ok(()),
                Err(error) => {
                    // Leave no half-loaded objects in the world: they would
                    // have no parent and be saved with the open level.
                    for &entity in hydration.spawned().iter().rev() {
                        world.despawn_tree(entity);
                    }
                    return Err(error);
                }
            }
        }
    }

    /// The shared, authoritative scene. Renderers and the tick loop all clone
    /// this handle.
    pub fn scene(&self) -> SharedScene {
        Arc::clone(&self.scene)
    }

    /// The level's extras: the editor camera seed.
    pub fn extras(&self) -> &LevelExtras {
        &self.extras
    }

    /// Editor camera saved with the level, if any.
    pub fn editor_camera(&self) -> Option<EditorCamera> {
        self.extras.editor_camera
    }
}

/// One component instance record -- either parsed from the file's persisted
/// components array (which carries its own enabled flag) or converted from
/// `component_instances_from_props`'s `(index, class_name, data)` tuples
/// (where presence means enabled).
#[derive(Clone, Debug)]
pub(super) struct ComponentRecord {
    index: usize,
    pub(super) class_name: String,
    pub(super) data: Value,
    pub(super) enabled: bool,
    /// How far it was measured to go, in what the streaming made of a level
    /// ([`super::level_streaming`]).
    pub(super) reach: Option<HowFar>,
    /// Of a `ClassInstance`: the components of its class are there too, which
    /// only the streaming does.
    pub(super) is_built: bool,
}

impl ComponentRecord {
    pub(super) fn into_instance(self) -> pulsar_scene_model::ComponentInstance {
        pulsar_scene_model::ComponentInstance {
            class_name: self.class_name,
            enabled: self.enabled,
            data: self.data,
        }
    }

    /// Its entry in a level's `components`, as [`records_in`] reads it.
    pub(super) fn into_entry(self) -> Value {
        serde_json::json!({
            "index": self.index,
            "class_name": self.class_name,
            "enabled": self.enabled,
            "data": self.data,
        })
    }
}

fn load_scene_file(
    path: &Path,
    registry: &pulsar_class::ClassRegistry,
) -> Result<SceneFile, RuntimeLevelError> {
    let text = level_files::read_text(path).map_err(|e| RuntimeLevelError::Io {
        path: path.display().to_string(),
        message: e.to_string(),
    })?;
    let value = serde_json::from_str(&text).map_err(|e| RuntimeLevelError::Parse {
        path: path.display().to_string(),
        message: e.to_string(),
    })?;
    scene_file_of(value, path, registry)
}

fn scene_file_of(
    mut value: Value,
    path: &Path,
    registry: &pulsar_class::ClassRegistry,
) -> Result<SceneFile, RuntimeLevelError> {
    // Migrate on the raw JSON first: it still sees fields the typed
    // `SceneFile` drops (a `Blueprint` object type, a flat `script_asset`).
    let report = pulsar_class::migrate::migrate_level_value(&mut value, registry);
    if report.changed() {
        tracing::info!(
            path = %path.display(),
            script_components = report.script_components.len(),
            bindings = report.bindings.len(),
            "Migrated level classes to ClassInstance"
        );
    }
    serde_json::from_value(value).map_err(|error| RuntimeLevelError::Parse {
        path: path.display().to_string(),
        message: error.to_string(),
    })
}

/// Classes of the current project (`engine_state`'s project path); empty
/// when no project is set, which leaves every placed class unresolved.
pub(super) fn project_class_registry() -> pulsar_class::ClassRegistry {
    match engine_state::get_project_path() {
        Some(root) => pulsar_class::ClassRegistry::scan(Path::new(&root)),
        None => pulsar_class::ClassRegistry::default(),
    }
}

/// Run the class migration over an already-parsed file: its objects'
/// component lists, the top-level `components` section and
/// `blueprint_bindings`.
fn migrate_scene_file(file: &mut SceneFile, registry: &pulsar_class::ClassRegistry) {
    let objects: Vec<Value> = file
        .objects
        .iter()
        .map(|obj| {
            let mut entry = serde_json::json!({ "id": obj.id, "props": obj.props });
            if let Some(instances) = &obj.component_instances {
                entry["component_instances"] = instances.clone();
            }
            entry
        })
        .collect();
    let mut value = serde_json::json!({
        "objects": objects,
        "components": file.components,
        "blueprint_bindings": file.blueprint_bindings,
    });
    let report = pulsar_class::migrate::migrate_level_value(&mut value, registry);
    if !report.changed() {
        return;
    }
    let records = &report.records;
    if records.changed() {
        tracing::info!(
            plugins = records.plugins.len(),
            nested = records.nested.len(),
            stripped_props = records.stripped_props.len(),
            retired_fields = records.retired_fields.len(),
            upgraded = records.upgraded.len(),
            "Migrated legacy component records"
        );
    }
    if let Some(objects) = value.get("objects").and_then(Value::as_array) {
        for (obj, migrated) in file.objects.iter_mut().zip(objects) {
            if let Some(props) = migrated
                .get("props")
                .and_then(|p| serde_json::from_value(p.clone()).ok())
            {
                obj.props = props;
            }
            obj.component_instances = migrated.get("component_instances").cloned();
        }
    }
    file.components = value.get("components").cloned().unwrap_or(Value::Null);
    file.blueprint_bindings = value
        .get("blueprint_bindings")
        .and_then(|b| serde_json::from_value(b.clone()).ok())
        .unwrap_or_default();
}

/// The accepted level versions, as the editor's own loader
/// (`pulsar_scene_model::level_version`).
fn check_version(version: &str) -> Result<(), RuntimeLevelError> {
    pulsar_scene_model::level_version::check_level_version(version)
        .map_err(|_| RuntimeLevelError::UnsupportedVersion(version.to_owned()))
}

/// One object's component records: a persisted entry is authoritative,
/// including an explicit empty array (the object has no components), else the
/// records of its props.
pub(super) fn component_records_of(
    persisted: &HashMap<String, Vec<ComponentRecord>>,
    obj: &pulsar_scene::format::SceneObject,
) -> Vec<ComponentRecord> {
    match persisted.get(&obj.id) {
        Some(records) => records.clone(),
        None => component_records_of_props(obj),
    }
}

/// [`component_records_of`] for who asks once for each object.
fn take_component_records_of(
    persisted: &mut HashMap<String, Vec<ComponentRecord>>,
    obj: &pulsar_scene::format::SceneObject,
) -> Vec<ComponentRecord> {
    persisted
        .remove(&obj.id)
        .unwrap_or_else(|| component_records_of_props(obj))
}

fn component_records_of_props(obj: &pulsar_scene::format::SceneObject) -> Vec<ComponentRecord> {
    component_instances_from_props(&obj.props, obj.component_instances.as_ref())
        .into_iter()
        .map(|(index, class_name, data)| ComponentRecord {
            index,
            class_name,
            data,
            enabled: true,
            reach: None,
            is_built: false,
        })
        .collect()
}

pub(super) fn version_string(version: &Value) -> String {
    match version {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

/// The id a shown copy of a component instance has: the same from one load to
/// the next, and different for each `prefix`. FNV-1a, so that it does not
/// change with the toolchain (saved games name components by it).
fn derived_instance_id(prefix: &str, id: &str) -> String {
    const OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let hash = prefix
        .bytes()
        .chain([0])
        .chain(id.bytes())
        .fold(OFFSET, |hash, byte| {
            (hash ^ u128::from(byte)).wrapping_mul(PRIME)
        });
    pulsar_scene_model::ComponentInstanceId(hash).to_string()
}

/// Spawn one file-format object into the world, with its props and
/// component-instance JSON attached.
fn spawn_file_object(
    world: &mut World,
    obj: &pulsar_scene::format::SceneObject,
) -> Result<Entity, RuntimeLevelError> {
    let parse_error = |message: String| RuntimeLevelError::Parse {
        path: String::new(),
        message,
    };
    let parent = match &obj.parent {
        Some(parent_id) => Some(world.entity_for(parent_id).ok_or_else(|| {
            parse_error(format!(
                "object '{}' references parent '{}' before it is available",
                obj.id, parent_id
            ))
        })?),
        None => None,
    };
    let entity = world
        .spawn_object(SpawnObject {
            stable_id: Some(obj.id.clone()),
            name: obj.name.clone(),
            parent,
            transform: TransformValue {
                position: obj.world_position(),
                rotation: obj.world_rotation(),
                scale: obj.world_scale(),
            },
            visibility: Visibility {
                visible: obj.visible,
                locked: obj.locked,
            },
            object_type: object_type(obj.object_type),
        })
        .map_err(|error| parse_error(error.to_string()))?;
    if let Some(mut props) = world.get_mut::<RenderProps>(entity) {
        props.props = obj.props.clone();
    }
    Ok(entity)
}

/// `pulsar_scene`'s loader-facing object classification ->
/// `engine_backend`'s store-facing one.
pub(super) fn object_type(object_type: FileObjectType) -> ObjectType {
    match object_type {
        FileObjectType::Empty | FileObjectType::Unknown => ObjectType::Empty,
        FileObjectType::Folder => ObjectType::Folder,
        FileObjectType::Camera => ObjectType::Camera,
    }
}

/// Parse the editor's persisted components section:
/// `{ "<object_id>": [ { "class_name": ..., "data": ..., "enabled": ... } ] }`.
/// Lenient by design -- entries missing a class name are skipped; a missing
/// `enabled` flag means enabled (matching how the editor treats inline
/// instances).
pub(super) fn persisted_components(components: &Value) -> HashMap<String, Vec<ComponentRecord>> {
    let mut out = HashMap::new();
    let Some(map) = components.as_object() else {
        return out;
    };
    for (object_id, entries) in map {
        let Some(array) = entries.as_array() else {
            continue;
        };
        out.insert(object_id.clone(), records_in(array));
    }
    out
}

/// The components of one object of [`persisted_components`].
pub(super) fn records_in(entries: &[Value]) -> Vec<ComponentRecord> {
    let record = |(index, entry): (usize, &Value)| {
        Some(ComponentRecord {
            index: entry
                .get("index")
                .and_then(Value::as_u64)
                .map(|value| value as usize)
                .unwrap_or(index),
            class_name: entry.get("class_name")?.as_str()?.to_string(),
            data: entry.get("data").cloned().unwrap_or(Value::Null),
            enabled: entry
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            reach: entry
                .get(REACH_KEY)
                .and_then(|reach| HowFar::deserialize(reach).ok()),
            is_built: entry.get(BUILT_KEY) == Some(&Value::Bool(true)),
        })
    };
    entries.iter().enumerate().filter_map(record).collect()
}

fn validate_object(
    world: &World,
    seen: &mut HashSet<String>,
    obj: &pulsar_scene::format::SceneObject,
) -> Result<(), RuntimeLevelError> {
    if world.entity_for(&obj.id).is_some() || !seen.insert(obj.id.clone()) {
        return Err(RuntimeLevelError::Parse {
            path: String::new(),
            message: format!("duplicate stable id '{}'", obj.id),
        });
    }
    if let Some(parent) = &obj.parent {
        if !seen.contains(parent.as_str()) && world.entity_for(parent).is_none() {
            return Err(RuntimeLevelError::Parse {
                path: String::new(),
                message: format!(
                    "object '{}' references parent '{}' before it is available",
                    obj.id, parent
                ),
            });
        }
    }
    Ok(())
}
/// Attach `instances` to `entity` as component-instance entities, in order:
/// every record becomes its own instance, enabled
/// or not, with its stable id and parent link. A class this build does not
/// register is kept as an explicit unresolved payload; a registered class
/// whose data does not decode fails the load, naming the object and class.
fn hydrate_components(
    world: &mut World,
    entity: pulsar_scenedb::Entity,
    object_id: &str,
    instances: &[ComponentRecord],
) -> Result<(), RuntimeLevelError> {
    let records: Vec<pulsar_scene_model::ComponentInstance> = instances
        .iter()
        .cloned()
        .map(ComponentRecord::into_instance)
        .collect();
    let attached =
        pulsar_world_registry::attach_records(world, entity, &records).map_err(|error| {
            RuntimeLevelError::ComponentHydration {
                object_id: object_id.to_string(),
                class_name: String::new(),
                message: error.to_string(),
            }
        })?;
    for (record, instance) in records.iter().zip(attached) {
        let Some(unresolved) = world.get::<pulsar_scene_model::UnresolvedComponent>(instance)
        else {
            continue;
        };
        if pulsar_world_registry::component_id_for_class(&record.class_name).is_some() {
            return Err(RuntimeLevelError::ComponentHydration {
                object_id: object_id.to_string(),
                class_name: record.class_name.clone(),
                message: unresolved.reason.clone(),
            });
        }
    }
    Ok(())
}

/// Whatever has the id of one of `records` gets another ([`LevelHydration::taking_ids`]).
fn take_component_ids(world: &mut World, records: &[ComponentRecord]) {
    for record in records {
        let id = pulsar_world_registry::instances::record_id(&record.data);
        let holder = id.and_then(|id| pulsar_scene_model::attachments::instance_by_id(world, id));
        if let Some(holder) = holder {
            tracing::debug!(class = %record.class_name, "A component that stays gets another id");
            pulsar_scene_model::attachments::give_new_id(world, holder);
        }
    }
}

/// Read `editor.camera` out of a level file's editor section, if present.
fn editor_camera(editor: &Value) -> Option<EditorCamera> {
    let cam = editor.get("camera")?;
    let pos = cam.get("position")?.as_array()?;
    if pos.len() < 3 {
        return None;
    }
    Some(EditorCamera {
        position: [pos[0].as_f64()?, pos[1].as_f64()?, pos[2].as_f64()?],
        yaw: cam.get("yaw").and_then(Value::as_f64).unwrap_or(0.0) as f32,
        pitch: cam.get("pitch").and_then(Value::as_f64).unwrap_or(0.0) as f32,
    })
}

#[cfg(test)]
mod tests {
    use crate::scene::Transform;
    // A class of these tests has the marker of a language (a kernel crate's
    // tests never link a plugin).
    pulsar_language::submit_test_language!("test.graph", ["graph_save.json"]);

    use super::*;
    use crate::scene::StableId;

    const SAMPLE_LEVEL: &str = r#"{
        "version": "2.1",
        "objects": [
            {
                "id": "sun", "name": "Sun", "object_type": {"Light": "Point"},
                "transform": {"position": [1.0, 5.0, 2.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]},
                "parent": null, "visible": true, "locked": false, "props": {}
            },
            {
                "id": "group", "name": "Group", "object_type": "Folder",
                "transform": {"position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]},
                "parent": null, "visible": true, "locked": false, "props": {}
            },
            {
                "id": "cube", "name": "Cube", "object_type": {"Mesh": "Cube"},
                "transform": {"position": [4.0, 0.0, 0.0], "rotation": [0.0, 90.0, 0.0], "scale": [2.0, 2.0, 2.0]},
                "parent": "group", "visible": false, "locked": true, "props": {}
            }
        ],
        "components": {},
        "metadata": {},
        "editor": {"camera": {"position": [10.0, 20.0, 30.0], "yaw": 1.0, "pitch": -0.25}}
    }"#;

    fn sample_level() -> RuntimeLevel {
        let file: SceneFile = serde_json::from_str(SAMPLE_LEVEL).expect("sample parses");
        RuntimeLevel::from_scene_file(file).expect("sample hydrates")
    }

    /// A level saved before transforms were parent-relative keeps every object
    /// where it was; a current level's values are already local.
    #[test]
    fn legacy_world_space_transforms_load_as_parent_relative() {
        let level = |version: &str| {
            let json = format!(
                r#"{{
                "version": "{version}",
                "objects": [
                    {{"id": "group", "name": "Group", "object_type": "Folder",
                      "transform": {{"position": [10.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]}},
                      "parent": null, "visible": true, "locked": false, "props": {{}}}},
                    {{"id": "cube", "name": "Cube", "object_type": {{"Mesh": "Cube"}},
                      "transform": {{"position": [11.0, 2.0, 3.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]}},
                      "parent": "group", "visible": true, "locked": false, "props": {{}}}}
                ],
                "components": {{}}, "metadata": {{}}
            }}"#
            );
            let file: SceneFile = serde_json::from_str(&json).expect("parses");
            RuntimeLevel::from_scene_file(file).expect("hydrates")
        };
        let local_of_cube = |level: &RuntimeLevel| {
            let scene = level.scene();
            let scene = scene.read();
            let cube = scene.world.entity_for("cube").unwrap();
            scene.world.get::<Transform>(cube).unwrap().load().position
        };
        assert_eq!(
            local_of_cube(&level("2.1")),
            [1.0, 2.0, 3.0],
            "2.1 held world values"
        );
        assert_eq!(
            local_of_cube(&level("2.2")),
            [11.0, 2.0, 3.0],
            "2.2 holds local values"
        );
    }

    /// Objects land in the shared store with transforms/hierarchy/
    /// visibility intact -- one copy of state, owned by SceneDB.
    #[test]
    fn load_hydrates_objects_hierarchy_and_visibility_into_the_store() {
        let level = sample_level();
        let scene = level.scene();
        let scene = scene.read();
        let world = &scene.world;

        let sun = world.entity_for("sun").expect("sun loaded");
        assert_eq!(
            world.get::<Transform>(sun).unwrap().load().position,
            [1.0, 5.0, 2.0]
        );
        assert!(world.get::<Visibility>(sun).unwrap().visible);

        let cube = world.entity_for("cube").expect("cube loaded");
        assert_eq!(
            *world.get::<Visibility>(cube).unwrap(),
            Visibility {
                visible: false,
                locked: true
            }
        );
        let group = world.entity_for("group").unwrap();
        assert_eq!(world.parent_of(cube), Some(group));
        assert_eq!(world.children_of(Some(group)), vec![cube]);
    }

    /// A zero budget still advances one unit per step, the world is partial in
    /// between (what a frame thread shows while the level arrives), and the
    /// result is the level a single-shot load builds.
    #[test]
    fn stepped_hydration_makes_progress_and_matches_a_single_shot() {
        let file: SceneFile = serde_json::from_str(SAMPLE_LEVEL).expect("sample parses");
        let registry = pulsar_class::ClassRegistry::default();
        let mut world = crate::scene::new_scene().world;
        let mut hydration = RuntimeLevel::prepare_from_file_for_test(file, &registry)
            .begin_hydration()
            .expect("begins");

        let mut steps = 0;
        let mut seen_partial = false;
        let extras = loop {
            steps += 1;
            assert!(steps < 100, "hydration never finished");
            match hydration
                .step(&mut world, std::time::Duration::ZERO)
                .expect("steps")
            {
                HydrationProgress::More => {
                    seen_partial |=
                        world.entity_for("sun").is_some() && world.entity_for("cube").is_none();
                }
                HydrationProgress::Done(extras) => break extras,
            }
        };
        assert!(steps > 3, "work was split into units, got {steps} steps");
        assert!(seen_partial, "objects arrive before the whole level does");
        assert!(extras.editor_camera.is_some());

        let whole = sample_level();
        let whole = whole.scene();
        let whole = whole.read();
        for id in ["sun", "group", "cube"] {
            let stepped = world.entity_for(id).expect("stepped has it");
            let single = whole.world.entity_for(id).unwrap();
            assert_eq!(
                world.get::<Transform>(stepped).unwrap().load().position,
                whole
                    .world
                    .get::<Transform>(single)
                    .unwrap()
                    .load()
                    .position
            );
        }
        let cube = world.entity_for("cube").unwrap();
        assert_eq!(world.parent_of(cube), world.entity_for("group"));
    }

    /// Nothing of the level comes in, and the message names both.
    #[test]
    fn two_frames_with_one_key_do_not_load() {
        let mut file: SceneFile = serde_json::from_str(SAMPLE_LEVEL).expect("sample parses");
        // Two ids with one FNV-1a hash.
        for (object, id) in [(0, "8yn0iYCKYHlIj4-BwPqk"), (2, "GReLUrM4wMqfg9yzV3KQ")] {
            file.objects[object].id = id.to_string();
            let mark = crate::scene::frames::FRAME_PROP.to_string();
            file.objects[object].props.insert(mark, Value::Bool(true));
        }
        let registry = pulsar_class::ClassRegistry::default();
        let prepared = RuntimeLevel::prepare_from_file_for_test(file, &registry);
        let mut world = crate::scene::new_scene().world;
        let on_worker = prepared.validate().unwrap_err();
        let in_world = prepared.add_to(&mut world).unwrap_err();
        for error in [on_worker, in_world] {
            let error = error.to_string();
            assert!(error.contains("Sun") && error.contains("Cube"), "{error}");
        }
        assert!(world.entity_for("group").is_none());
    }

    #[test]
    fn editor_camera_is_extracted_when_present() {
        let level = sample_level();
        assert_eq!(
            level.editor_camera(),
            Some(EditorCamera {
                position: [10.0, 20.0, 30.0],
                yaw: 1.0,
                pitch: -0.25
            })
        );
    }

    #[test]
    fn unsupported_versions_are_rejected() {
        let json = SAMPLE_LEVEL.replace("\"version\": \"2.1\"", "\"version\": \"9.9\"");
        let file: SceneFile = serde_json::from_str(&json).unwrap();
        // `.err().unwrap()` rather than `.unwrap_err()` -- the latter needs
        // `RuntimeLevel: Debug` (the `Ok` type), which it doesn't implement
        // (it holds a `SceneDb`, which doesn't either).
        assert_eq!(
            RuntimeLevel::from_scene_file(file).err().unwrap(),
            RuntimeLevelError::UnsupportedVersion("9.9".into())
        );
    }

    /// Stable ids survive exactly as authored (save/load identity), unlike
    /// raw Entity bits.
    #[test]
    fn stable_ids_round_trip_as_authored() {
        let level = sample_level();
        let scene = level.scene();
        let scene = scene.read();
        let world = &scene.world;
        let cube = world.entity_for("cube").unwrap();
        assert_eq!(
            world.get::<StableId>(cube).map(|s| s.0.clone()),
            Some("cube".into())
        );
    }

    /// Legacy `blueprint_bindings` are read only through the class
    /// migration: a binding becomes the object's `ClassInstance`, with its
    /// overrides as variable overrides, which the script driver follows.
    /// Nothing is left for hosts to apply.
    #[test]
    fn legacy_blueprint_bindings_load_as_class_instances() {
        let project = tempfile::tempdir().unwrap();
        let class_dir = project.path().join("src").join("classes").join("TickProbe");
        std::fs::create_dir_all(&class_dir).unwrap();
        std::fs::write(class_dir.join("graph_save.json"), "{}").unwrap();
        let registry = pulsar_class::ClassRegistry::scan(project.path());

        let mut file: SceneFile = serde_json::from_str(SAMPLE_LEVEL).expect("sample parses");
        file.blueprint_bindings.insert(
            "cube".to_string(),
            vec![pulsar_scene::BlueprintBinding {
                class_name: "TickProbe".to_string(),
                overrides: [("speed".to_string(), serde_json::json!(2.5))].into(),
            }],
        );
        let level = RuntimeLevel::from_scene_file_with_classes(file, &registry)
            .expect("bound shape hydrates");
        assert!(level.editor_camera().is_some(), "camera extras unchanged");
        let scene = level.scene();
        let scene = scene.read();
        let cube = scene.world.entity_for("cube").unwrap();
        let instance = pulsar_class::world::class_instance_of(&scene.world, cube)
            .expect("binding migrated to a ClassInstance");
        assert_eq!(instance.class_name, "TickProbe");
        assert_eq!(instance.class, registry.by_name("TickProbe").unwrap().id);
        assert_eq!(instance.variable_overrides["speed"], serde_json::json!(2.5));
    }
}
