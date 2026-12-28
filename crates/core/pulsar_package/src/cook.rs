//! Cooking: turning project files into shipped content.
//!
//! What "cook" does in this version:
//!
//! - **Levels** (`*.level`, plus the startup level): legacy script bindings
//!   are migrated to `ClassInstance`s and every placed class is resolved to
//!   its GUID; editor-only data is dropped (the `editor` section with the
//!   editor camera, per-object `locked`, `children`, `scene_path`); asset
//!   references are rewritten to content-relative ids (`assets/...`).
//! - **Prefabs** (`prefab.json`): asset references rewritten the same way.
//! - **Assets** referenced by cooked levels and prefabs are collected with
//!   their bytes **as authored** (`.mesh`, `.fbx`, textures, ...), keyed by
//!   their content-relative id in the asset registry.
//! - **Input assets**: the mappings the levels' `world_settings` name and the
//!   actions those mappings and the classes' scripts name ship at their
//!   project-relative paths ([`input_dependencies`]); a plugin folder's input
//!   files ship with the game's plugin snapshot instead.
//! - **Assets linked by id** ([`crate::asset_ids`]): the file carrying the
//!   id is found and shipped, what it names too, and the game gets an id
//!   table (`.pulsar/asset_ids.json`) for the files it ships.
//! - **The trait index** (`.pulsar/trait_index.json`): the packaged game
//!   checks its classes' traits against the index the editor writes.
//!
//! Not yet (follow-up): converting source assets into GPU-ready runtime
//! formats (e.g. importing `.fbx` to `.mesh`, texture compression). The
//! runtime loads the same formats the editor does.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use asset_preparation::Placed;
use engine_fs::virtual_fs;
use pulsar_class::{ClassId, ClassInstance, ClassRegistry};
use pulsar_content::{AssetKind, AssetRecord, PathFileReader};
use serde_json::Value;

use crate::asset_ids::{normalize, IdTable};

/// Keys that hold asset references even when the value's extension is not
/// a known asset type.
const ASSET_KEYS: &[&str] = &[
    "mesh_asset",
    "texture",
    "texture_path",
    "material",
    "material_path",
    "asset",
    "asset_path",
    // `.physmat` is not a content asset kind, so its key names it.
    "physics_material",
];

/// Top-level level sections only the editor uses.
const EDITOR_LEVEL_KEYS: &[&str] = &["editor"];
/// Object fields only the editor uses.
const EDITOR_OBJECT_KEYS: &[&str] = &["locked", "children", "scene_path"];

/// Assets found while cooking: content id -> where its bytes come from.
#[derive(Debug, Default)]
pub struct AssetSet {
    pub assets: BTreeMap<String, PathBuf>,
    /// Ids of input files: those ship at their project-relative paths
    /// ([`input_dependencies`]), not as assets.
    pub input_refs: Vec<String>,
    /// References that resolved to no file, as `(where, value)`.
    pub unresolved: Vec<(String, String)>,
}

/// `path` canonicalized, or as given when it cannot be.
pub(crate) fn canonical(path: &Path) -> PathBuf {
    virtual_fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Resolves asset references against the project and the engine's
/// built-in assets.
pub struct AssetResolver {
    project: PathBuf,
    engine_assets: Option<PathBuf>,
    ids: IdTable,
    path_files: Vec<&'static PathFileReader>,
}

impl AssetResolver {
    pub fn new(project: &Path, engine_assets: Option<PathBuf>) -> Self {
        let project = canonical(project);
        let engine_assets = engine_assets.map(|p| canonical(&p));
        Self {
            project,
            engine_assets,
            ids: IdTable::default(),
            path_files: Vec::new(),
        }
    }

    /// Know the files plugins name by path as assets, too.
    pub(crate) fn with_path_files(
        mut self,
        readers: impl Iterator<Item = &'static PathFileReader>,
    ) -> Self {
        self.path_files = readers.collect();
        self
    }

    /// Whether `value` names an asset by its path.
    fn is_asset_path(&self, value: &str) -> bool {
        AssetKind::is_asset_path(value) || self.path_files.iter().any(|reader| reader.reads(value))
    }

    /// What a file named by path names in turn.
    pub(crate) fn path_needs(&self, source: &Path, bytes: &[u8]) -> Vec<String> {
        let source = source.to_string_lossy();
        let readers = self
            .path_files
            .iter()
            .filter(|reader| reader.reads(&source));
        readers.flat_map(|reader| (reader.needs)(bytes)).collect()
    }

    /// Resolve ids through `ids` as well as paths.
    pub(crate) fn with_ids(mut self, ids: IdTable) -> Self {
        self.ids = ids;
        self
    }

    pub(crate) fn ids(&self) -> &IdTable {
        &self.ids
    }

    /// The source file `value` refers to, and its content id. Lookups
    /// mirror the runtime's: absolute, project-relative, under the
    /// project's `assets/`, then the engine's built-in assets.
    pub fn resolve(&self, value: &str) -> Option<(String, PathBuf)> {
        let norm = value.trim().replace('\\', "/");
        if norm.is_empty() {
            return None;
        }
        if self.ids.is_id(&norm) {
            let file = self.ids.file(&self.project, &norm)?;
            return Some((self.content_id(file), file.to_path_buf()));
        }
        let path = Path::new(&norm);
        let candidates: Vec<PathBuf> = if path.is_absolute() || looks_windows_absolute(&norm) {
            vec![path.to_path_buf()]
        } else {
            let mut c = vec![
                self.project.join(&norm),
                self.project.join("assets").join(&norm),
            ];
            if let Some(engine) = &self.engine_assets {
                c.push(engine.join(&norm));
            }
            c
        };
        let file = candidates
            .into_iter()
            .find(|path| virtual_fs::is_file(path) || virtual_fs::is_dir(path))?;
        let file = canonical(&file);
        Some((self.content_id(&file), file))
    }

    /// `assets/<path>` for a file in the project (its own `assets/` folder
    /// flattened) or the engine's assets; `assets/external/<hash>/<name>`
    /// for anything else.
    fn content_id(&self, file: &Path) -> String {
        let rel = |base: &Path| {
            file.strip_prefix(base)
                .ok()
                .map(|r| r.to_string_lossy().replace('\\', "/"))
        };
        if let Some(rel) = rel(&self.project) {
            let rel = rel.strip_prefix("assets/").unwrap_or(&rel).to_owned();
            return format!("assets/{rel}");
        }
        if let Some(rel) = self.engine_assets.as_deref().and_then(rel) {
            return format!("assets/{rel}");
        }
        let hash = pulsar_content::pak::content_hash(file.to_string_lossy().as_bytes());
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        format!("assets/external/{:08x}/{name}", hash as u32)
    }
}

fn looks_windows_absolute(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\')
}

/// Whether a string looks like an absolute filesystem path.
pub fn is_absolute_path(value: &str) -> bool {
    value.starts_with('/') || value.starts_with("\\\\") || looks_windows_absolute(value)
}

/// Rewrite every asset reference inside `value` (recursively) to its
/// content id, recording the assets. `context` names where it is, for
/// diagnostics.
pub fn rewrite_assets(
    value: &mut Value,
    resolver: &AssetResolver,
    assets: &mut AssetSet,
    context: &str,
) {
    match value {
        Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                if let Value::String(text) = child {
                    if resolver.ids.is_id(text) {
                        assets.add_id(text, resolver, &format!("{context}.{key}"));
                        continue;
                    }
                    let keyed = ASSET_KEYS.contains(&key.as_str()) || key.ends_with("_asset");
                    if (keyed || resolver.is_asset_path(text)) && !text.trim().is_empty() {
                        rewrite_one(text, resolver, assets, &format!("{context}.{key}"));
                    }
                } else {
                    rewrite_assets(child, resolver, assets, &format!("{context}.{key}"));
                }
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter_mut().enumerate() {
                match item {
                    Value::String(text) if resolver.ids.is_id(text) => {
                        assets.add_id(text, resolver, &format!("{context}[{index}]"));
                    }
                    Value::String(text) if resolver.is_asset_path(text) => {
                        rewrite_one(text, resolver, assets, &format!("{context}[{index}]"));
                    }
                    other => {
                        rewrite_assets(other, resolver, assets, &format!("{context}[{index}]"))
                    }
                }
            }
        }
        _ => {}
    }
}

/// Whether `path` is an input file (see [`input_dependencies`]).
pub(crate) fn is_input_file(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("inputmap") || extension.eq_ignore_ascii_case("inputaction")
    })
}

impl AssetSet {
    /// A reference by id: the file ships, and the value stays the id.
    fn add_id(&mut self, id: &str, resolver: &AssetResolver, context: &str) {
        match resolver.resolve(id) {
            Some((_, file)) if is_input_file(&file) => self.input_refs.push(id.to_owned()),
            Some((content, file)) => {
                self.assets.insert(content, file);
            }
            None => self
                .unresolved
                .push((context.to_owned(), format!("{id} (several files carry it)"))),
        }
    }
}

fn rewrite_one(text: &mut String, resolver: &AssetResolver, assets: &mut AssetSet, context: &str) {
    match resolver.resolve(text) {
        Some((id, file)) => {
            assets.assets.insert(id.clone(), file);
            *text = id;
        }
        None => {
            assets.unresolved.push((context.to_owned(), text.clone()));
            if is_absolute_path(text) {
                // Never ship a machine path: keep only the file name.
                let name = text
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                *text = name;
            }
        }
    }
}

/// Rewrite every remaining string that is an absolute path inside the
/// project (a prefab's `blueprint_class.class_path`, a legacy
/// `script_asset`) to its project-relative, content-relative form.
pub fn relativize_project_paths(value: &mut Value, project: &Path) {
    let project = canonical(project);
    fn walk(value: &mut Value, project: &Path) {
        match value {
            Value::String(text) if is_absolute_path(text) => {
                let path = Path::new(text.as_str());
                let path = canonical(path);
                if let Ok(rel) = path.strip_prefix(project) {
                    *text = rel.to_string_lossy().replace('\\', "/");
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|v| walk(v, project)),
            Value::Object(map) => map.values_mut().for_each(|v| walk(v, project)),
            _ => {}
        }
    }
    walk(value, &project);
}

/// What cooking one level found worth reporting.
#[derive(Debug, Default)]
pub struct LevelReport {
    pub migrated: usize,
    /// Placed classes no project class matches.
    pub unresolved_classes: Vec<String>,
    /// The components the level places, as authored (project paths, not
    /// content ids), with those of its placed classes: what preparation is
    /// asked about, and where the levels it shows are named.
    pub placed: Vec<Placed>,
}

/// Cook a level file's JSON. See the module doc.
pub fn cook_level(
    mut level: Value,
    registry: &ClassRegistry,
    resolver: &AssetResolver,
    assets: &mut AssetSet,
    name: &str,
) -> (Value, LevelReport) {
    let mut report = LevelReport::default();
    let migration = pulsar_class::migrate::migrate_level_value(&mut level, registry);
    report.migrated = migration.script_components.len() + migration.bindings.len();

    if let Value::Object(root) = &mut level {
        for key in EDITOR_LEVEL_KEYS {
            root.remove(*key);
        }
        if let Some(Value::Array(objects)) = root.get_mut("objects") {
            for object in objects.iter_mut() {
                let Value::Object(object) = object else {
                    continue;
                };
                for key in EDITOR_OBJECT_KEYS {
                    object.remove(*key);
                }
                let id = object
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if let Some(instances) = object.get_mut("component_instances") {
                    resolve_class_instances(instances, registry, &id, &mut report);
                }
                if let Some(props) = object.get_mut("props") {
                    if let Some(instances) = props.get_mut("__component_instances") {
                        resolve_class_instances(instances, registry, &id, &mut report);
                    }
                }
            }
        }
        if let Some(Value::Object(components)) = root.get_mut("components") {
            for (id, records) in components.iter_mut() {
                resolve_class_instances(records, registry, id, &mut report);
            }
        }
    }
    report.placed = placed_components(&level, registry);
    rewrite_assets(&mut level, resolver, assets, name);
    relativize_project_paths(&mut level, &resolver.project);
    (level, report)
}

/// The components of `level`'s objects, from each one's authoritative record
/// list (the order the level load uses).
fn placed_components(level: &Value, registry: &ClassRegistry) -> Vec<Placed> {
    let mut placed = Vec::new();
    let objects = level.get("objects").and_then(Value::as_array);
    for object in objects.into_iter().flatten() {
        let records = object
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| level.get("components")?.get(id))
            .or_else(|| object.get("component_instances"))
            .or_else(|| object.get("props")?.get("__component_instances"))
            .and_then(Value::as_array);
        for record in records.into_iter().flatten() {
            place_record(record, registry, &mut placed);
        }
    }
    placed
}

/// What one record places: itself, or for a placed class the components of
/// the class with the instance's overrides.
fn place_record(record: &Value, registry: &ClassRegistry, placed: &mut Vec<Placed>) {
    let Some(class_name) = record.get("class_name").and_then(Value::as_str) else {
        return;
    };
    let data = record.get("data").cloned().unwrap_or_default();
    if class_name != pulsar_class::CLASS_INSTANCE {
        placed.push(component(class_name, &data));
        return;
    }
    // A class that is missing is reported where the instance is resolved.
    let Some(mut instance) = ClassInstance::from_json(&data) else {
        return;
    };
    let Some(definition) = registry.definition_for(&instance) else {
        return;
    };
    pulsar_class::migrate_slot_keys(&definition, &mut instance);
    let plan = pulsar_class::plan_instance(&definition, &instance);
    let children = plan.children.iter().map(|child| &child.component);
    for planned in plan.root.iter().chain(children) {
        let mut data =
            pulsar_class::plan::slot_default(&definition, &planned.slot_id).unwrap_or_default();
        if let Some(overrides) = &planned.overrides {
            pulsar_class::overrides::apply(&mut data, overrides);
        }
        placed.push(component(&planned.class_name, &data));
    }
}

/// A component's value without its record metadata (slot id, local
/// transform), so that equal components compare equal.
pub(crate) fn component(class_name: &str, data: &Value) -> Placed {
    let mut data = data.clone();
    if let Value::Object(map) = &mut data {
        map.retain(|key, _| !pulsar_class::overrides::is_meta_key(key));
    }
    Placed {
        class_name: class_name.to_owned(),
        data,
    }
}

/// Fill in the class GUID of every `ClassInstance` record, by GUID or
/// class name.
fn resolve_class_instances(
    records: &mut Value,
    registry: &ClassRegistry,
    object: &str,
    report: &mut LevelReport,
) {
    let Value::Array(records) = records else {
        return;
    };
    for record in records {
        if record.get("class_name").and_then(Value::as_str) != Some(pulsar_class::CLASS_INSTANCE) {
            continue;
        }
        let Some(data) = record.get_mut("data").and_then(Value::as_object_mut) else {
            continue;
        };
        let guid = data
            .get("class")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let name = data
            .get("class_name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let entry = (!guid.is_empty())
            .then(|| registry.by_id(&ClassId::from(guid.as_str())))
            .flatten()
            .or_else(|| {
                (!name.is_empty())
                    .then(|| registry.by_name(&name))
                    .flatten()
            });
        match entry {
            Some(entry) => {
                data.insert("class".into(), Value::String(entry.id.as_str().to_owned()));
                data.insert("class_name".into(), Value::String(entry.name.clone()));
            }
            None => report.unresolved_classes.push(format!(
                "{object}: {}",
                if guid.is_empty() { &name } else { &guid }
            )),
        }
    }
}

/// `Pulsar/scripting.json` with class names resolved to GUIDs.
pub fn cook_scripting_config(
    project: &Path,
    registry: &ClassRegistry,
) -> Result<Option<Value>, String> {
    let path = pulsar_game::scripting::scripting_config_path(project);
    let Ok(bytes) = virtual_fs::read_file(&path) else {
        return Ok(None);
    };
    let mut config: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    if let Some(Value::Array(scripts)) = config.get_mut("global_scripts") {
        for script in scripts.iter_mut() {
            let Some(reference) = script.as_str() else {
                continue;
            };
            let entry = registry
                .by_id(&ClassId::from(reference))
                .or_else(|| registry.by_name(reference));
            match entry {
                Some(entry) => *script = Value::String(entry.id.as_str().to_owned()),
                None => {
                    return Err(format!(
                        "{}: global script `{reference}` is not a class of this project",
                        path.display()
                    ));
                }
            }
        }
    }
    Ok(Some(config))
}

// ── input assets ────────────────────────────────────────────────────────────

/// The input files a cooked game needs: the mappings the levels name, and the
/// actions those mappings and the classes' scripts name.
///
/// The runtime finds them by scanning the content: a mapping by its
/// project-relative path or its id (a level's `player_input_mapping` is
/// passed on as written), an action by its id. Each therefore ships at its
/// project-relative path, as authored.
pub struct InputDependencies {
    /// Files to ship: project-relative id -> the source file.
    pub files: BTreeMap<String, PathBuf>,
    /// References that resolved to no file, as `(where, value)`.
    pub unresolved: Vec<(String, String)>,
}

/// The project's input assets a cooked game needs. `level_mappings` are the
/// `world_settings.player_input_mapping` values of the cooked levels;
/// `module_actions` are the action names the classes' compiled scripts
/// subscribe to (`input::<name>.<phase>`), as `(class, name)`.
pub fn input_dependencies(
    project: &Path,
    resolver: &AssetResolver,
    level_mappings: &[String],
    module_actions: &[(&str, String)],
) -> InputDependencies {
    // The resolver's project is canonicalized; match it, so a resolved file's
    // project-relative form strips cleanly.
    let project = canonical(project);
    let mut files: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut unresolved = Vec::new();

    // The mappings the levels name: by project-relative path, or by id. A
    // mapping in a plugin folder ships whole with the game already, but its
    // bindings still count: the actions it names must ship.
    let mut mappings: Vec<PathBuf> = Vec::new();
    for value in level_mappings {
        let value = value.trim().replace('\\', "/");
        if value.is_empty() {
            continue;
        }
        match resolve_mapping(&project, resolver, &value) {
            Some((rel, source)) => {
                mappings.push(source.clone());
                if !in_plugin_folder(&rel) {
                    files.insert(rel, source);
                }
            }
            None => unresolved.push((
                "level world_settings.player_input_mapping".to_owned(),
                value,
            )),
        }
    }

    // The actions the named mappings bind, by id.
    let mut bound: BTreeMap<String, String> = BTreeMap::new();
    for source in &mappings {
        for id in mapping_action_ids(source) {
            bound.entry(id).or_insert_with(|| {
                project_relative(&project, source)
                    .unwrap_or_else(|| source.to_string_lossy().into_owned())
            });
        }
    }

    // The actions the classes' scripts name.
    let mut named: BTreeMap<String, String> = BTreeMap::new();
    for (class, name) in module_actions {
        named
            .entry(name.clone())
            .or_insert_with(|| (*class).to_owned());
    }

    // The project's action files: ship the bound and the named ones that are
    // the project's own. A plugin folder's files ship whole with the game
    // (`add_plugin_snapshot`), so they count as shipped without being cooked
    // as project assets again.
    let mut shipped_ids: BTreeSet<String> = BTreeSet::new();
    let mut shipped_names: BTreeSet<String> = BTreeSet::new();
    for path in virtual_fs::find_by_extension(&project, "inputaction") {
        let Some((id, name)) = action_identity(&path) else {
            continue;
        };
        if !bound.contains_key(&id) && !named.contains_key(&name) {
            continue;
        }
        shipped_ids.insert(id);
        shipped_names.insert(name);
        let Some(rel) = project_relative(&project, &path) else {
            continue;
        };
        if in_plugin_folder(&rel) {
            continue;
        }
        files.insert(rel, path);
    }

    // Bound ids and named names with no file of their own.
    for (id, rel) in &bound {
        if !shipped_ids.contains(id) {
            unresolved.push((format!("mapping {rel}"), format!("input action {id}")));
        }
    }
    for (name, class) in &named {
        if !shipped_names.contains(name) {
            unresolved.push((
                format!("class {class} script"),
                format!("input action {name}"),
            ));
        }
    }

    InputDependencies { files, unresolved }
}

/// `path` as a project-relative content id, when it is inside `project`.
fn project_relative(project: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(project).ok()?;
    pulsar_content::normalize_rel(&rel.to_string_lossy())
}

/// Whether a project-relative path is in a plugin folder. Those ship whole
/// with the game (`add_plugin_snapshot`), so their files are in the pak
/// already and are not cooked as project assets again.
fn in_plugin_folder(rel: &str) -> bool {
    let folder = format!("{}/", virtual_fs::PLUGINS_FOLDER);
    rel == virtual_fs::PLUGINS_FOLDER || rel.starts_with(&folder)
}

/// The mapping `value` names: a project-relative path (or an absolute one
/// under the project), or a mapping id. A mapping outside the project is no
/// file the content can serve.
fn resolve_mapping(
    project: &Path,
    resolver: &AssetResolver,
    value: &str,
) -> Option<(String, PathBuf)> {
    if let Some((_, file)) = resolver.resolve(value) {
        let rel = project_relative(project, &file)?;
        return Some((rel, file));
    }
    find_mapping_by_id(project, value)
}

/// The project's mapping file with id `id`, if any.
fn find_mapping_by_id(project: &Path, id: &str) -> Option<(String, PathBuf)> {
    let want = normalize(id);
    for path in virtual_fs::find_by_extension(project, "inputmap") {
        let Ok(bytes) = virtual_fs::read_file(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        if value
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|file_id| normalize(file_id) == want)
        {
            let rel = project_relative(project, &path)?;
            return Some((rel, path));
        }
    }
    None
}

/// The action ids the mapping file at `source` binds.
fn mapping_action_ids(source: &Path) -> Vec<String> {
    let Ok(bytes) = virtual_fs::read_file(source) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    let Some(categories) = value.get("categories").and_then(Value::as_array) else {
        return ids;
    };
    for category in categories {
        let Some(entries) = category.get("entries").and_then(Value::as_array) else {
            continue;
        };
        for entry in entries {
            if let Some(id) = entry.pointer("/action/id").and_then(Value::as_str) {
                if !id.trim().is_empty() {
                    ids.push(id.to_owned());
                }
            }
        }
    }
    ids
}

/// A project action file's id and the name its events go by: its
/// `identifier`, else its file name made into one. Mirrors
/// `input_plugin::model::action::ActionAsset::event_name`: this crate links no
/// language plugin, so it reads the files itself. A file with no id yet is
/// nothing can reference, and the runtime's library skips it too.
fn action_identity(path: &Path) -> Option<(String, String)> {
    let bytes = virtual_fs::read_file(path).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    let id = value.get("id").and_then(Value::as_str)?.trim();
    if id.is_empty() {
        return None;
    }
    let identifier = value
        .get("identifier")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = if identifier.trim().is_empty() {
        to_identifier(&stem)
    } else {
        identifier.trim().to_owned()
    };
    Some((id.to_owned(), name))
}

/// Mirrors `input_plugin::model::action::to_identifier`: other characters
/// become `_`, words after a space or dash are capitalised, and a leading
/// digit gets a `_` in front.
fn to_identifier(text: &str) -> String {
    let mut out = String::new();
    let mut upper_next = true;
    for c in text.trim().chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(if upper_next {
                c.to_ascii_uppercase()
            } else {
                c
            });
            upper_next = false;
        } else {
            upper_next = true;
        }
    }
    if out.is_empty() || out.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}

/// The asset registry record of a collected asset, `len` bytes long, whose
/// `pulsar_content::pak::content_hash` is `hash`.
pub fn asset_record(id: &str, source: &Path, project: &Path, len: u64, hash: u128) -> AssetRecord {
    let source = source
        .strip_prefix(canonical(project))
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| {
            format!(
                "<engine or external>/{}",
                source
                    .file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default()
            )
        });
    AssetRecord {
        id: id.to_owned(),
        kind: AssetKind::from_path(id),
        source,
        size: len,
        hash: pulsar_content::registry::hash_hex(hash),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn levels_lose_editor_data_and_absolute_paths() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        std::fs::create_dir_all(root.join("assets/meshes")).unwrap();
        std::fs::write(root.join("assets/meshes/a.mesh"), b"A").unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("b.png"), b"B").unwrap();
        std::fs::create_dir_all(root.join("src/classes/Door")).unwrap();
        std::fs::write(
            root.join("src/classes/Door/class.json"),
            r#"{"class_id":"door-guid"}"#,
        )
        .unwrap();
        let registry = ClassRegistry::scan(root);
        let resolver = AssetResolver::new(root, None);
        let mut assets = AssetSet::default();

        let abs_png = outside.path().join("b.png").display().to_string();
        let level = json!({
            "version": "2.1",
            "editor": { "camera": { "position": [0, 1, 2] } },
            "objects": [{
                "id": "o1", "name": "Door", "object_type": "Empty", "locked": true,
                "children": [], "scene_path": "Door",
                "props": { "mesh_asset": "meshes/a.mesh" },
                "component_instances": [
                    { "index": 0, "class_name": "ClassInstance", "data": { "class": "", "class_name": "Door" } },
                    { "index": 1, "class_name": "StaticMeshComponent", "data": { "mesh_asset": root.join("assets/meshes/a.mesh").display().to_string() } },
                    { "index": 2, "class_name": "Decal", "data": { "texture": abs_png } },
                    { "index": 3, "class_name": "Other", "data": { "mesh_asset": "/nowhere/gone.mesh" } }
                ]
            }]
        });
        let (cooked, report) = cook_level(level, &registry, &resolver, &mut assets, "main.level");
        assert!(cooked.get("editor").is_none());
        let object = &cooked["objects"][0];
        assert!(
            object.get("locked").is_none()
                && object.get("children").is_none()
                && object.get("scene_path").is_none()
        );
        // The load migration drops the stale `props` copy of the mesh path.
        // The component keeps it.
        assert!(object["props"].get("mesh_asset").is_none());
        let components = &object["component_instances"];
        assert_eq!(components[0]["data"]["class"], "door-guid");
        assert_eq!(components[1]["data"]["mesh_asset"], "assets/meshes/a.mesh");
        let texture = components[2]["data"]["texture"].as_str().unwrap();
        assert!(
            texture.starts_with("assets/external/") && texture.ends_with("/b.png"),
            "{texture}"
        );
        assert_eq!(
            components[3]["data"]["mesh_asset"], "gone.mesh",
            "machine paths never ship"
        );
        assert!(report.unresolved_classes.is_empty());
        assert_eq!(assets.assets.len(), 2);
        assert_eq!(assets.unresolved.len(), 1);
        assert!(!cooked.to_string().contains(&root.display().to_string()));
    }

    #[test]
    fn a_level_reports_the_components_it_places_as_authored() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let slot = "6f9619ff-8b86-4d11-b42d-00c04fc964ff";
        std::fs::create_dir_all(root.join("src/classes/Tree")).unwrap();
        std::fs::write(
            root.join("src/classes/Tree/class.json"),
            r#"{"class_id":"tree-guid"}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("src/classes/Tree/prefab.json"),
            json!({ "components": [{
                "slot_id": slot,
                "class_name": "TestMeshComponent",
                "data": { "mesh_asset": "meshes/tree.mesh", "impostor": false },
            }] })
            .to_string(),
        )
        .unwrap();
        let registry = ClassRegistry::scan(root);
        let mut overrides = serde_json::Map::new();
        overrides.insert(slot.to_owned(), json!({ "impostor": true }));
        let level = json!({
            "objects": [
                { "id": "a", "component_instances": [
                    { "class_name": "TestMeshComponent",
                      "data": { "mesh_asset": "meshes/rock.mesh", "virtual_geometry": true,
                                "__slot_id": "x" } },
                ] },
                { "id": "b", "component_instances": [
                    { "class_name": "ClassInstance", "data": {
                        "class": "tree-guid", "component_overrides": overrides,
                    } },
                ] },
            ],
        });
        let (_, report) = cook_level(
            level,
            &registry,
            &AssetResolver::new(root, None),
            &mut AssetSet::default(),
            "main.level",
        );
        assert_eq!(
            report.placed,
            [
                component(
                    "TestMeshComponent",
                    &json!({ "mesh_asset": "meshes/rock.mesh", "virtual_geometry": true }),
                ),
                component(
                    "TestMeshComponent",
                    &json!({ "mesh_asset": "meshes/tree.mesh", "impostor": true }),
                ),
            ]
        );
    }

    fn write_input_project() -> tempfile::TempDir {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        std::fs::create_dir_all(root.join("input")).unwrap();
        std::fs::write(
            root.join("input/IA_ProbeTap.inputaction"),
            json!({
                "id": "11111111-1111-4111-8111-111111111111",
                "identifier": "IA_ProbeTap",
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            root.join("input/Game.inputmap"),
            json!({
                "id": "22222222-2222-4222-8222-222222222222",
                "categories": [{
                    "id": 1,
                    "name": "Probe",
                    "entries": [{
                        "id": 1,
                        "key": "Keyboard.KeyT",
                        "action": { "id": "11111111-1111-4111-8111-111111111111" },
                    }],
                }],
            })
            .to_string(),
        )
        .unwrap();
        // An action nothing names: it must not ship.
        std::fs::write(
            root.join("input/IA_Unused.inputaction"),
            json!({
                "id": "33333333-3333-4333-8333-333333333333",
                "identifier": "IA_Unused",
            })
            .to_string(),
        )
        .unwrap();
        project
    }

    /// Files of a plugin's own, which the engine knows nothing of.
    #[test]
    fn a_plugins_files_named_by_path_are_assets_and_name_others() {
        static READER: PathFileReader = PathFileReader {
            origin: "test",
            extension: "goo",
            needs: |bytes| vec![String::from_utf8_lossy(bytes).into_owned()],
        };
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        std::fs::create_dir_all(root.join("assets/stuff")).unwrap();
        std::fs::write(root.join("assets/stuff/slime.goo"), "stuff/reek.goo").unwrap();
        let resolver = AssetResolver::new(root, None);
        let placed =
            || json!({ "what": "stuff/slime.goo", "other": "slime", "all": ["stuff/gone.goo"] });
        let (mut value, mut assets) = (placed(), AssetSet::default());
        rewrite_assets(&mut value, &resolver, &mut assets, "level");
        assert_eq!(value, placed());
        assert!(assets.assets.is_empty() && assets.unresolved.is_empty());

        let resolver = resolver.with_path_files([&READER].into_iter());
        rewrite_assets(&mut value, &resolver, &mut assets, "level");
        assert_eq!(value["what"], "assets/stuff/slime.goo");
        assert_eq!(value["other"], "slime");
        assert_eq!(
            assets.unresolved,
            [("level.all[0]".to_owned(), "stuff/gone.goo".to_owned())]
        );
        let source = &assets.assets["assets/stuff/slime.goo"];
        let needs = resolver.path_needs(source, &std::fs::read(source).unwrap());
        assert_eq!(needs, ["stuff/reek.goo"]);
        assert!(resolver.path_needs(Path::new("rock.mesh"), b"x").is_empty());
    }

    #[test]
    fn the_levels_mappings_and_the_actions_they_and_classes_name_are_gathered() {
        let project = write_input_project();
        let resolver = AssetResolver::new(project.path(), None);
        let deps = input_dependencies(
            project.path(),
            &resolver,
            &["input/Game.inputmap".to_owned()],
            &[("ProbePawn", "IA_ProbeTap".to_owned())],
        );
        let ids: Vec<&str> = deps.files.keys().map(String::as_str).collect();
        assert_eq!(
            ids,
            ["input/Game.inputmap", "input/IA_ProbeTap.inputaction"],
            "the named mapping and its action ship, the unused one does not"
        );
        assert!(deps.unresolved.is_empty(), "{:?}", deps.unresolved);
    }

    #[test]
    fn a_mapping_named_by_id_ships_and_a_missing_reference_is_reported() {
        let project = write_input_project();
        let resolver = AssetResolver::new(project.path(), None);
        // The mapping by its id, and an action a class names that has no file.
        let deps = input_dependencies(
            project.path(),
            &resolver,
            &["22222222-2222-4222-8222-222222222222".to_owned()],
            &[("ProbePawn", "IA_Gone".to_owned())],
        );
        let ids: Vec<&str> = deps.files.keys().map(String::as_str).collect();
        assert_eq!(
            ids,
            ["input/Game.inputmap", "input/IA_ProbeTap.inputaction"],
            "the id-named mapping ships, and so does the action it binds"
        );
        assert_eq!(deps.unresolved.len(), 1, "{:?}", deps.unresolved);
        assert!(deps.unresolved[0].1.contains("IA_Gone"));
    }

    #[test]
    fn a_level_naming_nothing_that_exists_is_reported() {
        let project = write_input_project();
        let resolver = AssetResolver::new(project.path(), None);
        let deps = input_dependencies(
            project.path(),
            &resolver,
            &["input/Gone.inputmap".to_owned(), "".to_owned()],
            &[],
        );
        assert!(deps.files.is_empty(), "{:?}", deps.files);
        assert_eq!(deps.unresolved.len(), 1, "{:?}", deps.unresolved);
        assert!(deps.unresolved[0].1.contains("Gone.inputmap"));
    }
}
