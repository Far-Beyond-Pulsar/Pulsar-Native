//! `.level` file save/load, straight between the world and the file format.

use anyhow::Context as _;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;
use level_files::{ClosedRegions, RegionSize};
use pulsar_class::{ClassId, ClassInstance, ClassRegistry};
use pulsar_scenedb::World;

use super::arrival::Arriving;
use super::classes::{self, project_registry, HeldClass};
use super::split_files::ClosedObject;
use super::{ComponentInstance, ObjectId, SceneObjectData};

use engine_backend::scene::classes::rebuild_class_instance_from;
use engine_backend::scene::hierarchy_transform;
use engine_backend::scene::level_streaming::{layers, placeless};
use engine_backend::scene::{SceneWorldExt, SiblingIndex};

use super::components::{get_components, replace_components};
use super::objects::{add_object, clear, get_all_objects};
use super::{LevelEditorCameraState, LevelEditorFileState, LevelFile, LevelMetadata};
use crate::state::level_cameras;
use crate::world_settings_data::{values_of_new_level, WorldSettingsData};

/// Serialize the scene to a JSON level file.
pub fn save_to_file<P: AsRef<Path>>(world: &World, path: P) -> Result<(), String> {
    save_to_file_with_editor_camera(world, path, None)
}

/// Serialize the scene to a JSON level file, optionally persisting editor camera state.
pub fn save_to_file_with_editor_camera<P: AsRef<Path>>(
    world: &World,
    path: P,
    editor_camera: Option<LevelEditorCameraState>,
) -> Result<(), String> {
    let settings = read_existing_world_settings(path.as_ref());
    save_with_classes_and_settings(world, path, editor_camera, settings, &project_registry())
}

/// Save a level with an explicit snapshot of its world settings.
pub fn save_to_file_with_settings<P: AsRef<Path>>(
    world: &World,
    path: P,
    editor_camera: Option<LevelEditorCameraState>,
    world_settings: WorldSettingsData,
) -> Result<(), String> {
    save_with_classes_and_settings(
        world,
        path,
        editor_camera,
        world_settings,
        &project_registry(),
    )
}

/// The objects and component lists a save writes.
///
/// Placed classes are saved by reference: a class root keeps its
/// `ClassInstance` with overrides recomputed against the current class
/// defaults (only the differences), plus any component the user added;
/// the components built from class slots and the generated child objects
/// are left out, since loading rebuilds them from the class. User objects
/// parented under a generated child are saved under its nearest saved
/// ancestor, at the same place in the world.
pub(crate) fn level_contents(
    world: &World,
    registry: &ClassRegistry,
) -> (
    Vec<SceneObjectData>,
    HashMap<ObjectId, Vec<ComponentInstance>>,
) {
    contents_of(world, get_all_objects(world), |id| {
        classes::current_overrides(world, id, registry)
    })
}

/// [`level_contents`] of the objects `all` alone. `overrides` gives the class
/// reference of a placed class.
pub(super) fn contents_of(
    world: &World,
    all: Vec<SceneObjectData>,
    overrides: impl Fn(&str) -> Option<ClassInstance>,
) -> (
    Vec<SceneObjectData>,
    HashMap<ObjectId, Vec<ComponentInstance>>,
) {
    let generated: HashSet<ObjectId> = all
        .iter()
        .filter(|obj| {
            classes::is_generated_child(world, &obj.id)
                || super::objects::is_instance_member(world, &obj.id)
        })
        .map(|obj| obj.id.clone())
        .collect();
    let parent_of: HashMap<ObjectId, Option<ObjectId>> = all
        .iter()
        .map(|obj| (obj.id.clone(), obj.parent.clone()))
        .collect();
    let mut objects = Vec::with_capacity(all.len());
    let mut components = HashMap::new();
    for mut obj in all {
        if generated.contains(&obj.id) {
            continue;
        }
        if let Some(made) = obj.parent.clone().filter(|p| generated.contains(p)) {
            while let Some(parent) = obj.parent.clone().filter(|p| generated.contains(p)) {
                obj.parent = parent_of.get(&parent).cloned().flatten();
            }
            // Where it is, as its new parent sees it. The same numbers when
            // both parents are in one place: converting would round them.
            let place = |id: &str| {
                let entity = world.entity_for(id)?;
                hierarchy_transform::world_transform_of(world, entity)
            };
            let moved = place(&made) != obj.parent.as_deref().and_then(place);
            if let Some(pose) = place(&obj.id).filter(|_| moved) {
                let parent = obj.parent.as_deref().and_then(|p| world.entity_for(p));
                obj.transform = hierarchy_transform::local_for_world(world, parent, &pose).into();
            }
        }
        obj.children.retain(|child| !generated.contains(child));
        let mut list = get_components(world, &obj.id);
        if classes::is_class_root(world, &obj.id) {
            let overrides = overrides(&obj.id);
            list.retain(|c| c.data.get(pulsar_class::SLOT_ID_KEY).is_none());
            for component in &mut list {
                if component.class_name == pulsar_class::CLASS_INSTANCE {
                    if let Some(instance) = &overrides {
                        component.data = instance.to_value();
                    }
                    // Only the class reference and overrides are data here.
                    if let Some(map) = component.data.as_object_mut() {
                        map.retain(|key, _| !key.starts_with("__"));
                    }
                }
            }
            // The persisted list is authoritative; don't duplicate the
            // class's component data inline.
            obj.component_instances = None;
            obj.props.remove("script_asset");
        }
        components.insert(obj.id.clone(), list);
        objects.push(obj);
    }
    (objects, components)
}

/// [`save_to_file_with_editor_camera`] with an explicit class registry.
#[cfg(test)]
pub(crate) fn save_with_classes<P: AsRef<Path>>(
    world: &World,
    path: P,
    editor_camera: Option<LevelEditorCameraState>,
    registry: &ClassRegistry,
) -> Result<(), String> {
    let settings = read_existing_world_settings(path.as_ref());
    save_with_classes_and_settings(world, path, editor_camera, settings, registry)
}

pub(crate) fn save_with_classes_and_settings<P: AsRef<Path>>(
    world: &World,
    path: P,
    editor_camera: Option<LevelEditorCameraState>,
    world_settings: WorldSettingsData,
    registry: &ClassRegistry,
) -> Result<(), String> {
    write_level(
        snapshot_level(world, registry, editor_camera, world_settings),
        path.as_ref(),
    )
}

fn read_existing_world_settings(path: &Path) -> WorldSettingsData {
    // The header is enough of a split level.
    virtual_fs::read_file(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|mut value| {
            WorldSettingsData::migrate_level(&mut value);
            value.get("world_settings").cloned()
        })
        .and_then(|settings| serde_json::from_value(settings).ok())
        .unwrap_or_default()
}

/// Everything a save needs from the world, captured in one pass.
///
/// Saving is split so the world is only needed for this snapshot: taking it
/// is pure in-memory work under the scene lock, while [`write_level`] (reading
/// the existing file, serializing, writing) needs no world and can run on any
/// thread with the lock released. See `ui::save`.
pub struct LevelSnapshot {
    objects: Vec<SceneObjectData>,
    components: HashMap<ObjectId, Vec<ComponentInstance>>,
    /// Resolved class name of each placed class instance, keyed by object id,
    /// for deciding which legacy blueprint bindings still need carrying over.
    class_names: HashMap<ObjectId, String>,
    editor_camera: Option<LevelEditorCameraState>,
    world_settings: WorldSettingsData,
    /// The plugins' editor data by key ([`crate::extend::EditorData`]).
    /// None for world-only saves, which preserve the file's.
    pub editor_data: Option<std::collections::BTreeMap<String, serde_json::Value>>,
    /// The files of the level, when it is split and this is a save of the
    /// level itself. A copy is one file.
    pub split: Option<super::split_files::Handle>,
    /// The files of the level this is a copy of: it gets the regions that are
    /// not open too.
    pub copy_of: Option<super::split_files::Handle>,
    /// It is a save of a level in one file where that is, and not one that
    /// replaces another level: refused when somebody has split it.
    pub in_one_file: bool,
    /// The file of the level, when it is in one and this is a save of the level
    /// itself: what it holds is known from then on.
    pub(crate) file: Option<super::one_file::Handle>,
    /// Held until it is written: no region opens or closes in between, which
    /// would make an object of the files look deleted.
    pub saving: Option<std::sync::Arc<()>>,
    /// Of a split level.
    places: super::split_files::Places,
}

/// Capture what [`write_level`] writes. `registry` should be the project's
/// classes (`classes::project_registry`, which scans the disk -- take it
/// before locking the world).
pub fn snapshot_level(
    world: &World,
    registry: &ClassRegistry,
    editor_camera: Option<LevelEditorCameraState>,
    world_settings: WorldSettingsData,
) -> LevelSnapshot {
    profiling::profile_scope!("scene_edit::snapshot_level");
    let (objects, components) = level_contents(world, registry);
    let class_names = objects
        .iter()
        .filter_map(|obj| {
            let instance = classes::class_instance(world, &obj.id)?;
            let name = registry
                .resolve(&instance)
                .map(|entry| entry.name.clone())
                .unwrap_or(instance.class_name);
            Some((obj.id.clone(), name))
        })
        .collect();
    LevelSnapshot {
        objects,
        components,
        class_names,
        editor_camera,
        world_settings,
        editor_data: None,
        split: None,
        copy_of: None,
        in_one_file: false,
        file: None,
        saving: None,
        places: super::split_files::places(world),
    }
}

/// Why a level that is open as one file is not saved.
pub(crate) const SPLIT_BY_OTHERS: &str =
    "Another program or window split the level into regions. Open it again, or \
     use Save As under another name to keep yours.";

/// Write a snapshot to `path`. Needs no world or lock.
pub fn write_level(snapshot: LevelSnapshot, path: &Path) -> Result<(), String> {
    profiling::profile_scope!("scene_edit::write_level");
    let LevelSnapshot {
        objects,
        components,
        class_names,
        editor_camera,
        world_settings,
        editor_data,
        split,
        copy_of,
        in_one_file,
        file,
        saving: _saving,
        places,
    } = snapshot;
    if let Some(parent_dir) = path.parent() {
        virtual_fs::create_dir_all(parent_dir)
            .map_err(|e| format!("Failed to create {}: {e:#}", parent_dir.display()))?;
    }
    let now = chrono::Utc::now().to_rfc3339();
    // Read the existing file once: its editor camera is preserved when no fresh
    // camera state was supplied, and its blueprint-binding section always
    // rides along (the editor cannot author it yet, but a re-save must never
    // destroy it).
    let existing_json = virtual_fs::read_file(path)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .map(super::split_files::header_as_level);
    let existing_file = existing_json
        .as_deref()
        .and_then(|json| serde_json::from_str::<LevelFile>(json).ok());
    if let Some(json) = &existing_json {
        keep_older_format(path, json, existing_file.as_ref(), &components)?;
    }
    let mut editor = existing_file.as_ref().and_then(|file| file.editor.clone());
    if let Some(camera) = editor_camera.clone() {
        editor.get_or_insert_with(Default::default).camera = Some(camera);
    }
    if let Some(editor_data) = editor_data {
        editor
            .get_or_insert_with(Default::default)
            .plugins
            .extend(editor_data);
    }
    // Legacy `blueprint_bindings` are no longer written: loading migrates
    // them to `ClassInstance`. Only entries the migration could not express
    // (a second class bound to one object) are carried over, so a re-save
    // never destroys them.
    // A re-save keeps when the level was first created; only `modified`
    // is now.
    let created = existing_file
        .as_ref()
        .map(|file| file.metadata.created.clone())
        .filter(|created| !created.is_empty())
        .unwrap_or_else(|| now.clone());
    let preserved_bindings = existing_file
        .map(|file| unmigrated_bindings(&class_names, file.blueprint_bindings))
        .unwrap_or_default();
    // Each component's data says which version of its class wrote it.
    let mut components = components;
    for component in components.values_mut().flatten() {
        pulsar_class::records::stamp_version(&component.class_name, &mut component.data);
    }
    let level_file = LevelFile {
        version: engine_backend::scene::hierarchy_transform::PARENT_RELATIVE_FILE_VERSION.into(),
        objects,
        components,
        blueprint_bindings: preserved_bindings,
        metadata: LevelMetadata {
            created,
            modified: now,
            editor_version: env!("CARGO_PKG_VERSION").into(),
        },
        world_settings: match split {
            Some(_) => world_settings,
            None => world_settings.of_one_file(),
        },
        editor,
    };
    if let Some(split) = split {
        super::split_files::save(&split, path, &level_file, places)?;
        // Its files are everybody's, and have no camera.
        if let Some(camera) = editor_camera {
            level_cameras::remember(path, camera);
        }
        tracing::info!("Scene saved to: {} and its objects", path.display());
        return Ok(());
    }
    let json = match copy_of {
        Some(files) => serde_json::to_string_pretty(&super::split_files::with_closed_regions(
            &files,
            &level_file,
            places,
        )?),
        None => serde_json::to_string_pretty(&level_file),
    };
    let json =
        json.map_err(|e| format!("Failed to serialize the level {}: {e}", path.display()))?;
    // Staged and renamed into place: a crash or a full disk mid-write must
    // not leave the level (the only copy of it) empty or truncated.
    super::one_file::save(file.as_ref(), path, json.as_bytes(), in_one_file)?;

    tracing::info!("Scene saved to: {}", path.display());
    Ok(())
}

/// Before a save puts a class older editors cannot read
/// (`pulsar_class::records::NewerFormatClassRegistration`) into a level file
/// that has none, copy the file as it is to `<file>.bak`. One copy a level,
/// the first; an existing one is kept (`docs/public/docs/engine-dev/foundations/disk-usage.md`). A copy that
/// cannot be made stops the save. `existing` is `None` for a file this editor
/// does not parse, which is then copied too. The header of a split level is not:
/// it has none of the objects, and editors that do not know it refuse it.
fn keep_older_format(
    path: &Path,
    json: &str,
    existing: Option<&LevelFile>,
    saving: &HashMap<ObjectId, Vec<ComponentInstance>>,
) -> Result<(), String> {
    use pulsar_class::records::any_newer_format_class;
    fn class_names(
        components: &HashMap<ObjectId, Vec<ComponentInstance>>,
    ) -> impl Iterator<Item = &str> {
        components
            .values()
            .flatten()
            .map(|component| component.class_name.as_str())
    }
    let is_header = existing.is_some_and(|file| file.version == level_files::SPLIT_VERSION);
    if is_header || !any_newer_format_class(class_names(saving)) {
        return Ok(());
    }
    let already_newer = existing.is_some_and(|file| {
        any_newer_format_class(class_names(&file.components))
            || any_newer_format_class(
                file.objects
                    .iter()
                    .filter_map(|object| object.component_instances.as_ref()?.as_array())
                    .flatten()
                    .filter_map(|component| component.get("class_name")?.as_str()),
            )
    });
    if already_newer {
        return Ok(());
    }
    let Some(name) = path.file_name() else {
        return Ok(());
    };
    let mut name = name.to_os_string();
    name.push(".bak");
    let backup = path.with_file_name(name);
    if virtual_fs::exists(&backup)
        .map_err(|e| format!("Failed to look for {}: {e:#}", backup.display()))?
    {
        return Ok(());
    }
    virtual_fs::write_file_atomically(&backup, json.as_bytes()).map_err(|e| {
        let (level, backup) = (path.display(), backup.display());
        format!("Failed to back up {level} to {backup} before rewriting it: {e:#}")
    })?;
    tracing::info!("Kept the level as it was in {}", backup.display());
    Ok(())
}

/// Bindings of `bindings` not represented by a `ClassInstance` of the same
/// class on the bound object.
///
/// `class_names` is each placed instance's resolved class name
/// ([`LevelSnapshot::class_names`]).
fn unmigrated_bindings(
    class_names: &HashMap<ObjectId, String>,
    mut bindings: pulsar_scene::BlueprintBindings,
) -> pulsar_scene::BlueprintBindings {
    for (stable_id, entries) in bindings.iter_mut() {
        let Some(class_name) = class_names.get(stable_id.as_str()) else {
            // Object gone, or never migrated: nothing represents it.
            continue;
        };
        entries.retain(|binding| &binding.class_name != class_name);
    }
    bindings.retain(|_, entries| !entries.is_empty());
    bindings
}

/// Report component data of a registered class that does not decode even
/// after the load migrations. The editor keeps it as an unresolved payload
/// (so saving loses nothing and it can be fixed by hand); the runtime
/// refuses such a level, so it is a warning here, never silent.
fn report_invalid_known_data(world: &World, path: &Path) {
    // Classes this build does not register, with how many components name each.
    let mut unknown: BTreeMap<String, usize> = BTreeMap::new();
    for (instance, (meta, unresolved)) in world.query::<(
        &engine_backend::scene::attachments::ComponentMeta,
        &engine_backend::scene::attachments::UnresolvedComponent,
    )>() {
        if pulsar_world_registry::component_id_for_class(&meta.class_name).is_none() {
            *unknown.entry(meta.class_name.to_string()).or_default() += 1;
            continue;
        }
        let object = engine_backend::scene::attachments::owner_of(world, instance)
            .and_then(|owner| world.stable_id_of(owner))
            .map(|id| id.to_string())
            .unwrap_or_default();
        tracing::warn!(
            object = %object,
            class = %meta.class_name,
            path = %path.display(),
            "Component data is invalid for its class and was kept unresolved (the runtime will refuse this level): {}",
            unresolved.reason
        );
    }
    for (class, count) in unknown {
        tracing::warn!(
            class = %class,
            count,
            path = %path.display(),
            "Component class is not registered (its plugin is disabled, or the class no longer exists): its components were kept as saved and do nothing"
        );
    }
}

/// Say what the load-time record migrations changed (`pulsar_class::records`).
pub(crate) fn log_record_migrations(
    records: &pulsar_class::records::RecordMigrations,
    path: &Path,
) {
    for (id, what) in &records.plugins {
        tracing::info!(object = %id, path = %path.display(), "{what}");
    }
    for (id, class) in &records.nested {
        tracing::info!(object = %id, class = %class, path = %path.display(), "Rewrote flat component data to the class's shape");
    }
    for (id, keys) in &records.stripped_props {
        tracing::info!(object = %id, path = %path.display(), ?keys, "Removed component copies from object props");
    }
    for (id, class, fields) in &records.retired_fields {
        tracing::info!(object = %id, class = %class, path = %path.display(), ?fields, "Removed retired component fields");
    }
}

/// Load a scene from a JSON level file (replaces the current scene).
pub fn load_from_file<P: AsRef<Path>>(world: &mut World, path: P) -> anyhow::Result<()> {
    load_from_file_with_editor_camera(world, path).map(|_| ())
}

/// Load a scene from a JSON level file and return any persisted editor camera state.
pub fn load_from_file_with_editor_camera<P: AsRef<Path>>(
    world: &mut World,
    path: P,
) -> anyhow::Result<Option<LevelEditorCameraState>> {
    load_from_file_with_editor_camera_and_settings(world, path).map(|(camera, _)| camera)
}

/// Load a scene and return its persisted editor camera and world settings.
pub fn load_from_file_with_editor_camera_and_settings<P: AsRef<Path>>(
    world: &mut World,
    path: P,
) -> anyhow::Result<(Option<LevelEditorCameraState>, WorldSettingsData)> {
    load_with_classes_and_settings(world, path, &project_registry())
}

/// Load all per-level authoring state as well as the world.
pub fn load_from_file_with_editor_state<P: AsRef<Path>>(
    world: &mut World,
    path: P,
) -> anyhow::Result<(LevelEditorFileState, WorldSettingsData)> {
    load_with_classes_and_editor_state(world, path, &project_registry())
}

/// [`load_from_file_with_editor_camera`] with an explicit class registry.
///
/// Old class references are migrated first (`ScriptComponent` class paths
/// and `blueprint_bindings` become `ClassInstance`), then every placed class
/// is rebuilt from its current definition with its overrides applied.
#[cfg(test)]
pub(crate) fn load_with_classes<P: AsRef<Path>>(
    world: &mut World,
    path: P,
    registry: &ClassRegistry,
) -> anyhow::Result<Option<LevelEditorCameraState>> {
    load_with_classes_and_settings(world, path, registry).map(|(camera, _)| camera)
}

pub(crate) fn load_with_classes_and_settings<P: AsRef<Path>>(
    world: &mut World,
    path: P,
    registry: &ClassRegistry,
) -> anyhow::Result<(Option<LevelEditorCameraState>, WorldSettingsData)> {
    load_with_classes_and_editor_state(world, path, registry)
        .map(|(editor, settings)| (editor.camera, settings))
}

fn load_with_classes_and_editor_state<P: AsRef<Path>>(
    world: &mut World,
    path: P,
    registry: &ClassRegistry,
) -> anyhow::Result<(LevelEditorFileState, WorldSettingsData)> {
    load_with_classes_and_editor_state_progress(world, path, registry, &mut |_| {})
}

fn load_with_classes_and_editor_state_progress<P: AsRef<Path>>(
    world: &mut World,
    path: P,
    registry: &ClassRegistry,
    progress: &mut impl FnMut(f32),
) -> anyhow::Result<(LevelEditorFileState, WorldSettingsData)> {
    profiling::profile_scope!("scene_edit::load_from_file");
    let mut prepared = prepare_level_for_hydration_with_registry(path, registry)?;
    hydrate(world, &mut prepared, registry, progress);
    Ok((prepared.editor, prepared.world_settings))
}

/// Replace what is in `world` with `prepared`, in one go.
pub(crate) fn hydrate(
    world: &mut World,
    prepared: &mut PreparedLevel,
    registry: &ClassRegistry,
    progress: &mut impl FnMut(f32),
) {
    let total_work = prepared.total_work();
    let ahead = prepared.ahead.clone();
    let mut completed_work = 0usize;
    progress(0.02);
    clear(world);
    for obj in std::mem::take(&mut prepared.objects) {
        let parent = obj.parent.clone();
        ahead.during(|| add_object(world, obj, parent));
        completed_work += 1;
        progress(0.05 + 0.78 * completed_work as f32 / total_work as f32);
    }
    convert_legacy_transforms(world, &prepared.version);
    for (object_id, components) in std::mem::take(&mut prepared.components) {
        ahead.during(|| replace_components(world, &object_id, &components));
        completed_work += components.len();
        progress(0.05 + 0.78 * completed_work as f32 / total_work as f32);
    }
    progress(0.86);
    // This path waits (it is for tools and tests); the interactive loader
    // finishes with `finish_prepared_hydration` and never does.
    finish_prepared_hydration_with_registry(world, prepared, registry, false);
    engine_backend::scene::resolve_level_assets(world);
    progress(0.98);
    tracing::info!(
        "Scene loaded from: {} (version: {})",
        prepared.path.display(),
        prepared.version
    );
}

/// Parsed level data, ready to be applied in short SceneDB write batches.
/// This is file data, not a second scene owner.
pub(crate) struct PreparedLevel {
    pub(crate) path: PathBuf,
    pub(crate) version: String,
    pub(crate) objects: Vec<SceneObjectData>,
    pub(crate) components: HashMap<ObjectId, Vec<ComponentInstance>>,
    pub(crate) editor: LevelEditorFileState,
    pub(crate) world_settings: WorldSettingsData,
    registry: ClassRegistry,
    /// The definitions of the placed classes among the objects, by object, when
    /// they were read ahead ([`Self::read_classes`]).
    classes: HashMap<ObjectId, HeldClass>,
    /// The files of a split level.
    split: Option<level_files::SplitLevel>,
    /// What the file of a level in one file held.
    file: Option<level_files::FileVersion>,
    /// The objects that hydration has to bring in.
    pub(super) object_ids: Vec<ObjectId>,
    /// Where the objects of a split level are, and which regions stay closed.
    regions: HashMap<ObjectId, level_files::Region>,
    pub(super) closed: ClosedRegions,
    closed_objects: BTreeMap<ObjectId, ClosedObject>,
    /// Every object of a level with closed regions, in the level's order.
    order: Vec<ObjectId>,
    /// Objects that the editor before this one deleted and did not save. The
    /// next save deletes their files.
    pub(crate) deleted: Vec<ObjectId>,
    /// Of [`prepare_regions`].
    pub(super) from: super::split_files::ReadFrom,
    /// What hydration asks about assets, answered ahead
    /// ([`Self::read_classes`]).
    pub(crate) ahead: engine_fs::read_ahead::ReadAhead,
}

impl PreparedLevel {
    /// Read the definitions of the placed classes, each once, and ask what the
    /// components will about their assets, so that nobody waits for the disk
    /// while the world is locked. For a worker.
    pub(crate) fn read_classes(&mut self) {
        // Counted before reading: a change made meanwhile retires what was read.
        let as_of = classes::class_changes();
        let mut read: HashMap<(ClassId, String), Option<HeldClass>> = HashMap::new();
        for (id, components) in &self.components {
            let mut components = components.iter();
            let instance = components.find(|it| it.class_name == pulsar_class::CLASS_INSTANCE);
            let Some(instance) = instance.and_then(|it| ClassInstance::from_json(&it.data)) else {
                continue;
            };
            let class = (instance.class.clone(), instance.class_name.clone());
            let class = read.entry(class).or_insert_with(|| {
                let def = self.registry.definition_for(&instance)?;
                Some(HeldClass::new(pulsar_class::template(&def), as_of))
            });
            if let Some(class) = class {
                self.classes.insert(id.clone(), class.clone());
            }
        }
        let own = self.components.values().flatten();
        let own = own.map(|it| (it.class_name.as_str(), &it.data));
        let of_classes = read.values().flatten();
        let of_classes = of_classes
            .flat_map(|class| class.template().def.prefab.components.iter())
            .map(|it| (it.class_name.as_str(), &it.data));
        engine_backend::scene::game_hooks::read_assets_ahead(&self.ahead, own.chain(of_classes));
    }

    /// Build the placed class `id` in `world` from its definition. It reads the
    /// disk only for one that was not read ahead or changed since. `false` when
    /// the class is not in the project.
    pub(super) fn rebuild(&self, world: &mut World, id: &str) -> bool {
        self.ahead.during(|| self.build(world, id))
    }

    fn build(&self, world: &mut World, id: &str) -> bool {
        let held = self.classes.get(id).and_then(HeldClass::current);
        match (held, world.entity_for(id)) {
            (Some(class), Some(entity)) => {
                rebuild_class_instance_from(world, entity, class).is_some()
            }
            _ => classes::rebuild_instance(world, id, &self.registry).is_some(),
        }
    }

    /// Compare with `known` when the level is saved, and not with what its files
    /// hold by now: these contents are from an editor that knew them so.
    pub(crate) fn compare_with(&mut self, known: level_files::SplitLevel) {
        self.split = Some(known);
    }

    /// [`Self::compare_with`] for a level in one file.
    pub(crate) fn compare_with_file(&mut self, known: level_files::FileVersion) {
        self.file = Some(known);
    }

    /// Leave out what is in the regions `closed` of a split level; nothing when
    /// the level has regions of another size.
    pub(crate) fn close(&mut self, closed: &ClosedRegions) {
        if self.split.is_none() || closed.size != self.closed.size {
            return;
        }
        let there: BTreeSet<_> = self.regions.values().copied().collect();
        self.closed.regions = closed.regions.intersection(&there).copied().collect();
        self.order = self.objects.iter().map(|it| it.id.clone()).collect();
        let regions = &self.regions;
        for object in &self.objects {
            let region = regions.get(&object.id).copied();
            if let Some(region) = region.filter(|it| self.closed.regions.contains(it)) {
                let closed = ClosedObject {
                    name: object.name.clone(),
                    object_type: object.object_type,
                    parent: object.parent.clone(),
                    region,
                    // It gets one when the others are there.
                    place: 0,
                    layer: layers::named_in(&object.props).map(str::to_owned),
                };
                self.closed_objects.insert(object.id.clone(), closed);
            }
        }
        let stays = |id: &ObjectId| {
            !regions
                .get(id)
                .is_some_and(|it| self.closed.regions.contains(it))
        };
        self.objects.retain(|object| stays(&object.id));
        self.components.retain(|id, _| stays(id));
        self.object_ids.retain(stays);
    }

    pub(crate) fn total_work(&self) -> usize {
        (self.objects.len()
            + self
                .components
                .values()
                .map(|instances| instances.len())
                .sum::<usize>())
        .max(1)
    }
}

/// Read and migrate level data without holding the shared SceneDB lock, but for
/// what is in the regions `closed`. Of a level that is in order, their files are
/// not read, except for their heads: `cache` keeps those. Everything opens when
/// `closed` are of another size than the level's regions.
pub(crate) fn prepare_level_in_part(
    path: &Path,
    closed: Option<&ClosedRegions>,
    cache: Option<&Path>,
) -> anyhow::Result<PreparedLevel> {
    let registry = project_registry();
    let read = closed.and_then(|it| super::split_files::open_in_part(path, it, cache));
    let read = read.and_then(|read| Some((closed_in(&read)?, read)));
    let Some((closed_objects, read)) = read else {
        let mut prepared = prepare_level_for_hydration_with_registry(path, &registry)?;
        if let Some(closed) = closed {
            prepared.close(closed);
        }
        return Ok(prepared);
    };
    let mut prepared = prepare_level_value_for_hydration(read.level, path, &registry)?;
    prepared.object_ids = prepared.objects.iter().map(|it| it.id.clone()).collect();
    prepared.split = Some(read.split);
    prepared.closed.regions = closed_objects.values().map(|it| it.region).collect();
    prepared.closed_objects = closed_objects;
    prepared.regions = read.regions;
    prepared.order = read.order;
    Ok(prepared)
}

/// The objects of `read` that are not open; `None` when what one of them is
/// cannot be told.
fn closed_in(read: &level_files::ReadInPart) -> Option<BTreeMap<ObjectId, ClosedObject>> {
    let closed = read.closed.iter().map(|object| {
        let closed = ClosedObject {
            name: object.name.clone(),
            object_type: serde_json::from_value(object.object_type.clone()).ok()?,
            parent: object.parent.clone(),
            region: *read.regions.get(&object.id)?,
            // It gets one when the others are there.
            place: 0,
            layer: layers::named_in_head(&object.more).map(str::to_owned),
        };
        Some((object.id.clone(), closed))
    });
    closed.collect()
}

fn prepare_level_for_hydration_with_registry<P: AsRef<Path>>(
    path: P,
    registry: &ClassRegistry,
) -> anyhow::Result<PreparedLevel> {
    let read = super::split_files::open(path.as_ref())?;
    let level = read.level;
    let mut prepared = match read.split {
        Some(split) => {
            let size = RegionSize::of(&level);
            let regions = level_files::regions_of(&level, size, &placeless(&level));
            let mut prepared = prepare_level_value_for_hydration(level, path, registry)?;
            prepared.split = Some(split);
            prepared.regions = regions;
            prepared
        }
        None => {
            let mut prepared = prepare_level_value_for_hydration(level, path, registry)?;
            prepared.file = read.file;
            prepared
        }
    };
    prepared.object_ids = prepared.objects.iter().map(|it| it.id.clone()).collect();
    Ok(prepared)
}

/// Prepare the level at `path` with other contents than the file has.
pub(crate) fn prepare_level_contents_for_hydration(
    contents: Vec<u8>,
    path: &Path,
) -> anyhow::Result<PreparedLevel> {
    let mut prepared = prepare_level_bytes_for_hydration(contents, path, &project_registry())?;
    // What the next save writes to.
    let read = super::split_files::open(path)?;
    prepared.file = read.file;
    if let Some(split) = read.split {
        let size = prepared.closed.size;
        prepared.regions = level_files::regions_of(&read.level, size, &placeless(&read.level));
        prepared.split = Some(split);
    }
    prepared.object_ids = prepared.objects.iter().map(|it| it.id.clone()).collect();
    Ok(prepared)
}

/// Prepare an untitled scene on the loader worker, without a temporary file.
///
/// `split`: it is one file per object from its first save on. What another
/// window hands over (`embedded` too) says itself what it is.
pub(crate) fn prepare_new_level_for_hydration(
    embedded: Option<Vec<u8>>,
    split: bool,
) -> anyhow::Result<PreparedLevel> {
    let path = Path::new("Untitled.level");
    let embedded = match embedded {
        None if split => {
            let level = serde_json::json!({
                "version": "2.0",
                "objects": [],
                "world_settings": values_of_new_level(),
            });
            Some(level.to_string().into_bytes())
        }
        embedded => embedded,
    };
    match embedded {
        Some(bytes) => {
            let mut level: serde_json::Value = serde_json::from_slice(&bytes)
                .context("reading the level handed over: it is not valid JSON")?;
            if split {
                level_files::make_new_split(&mut level).context("splitting the level")?;
            }
            let mut prepared = prepare_level_value_for_hydration(level, path, &project_registry())?;
            if prepared.world_settings.is_split() {
                // It has no files yet: the first save writes them all.
                prepared.split = Some(level_files::SplitLevel::default());
                prepared.object_ids = prepared.objects.iter().map(|it| it.id.clone()).collect();
            }
            Ok(prepared)
        }
        None => Ok(PreparedLevel {
            path: path.to_owned(),
            version: "2.0".into(),
            objects: Vec::new(),
            components: HashMap::new(),
            editor: LevelEditorFileState::default(),
            world_settings: WorldSettingsData {
                values: values_of_new_level(),
                ..Default::default()
            },
            registry: ClassRegistry::default(),
            classes: HashMap::new(),
            split: None,
            file: None,
            object_ids: Vec::new(),
            regions: HashMap::new(),
            closed: ClosedRegions::none(RegionSize::DEFAULT),
            closed_objects: BTreeMap::new(),
            from: Default::default(),
            order: Vec::new(),
            deleted: Vec::new(),
            ahead: Default::default(),
        }),
    }
}

/// A level of a plugin's kind (`.level2d`) that names no pipeline runs the
/// kind's. This has to come before `WorldSettingsData::migrate_level`, which
/// reads a missing pipeline as an old level's implicit one and fills in the
/// deferred pipeline, which a 2D level does not want (and which takes seconds
/// to build).
fn fill_kind_pipeline(level: &mut serde_json::Value, path: &Path) {
    let Some(kind) = crate::extend::level_kind_for_path(path) else {
        return;
    };
    let Some(root) = level.as_object_mut() else {
        return;
    };
    let settings = root
        .entry("world_settings")
        .or_insert_with(|| serde_json::json!({}));
    let Some(settings) = settings.as_object_mut() else {
        return;
    };
    if settings.get("render_pipeline").is_none_or(|v| v.is_null()) {
        settings.insert(
            "render_pipeline".into(),
            serde_json::Value::String((kind.render_pipeline)()),
        );
        settings.insert(
            "pipeline_version".into(),
            serde_json::json!(
                engine_backend::subsystems::render::helio_renderer::pipelines::PIPELINE_VERSION
            ),
        );
    }
}

fn prepare_level_bytes_for_hydration<P: AsRef<Path>>(
    bytes: Vec<u8>,
    path: P,
    registry: &ClassRegistry,
) -> anyhow::Result<PreparedLevel> {
    let reading = || format!("reading the level {}", path.as_ref().display());
    let json = String::from_utf8(bytes)
        .context("the file is not valid UTF-8")
        .with_context(reading)?;
    let value: serde_json::Value = serde_json::from_str(&json)
        .context("the file is not valid JSON")
        .with_context(reading)?;
    prepare_level_value_for_hydration(value, path, registry)
}

pub(super) fn prepare_level_value_for_hydration<P: AsRef<Path>>(
    mut value: serde_json::Value,
    path: P,
    registry: &ClassRegistry,
) -> anyhow::Result<PreparedLevel> {
    let report = pulsar_class::migrate::migrate_level_value(&mut value, registry);
    if report.changed() {
        tracing::info!(
            "Migrated {} ScriptComponent(s) and {} binding(s) to ClassInstance in {}",
            report.script_components.len(),
            report.bindings.len(),
            path.as_ref().display()
        );
    }
    log_record_migrations(&report.records, path.as_ref());
    fill_kind_pipeline(&mut value, path.as_ref());
    WorldSettingsData::migrate_level(&mut value);
    let size = RegionSize::of(&value);
    let reading = || format!("reading the level {}", path.as_ref().display());
    let level_file: LevelFile = serde_json::from_value(value).with_context(reading)?;
    engine_backend::scene::level_version::check_level_version(&level_file.version)
        .map_err(|why| anyhow::anyhow!("unsupported scene version: {why}"))
        .with_context(reading)?;
    let mut frames = engine_backend::scene::frames::FramesRead::default();
    let no_world = World::new();
    for object in &level_file.objects {
        frames
            .add(&no_world, &object.id, &object.name, &object.props)
            .map_err(|error| anyhow::anyhow!("{error}"))
            .with_context(reading)?;
    }
    let world_settings = level_file.world_settings;
    Ok(PreparedLevel {
        path: path.as_ref().to_path_buf(),
        version: level_file.version,
        objects: level_file.objects,
        components: level_file.components,
        editor: level_file.editor.unwrap_or_default(),
        world_settings,
        registry: registry.clone(),
        classes: HashMap::new(),
        split: None,
        file: None,
        object_ids: Vec::new(),
        regions: HashMap::new(),
        closed: ClosedRegions::none(size),
        closed_objects: BTreeMap::new(),
        from: Default::default(),
        order: Vec::new(),
        deleted: Vec::new(),
        ahead: Default::default(),
    })
}

/// The objects of closed `regions` of the level whose files `open` has, ready
/// for [`open_regions`]. It needs no lock on the world.
pub(crate) fn prepare_regions(
    open: &super::split_files::Handle,
    regions: &BTreeSet<level_files::Region>,
    registry: &ClassRegistry,
) -> anyhow::Result<PreparedLevel> {
    profiling::profile_scope!("scene_edit::prepare_regions");
    let read = super::split_files::read_regions(open, regions).map_err(anyhow::Error::msg)?;
    let mut prepared = prepare_level_value_for_hydration(read.level, read.path, registry)?;
    prepared.from = read.from;
    prepared.object_ids = prepared.objects.iter().map(|it| it.id.clone()).collect();
    prepared.closed.regions.clone_from(regions);
    prepared.read_classes();
    Ok(prepared)
}

/// Whether no change in the files `open` was followed since [`prepare_regions`]
/// read them. Else `prepared` may be older, and a save would take it for an edit.
pub(crate) fn is_up_to_date(open: &super::split_files::Handle, prepared: &PreparedLevel) -> bool {
    prepared.from.followed == super::split_files::followed(open)
}

/// The objects of `prepared` ([`prepare_regions`]) that another program had
/// changed: [`super::split_files::changed_in`]. Ask before any of them comes in.
pub(crate) fn changed_in(
    open: &super::split_files::Handle,
    prepared: &PreparedLevel,
) -> HashSet<ObjectId> {
    super::split_files::changed_in(open, &prepared.from)
}

/// Add the objects of `prepared` that are not in the world yet, with their
/// components and what their classes make, in one go. They are left in
/// [`PreparedLevel::object_ids`].
pub(super) fn add_all(world: &mut World, prepared: &mut PreparedLevel) {
    profiling::profile_scope!("scene_edit::bring_objects");
    let is_new = |id: &ObjectId| world.entity_for(id).is_none();
    prepared.objects.retain(|object| is_new(&object.id));
    prepared.components.retain(|id, _| is_new(id));
    prepared.object_ids.retain(is_new);
    let closed = super::split_files::closed_objects(world);
    let ahead = prepared.ahead.clone();
    for object in std::mem::take(&mut prepared.objects) {
        let id = object.id.clone();
        ahead.during(|| add_hydrated_object(world, object));
        // Where it was among its siblings, not after them.
        if let (Some(entity), Some(closed)) = (world.entity_for(&id), closed.get(&id)) {
            world.insert(entity, SiblingIndex(closed.place));
        }
    }
    for (id, components) in std::mem::take(&mut prepared.components) {
        ahead.during(|| replace_components(world, &id, &components));
    }
    engine_backend::scene::frames::sync_spaces(world);
    engine_backend::scene::sublevel_display::sync_level_instances_deferred(world);
    for id in &prepared.object_ids {
        if classes::class_instance(world, id).is_some() && !prepared.rebuild(world, id) {
            tracing::warn!(object = %id, "Its class is not in this project");
        }
    }
}

/// Open the regions of `prepared`, which [`prepare_regions`] read, in `world`, in
/// one go. The editor does it in steps (`state::regions::open_in_steps`), but for
/// an undo that cannot wait.
pub(crate) fn open_regions(world: &mut World, prepared: PreparedLevel) {
    profiling::profile_scope!("scene_edit::open_regions");
    let mut arriving = Arriving::new(world, prepared);
    while arriving.step(world) {}
    arriving.have_opened(world);
}

/// Take what is in `regions` out of `world`. Only right after a save: what is
/// not in the files is lost. The ids of the topmost objects that went.
pub(crate) fn close_regions(
    world: &mut World,
    regions: &BTreeSet<level_files::Region>,
) -> Vec<ObjectId> {
    profiling::profile_scope!("scene_edit::close_regions");
    let mut tops = Vec::new();
    let mut gone: BTreeMap<ObjectId, ClosedObject> = BTreeMap::new();
    // Parents come before their children.
    for object in get_all_objects(world) {
        let region = match &object.parent {
            Some(parent) => gone.get(parent).map(|parent| parent.region),
            None => super::split_files::region_of(world, &object.id),
        };
        let Some(region) = region.filter(|it| regions.contains(it)) else {
            continue;
        };
        if object.parent.is_none() {
            tops.push(object.id.clone());
        }
        let entity = world.entity_for(&object.id);
        let place = entity.and_then(|entity| world.get::<SiblingIndex>(entity));
        let closed = ClosedObject {
            layer: layers::named_in(&object.props).map(str::to_owned),
            name: object.name,
            object_type: object.object_type,
            parent: object.parent,
            region,
            place: place.map_or(0, |place| place.0),
        };
        gone.insert(object.id, closed);
    }
    for top in &tops {
        super::objects::remove_object(world, top);
    }
    super::split_files::regions_closed(world, regions, gone);
    tops
}

pub(crate) fn clear_for_hydration(world: &mut World) {
    clear(world);
}

pub(crate) fn add_hydrated_object(world: &mut World, obj: SceneObjectData) {
    let parent = obj.parent.clone();
    add_object(world, obj, parent);
}

pub(crate) fn convert_legacy_transforms(world: &mut World, version: &str) {
    // A scene saved before parent-relative transforms holds world-space values
    // for parented objects: make them local, keeping every object in place.
    if engine_backend::scene::hierarchy_transform::file_has_world_space_transforms(version) {
        engine_backend::scene::hierarchy_transform::convert_all_legacy_world_transforms(world);
    }
}

pub(crate) fn add_hydrated_components(
    world: &mut World,
    object_id: &str,
    components: &[ComponentInstance],
) {
    replace_components(world, object_id, components);
}

pub(crate) fn finish_prepared_hydration(world: &mut World, prepared: &PreparedLevel) {
    // The interactive loader calls this with the shared scene write-locked.
    // Never wait for asset workers here: every UI reader would wait with us.
    // Its caller pumps completed assets between unlocked async waits instead.
    prepared.ahead.during(|| {
        finish_prepared_hydration_with_registry(world, prepared, &prepared.registry, true)
    });
}

/// `deferred`: the levels that objects show are read by a worker and arrive
/// through a later frame's sync, instead of being read here on the spot.
fn finish_prepared_hydration_with_registry(
    world: &mut World,
    prepared: &PreparedLevel,
    registry: &ClassRegistry,
    deferred: bool,
) {
    let mut closed_objects = prepared.closed_objects.clone();
    if !closed_objects.is_empty() {
        for id in &prepared.order {
            let place = pulsar_scene_model::next_sibling_place();
            if let Some(closed) = closed_objects.get_mut(id) {
                closed.place = place.0;
            } else if let Some(entity) = world.entity_for(id) {
                world.insert(entity, place);
            }
        }
    }
    super::split_files::opened(
        world,
        &prepared.path,
        prepared.split.clone(),
        &prepared.object_ids,
        prepared.regions.clone(),
        prepared.closed.clone(),
        closed_objects,
    );
    super::split_files::were_deleted(world, &prepared.deleted);
    super::one_file::opened(world, &prepared.path, prepared.file.clone());
    report_invalid_known_data(world, &prepared.path);
    // Everything that defines a space (rigid frames, sublevel placements) gets its
    // slot (`docs/public/docs/engine-dev/scene-data/frames.md`).
    engine_backend::scene::frames::sync_spaces(world);
    // Objects that show another level get its contents.
    if deferred {
        engine_backend::scene::sublevel_display::sync_level_instances_deferred(world);
    } else {
        engine_backend::scene::sublevel_display::sync_level_instances(world);
    }

    let unresolved = classes::rebuild_all_instances(world, registry);
    if !unresolved.is_empty() {
        tracing::warn!(
            "{} placed class instance(s) reference classes missing from this project: {:?}",
            unresolved.len(),
            unresolved
        );
    }
    // Keep one atmosphere and one global wind; directional lights are
    // multiple by design.
    engine_backend::scene::level_rules::enforce_on_load(world);
}

#[cfg(test)]
mod interactive_hydration_tests {
    use super::*;
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    #[test]
    fn finalization_releases_the_scene_while_an_asset_loader_is_blocked() {
        const KIND: &str = "editor-finalization-nonblocking-regression";
        let (release, wait) = mpsc::channel();
        let wait = Mutex::new(wait);
        let (started, start) = mpsc::channel();
        pulsar_scenedb::register_loader(KIND, move |_| {
            let _ = started.send(());
            wait.lock().unwrap().recv().map_err(|e| e.to_string())?;
            Ok(Arc::new(()) as pulsar_scenedb::AssetPayload)
        });

        let scene = Arc::new(parking_lot::RwLock::new(engine_backend::scene::new_scene()));
        {
            let mut store = scene.write();
            store
                .world
                .reload_asset(pulsar_scenedb::AssetId::declare(KIND, "held"));
            store.world.pump_assets();
        }
        start
            .recv_timeout(Duration::from_secs(5))
            .expect("loader starts");

        let loading_scene = scene.clone();
        let (finished, finish) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let prepared = PreparedLevel {
                path: PathBuf::from("nonblocking.level"),
                version: "2.0".into(),
                objects: Vec::new(),
                components: HashMap::new(),
                editor: LevelEditorFileState::default(),
                world_settings: WorldSettingsData::default(),
                registry: ClassRegistry::default(),
                classes: HashMap::new(),
                split: None,
                file: None,
                object_ids: Vec::new(),
                regions: HashMap::new(),
                closed: ClosedRegions::none(RegionSize::DEFAULT),
                closed_objects: BTreeMap::new(),
                from: Default::default(),
                order: Vec::new(),
                deleted: Vec::new(),
                ahead: Default::default(),
            };
            {
                let mut store = loading_scene.write();
                finish_prepared_hydration_with_registry(
                    &mut store.world,
                    &prepared,
                    &ClassRegistry::default(),
                    true,
                );
            }
            finished.send(()).unwrap();
        });

        // Release the loader even on regression, so a failing test does not
        // leave a worker waiting for the full production asset timeout.
        let returned_before_asset = finish.recv_timeout(Duration::from_secs(2)).is_ok();
        let readable_while_loading = scene
            .try_read()
            .is_some_and(|store| store.world.asset_work_pending());
        let _ = release.send(());
        worker.join().unwrap();
        assert!(
            returned_before_asset,
            "finalization waited for an asset worker"
        );
        assert!(
            readable_while_loading,
            "the UI could not read the loading scene"
        );
    }
}

#[cfg(test)]
mod voxel_example_tests {
    use super::*;

    #[test]
    fn voxel_planet_example_loads_as_a_scenedb_backend_source() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../assets/examples/voxel_planet/scene/default.level");
        let mut world = World::new();
        let camera = load_from_file_with_editor_camera(&mut world, path)
            .expect("example level loads")
            .expect("example camera is present");
        // Over the foothills at the north pole, facing a range.
        assert_eq!(camera.position, [0.0, 6_371_631.0, 0.0]);

        let terrains: Vec<_> = world
            .query::<&installed_plugins::voxel_plugin::voxel_component::VoxelTerrainComponent>()
            .map(|(entity, terrain)| (entity, terrain.clone()))
            .collect();
        assert_eq!(terrains.len(), 1);
        let (entity, terrain) = &terrains[0];
        let source = installed_plugins::voxel_plugin::voxel_component::world::entity_source(
            &world, *entity, terrain,
        )
        .unwrap();
        assert_eq!(source.recipe.terrain.version, 1);
        // The Earth preset (seed 75: foothills at the pole, a range 23 km away).
        let stacks: Vec<_> = engine_backend::scene::attachments::enabled_components::<
            installed_plugins::voxel_plugin::voxel_component::VoxelTerrainLayersComponent,
        >(&world)
        .map(|(_, _, c)| c.stack.clone())
        .collect();
        // It was saved before caves were laid out in metres, and keeps the ones it had.
        let mut earth =
            installed_plugins::voxel_plugin::voxel_component::VoxelTerrainStack::earth();
        earth.volumes.caves.regions_in_metres = false;
        assert_eq!(stacks, [earth]);
        // Graded like an outdoor scene: one unbound volume tone maps it.
        let volumes: Vec<_> = engine_backend::scene::attachments::enabled_components::<
            installed_plugins::post_plugin::post_component::PostProcessVolumeComponent,
        >(&world)
        .map(|(_, _, v)| v.clone())
        .collect();
        // The planet's air, centred on the planet's object.
        let air: Vec<_> = engine_backend::scene::attachments::enabled_components::<
            installed_plugins::sky_plugin::sky_component::AtmosphereComponent,
        >(&world)
        .map(|(_, _, a)| a.placement)
        .collect();
        assert_eq!(
            air,
            [installed_plugins::sky_plugin::sky_component::AtmospherePlacement::PlanetAtOwner]
        );
        assert_eq!(volumes.len(), 1);
        assert!(
            volumes[0].unbound
                && volumes[0].settings.tonemap_operator
                    == installed_plugins::post_plugin::post_component::TonemapOperator::AgxPunchy
        );
    }
}
