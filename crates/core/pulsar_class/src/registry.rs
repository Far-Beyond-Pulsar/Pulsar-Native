//! Class registry: GUID → class directory. Classes are found in
//! `<project>/src/classes/*` and, anywhere in the project, in Blueprint
//! class folders named `<Name>.class/` (what the content browser creates).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use engine_fs::virtual_fs::{self, is_plugin_examples_path};
use serde_json::Value;

use crate::component::ClassInstance;
use crate::id::{ensure_class_id, ClassId, CLASS_META_FILE};
use crate::prefab::{PrefabAsset, PREFAB_FILE};

/// One class found on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassEntry {
    pub id: ClassId,
    /// Class name: the directory name without a `.class` extension
    /// ([`class_name_of_dir`]), which is also the compiled module's name.
    pub name: String,
    pub dir: PathBuf,
}

impl ClassEntry {
    /// Load the class's current definition from disk.
    pub fn load_definition(&self) -> Result<ClassDefinition, String> {
        if let Some(class) = crate::code::by_id(&self.id) {
            return class.definition(self.dir.clone());
        }
        // Prefab first: a level placing the class needs stable slot ids, so
        // this repairs on load (replaced readable ids are recorded in
        // class.json, which is read after). A failed save is reported.
        let (prefab, outcome) = PrefabAsset::load_and_repair(&self.dir)?;
        if let crate::prefab::RepairOutcome::Failed(error) = outcome {
            tracing::warn!(
                class = %self.name,
                "Class prefab slot ids are not saved and will change next load: {error}"
            );
        }
        let slot_aliases = crate::id::ClassMeta::read(&self.dir)
            .map(|meta| meta.slot_aliases)
            .unwrap_or_default();
        // Definitions are read off the UI thread to build instances on it; a
        // construction hook's module is read with them.
        crate::construction::read_ahead(self);
        Ok(ClassDefinition {
            id: self.id.clone(),
            name: self.name.clone(),
            dir: self.dir.clone(),
            prefab,
            slot_aliases,
        })
    }
}

/// A class's definition as instances are built from it.
#[derive(Clone, Debug, Default)]
pub struct ClassDefinition {
    pub id: ClassId,
    pub name: String,
    pub dir: PathBuf,
    /// Components with slot ids filled in, plus variable defaults.
    pub prefab: PrefabAsset,
    /// Replaced slot id → current slot UUID (`class.json`'s `slot_aliases`),
    /// for overrides saved before the replacement.
    pub slot_aliases: std::collections::BTreeMap<String, String>,
}

/// Value kind of a class script variable, as the instance details panel
/// edits it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VariableKind {
    Bool,
    Int,
    Float,
    String,
    /// Any other script type (entity, component, value types): shown, but
    /// not editable as a plain value.
    Other(String),
}

/// One script variable of a class, with its class default.
#[derive(Clone, Debug, PartialEq)]
pub struct ClassVariable {
    pub name: String,
    /// What the compiled module knows it by when it is renamed. An override
    /// can name it instead of the name.
    pub id: Option<String>,
    pub kind: VariableKind,
    /// The class default in its natural JSON form (`5.0`, `true`, `"hi"`).
    pub default: Value,
}

/// The script variables of a class, and whether they are known for certain.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClassVariables {
    pub list: Vec<ClassVariable>,
    /// The class's compiled module names them. Without it, only those with a
    /// default are listed, with their kind inferred.
    pub compiled: bool,
}

impl VariableKind {
    fn from_script_type(ty: &Value) -> Self {
        match ty.get("kind").and_then(Value::as_str) {
            Some("bool") => Self::Bool,
            Some("int") => Self::Int,
            Some("float") => Self::Float,
            Some("str") => Self::String,
            Some(other) => Self::Other(other.to_string()),
            None => Self::Other(ty.to_string()),
        }
    }

    fn infer(value: &Value) -> Self {
        match value {
            Value::Bool(_) => Self::Bool,
            Value::Number(n) if n.is_i64() || n.is_u64() => Self::Int,
            Value::Number(_) => Self::Float,
            _ => Self::String,
        }
    }

    /// Whether a script variable of this kind takes `value`, by the rules a
    /// script reads a level's values with. A kind that is
    /// not edited as a plain value is not judged.
    pub fn fits(&self, value: &Value) -> bool {
        match self {
            Self::Bool => value.is_boolean(),
            Self::Int => value.as_i64().is_some(),
            // What has no number in JSON is saved as text (`inf`).
            Self::Float => {
                value.is_number()
                    || value
                        .as_str()
                        .and_then(|text| text.trim().parse::<f64>().ok())
                        .is_some_and(|number| !number.is_finite())
            }
            Self::String => value.is_string(),
            Self::Other(_) => true,
        }
    }

    /// `value` (possibly a string, as blueprint defaults are stored) in this
    /// kind's JSON form; the kind's zero when it does not convert.
    pub fn coerce(&self, value: Option<&Value>) -> Value {
        let parsed = match value {
            Some(Value::String(s)) if *self != Self::String => {
                serde_json::from_str::<Value>(s).ok()
            }
            other => other.cloned(),
        };
        match self {
            Self::Bool => Value::Bool(parsed.and_then(|v| v.as_bool()).unwrap_or(false)),
            Self::Int => Value::from(
                parsed
                    .and_then(|v| v.as_f64())
                    .map(|f| f as i64)
                    .unwrap_or(0),
            ),
            Self::Float => Value::from(parsed.and_then(|v| v.as_f64()).unwrap_or(0.0)),
            Self::String => Value::String(
                parsed
                    .map(|v| {
                        v.as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| v.to_string())
                    })
                    .unwrap_or_default(),
            ),
            Self::Other(_) => parsed.unwrap_or(Value::Null),
        }
    }
}

impl ClassDefinition {
    /// The class's script variables: those its compiled module declares
    /// (the project's module store, [`crate::modules`]), with defaults from
    /// the prefab's blueprint defaults. Hidden variables (`__…`, e.g.
    /// component-slot handles) are left out. Without a compiled module, the
    /// prefab's variable defaults are listed with their kind inferred.
    pub fn variables(&self) -> Vec<ClassVariable> {
        self.class_variables().list
    }

    /// [`variables`](Self::variables), and whether a compiled module names
    /// them. Reads the module.
    pub fn class_variables(&self) -> ClassVariables {
        let defaults = self.prefab.variable_defaults();
        let module = project_root_of_class_dir(&self.dir)
            .map(|root| crate::modules::ModuleStore::of_project(&root).module_path(&self.id))
            .and_then(|path| engine_fs::virtual_fs::read_file(&path).ok())
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        let mut out: Vec<ClassVariable> = Vec::new();
        let compiled = module.is_some();
        if let Some(vars) = module
            .as_ref()
            .and_then(|m| m.get("variables"))
            .and_then(Value::as_array)
        {
            for var in vars {
                let Some(name) = var.get("name").and_then(Value::as_str) else {
                    continue;
                };
                if name.starts_with("__") {
                    continue;
                }
                let kind = var
                    .get("ty")
                    .map(VariableKind::from_script_type)
                    .unwrap_or(VariableKind::Other(String::new()));
                let default = kind.coerce(defaults.get(name));
                out.push(ClassVariable {
                    name: name.to_string(),
                    id: var.get("id").and_then(Value::as_str).map(str::to_string),
                    kind,
                    default,
                });
            }
        }
        let mut extra: Vec<(&String, &Value)> = defaults
            .iter()
            .filter(|(name, _)| !out.iter().any(|v| &v.name == *name))
            .collect();
        extra.sort_by(|a, b| a.0.cmp(b.0));
        for (name, raw) in extra {
            let parsed = match raw {
                Value::String(s) => {
                    serde_json::from_str::<Value>(s).unwrap_or_else(|_| raw.clone())
                }
                other => other.clone(),
            };
            let kind = VariableKind::infer(&parsed);
            out.push(ClassVariable {
                name: name.clone(),
                id: None,
                default: kind.coerce(Some(raw)),
                kind,
            });
        }
        ClassVariables {
            list: out,
            compiled,
        }
    }
}

/// Every class of one project, indexed by GUID.
#[derive(Clone, Debug, Default)]
pub struct ClassRegistry {
    entries: Vec<ClassEntry>,
    /// Classes that do not have exactly one language, found by the scan
    /// ([`ClassProblem`]); empty for a registry built from known entries.
    problems: Vec<crate::language::ClassProblem>,
    /// Definitions read ahead ([`ClassRegistry::read_definitions`]).
    read: Option<Arc<ReadDefinitions>>,
}

/// Definitions read ahead, good until a class changes.
#[derive(Debug)]
struct ReadDefinitions {
    changes: u64,
    by_id: HashMap<ClassId, ClassDefinition>,
}

/// How many class changes [`note_class_changed`] has been told of.
static CLASS_CHANGES: AtomicU64 = AtomicU64::new(0);

/// A class changed on disk: definitions read ahead are read again when next
/// asked for.
pub fn note_class_changed() {
    CLASS_CHANGES.fetch_add(1, Ordering::Relaxed);
}

/// `<project>/src/classes`.
pub fn classes_dir(project_root: &Path) -> PathBuf {
    project_root.join("src").join("classes")
}

/// Where a game writes the folders of its Rust classes
/// ([`crate::code::export`]): `<project>/.pulsar/build/classes`. Named
/// here because the scan skips hidden directories.
pub fn code_classes_dir(project_root: &Path) -> PathBuf {
    project_root.join(".pulsar").join("build").join("classes")
}

/// The extension of Blueprint class folders (`<Name>.class/`).
pub const CLASS_DIR_EXTENSION: &str = "class";

/// `name` without a trailing `.class` extension.
pub fn strip_class_ext(name: &str) -> &str {
    name.strip_suffix(".class")
        .filter(|n| !n.is_empty())
        .unwrap_or(name)
}

/// The class name of a class directory: its folder name without a
/// `.class` extension (`Door.class/` and `src/classes/Door/` are both
/// `Door`).
pub fn class_name_of_dir(dir: &Path) -> String {
    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    strip_class_ext(name).to_string()
}

/// An id for a class whose name is not enough to tell it apart. A mounted
/// class is named by its place under `plugins/`, the same on every scan and
/// every machine; any other (its `class.json` could not be written) by a
/// number after its name.
fn distinct_fallback_id(name: &str, dir: &Path, taken: &HashMap<ClassId, usize>) -> ClassId {
    let plugins = dir
        .ancestors()
        .filter(|at| virtual_fs::is_mounted(at))
        .last();
    if let Some(place) = plugins.and_then(|plugins| dir.strip_prefix(plugins).ok()) {
        return ClassId(format!(
            "name:{}",
            place.to_string_lossy().replace('\\', "/")
        ));
    }
    let mut number = 2;
    loop {
        let id = ClassId(format!("name:{name}#{number}"));
        if !taken.contains_key(&id) {
            return id;
        }
        number += 1;
    }
}

/// Directories never searched for classes.
fn skip_when_searching(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "target" | "node_modules" | "Content" | "build" | "dist"
        )
}

/// Every class directory of the project at `project_root`: the class
/// directories in `<project>/src/classes`, plus every `<Name>.class/`
/// folder anywhere under the project (hidden directories, `target` and
/// build outputs are skipped; a class folder's own contents are not
/// searched). Sorted, without duplicates.
pub fn find_class_dirs(project_root: &Path) -> Vec<PathBuf> {
    // The plugins' folders (`plugins/<name>/`: the Gameplay plugin's default player
    // character) are part of the project only once it is mounted. A process that
    // was not the one that opened the project (a plugin library has its own copy of
    // `engine_fs`, with no mount of the host's) mounts it here, idempotently,
    // before it lists anything, as `pulsar_traits`' index does.
    virtual_fs::mount_project(project_root);
    let mut found: Vec<PathBuf> = Vec::new();
    for classes in [classes_dir(project_root), code_classes_dir(project_root)] {
        let entries = virtual_fs::list_dir(&classes).into_iter().flatten();
        found.extend(
            entries
                .map(|e| classes.join(&e.name))
                .filter(|p| is_class_dir(p)),
        );
    }
    let mut stack = vec![(project_root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = virtual_fs::list_dir(&dir) else {
            continue;
        };
        for entry in entries {
            let path = dir.join(&entry.name);
            if !entry.is_dir {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if skip_when_searching(name) {
                continue;
            }
            // Plugin snapshots expose their sample projects through the
            // project's virtual filesystem. Those classes are not project
            // content and must not enter its class registry. A project may
            // still reference plugin-owned classes outside an `examples/`
            // tree; only the sample tree is excluded here.
            if is_plugin_examples_path(project_root, &path) {
                continue;
            }
            let is_class_folder =
                path.extension().and_then(|e| e.to_str()) == Some(CLASS_DIR_EXTENSION);
            if is_class_folder && is_class_dir(&path) {
                found.push(path);
            } else if !is_class_folder && depth < 16 && !is_class_dir(&path) {
                stack.push((path, depth + 1));
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

/// The project a class directory belongs to: `<project>` for
/// `<project>/src/classes/<Name>`, otherwise the nearest ancestor holding
/// a `Pulsar.toml`, a `Pulsar/` directory or a `Cargo.toml`.
pub fn project_root_of_class_dir(class_dir: &Path) -> Option<PathBuf> {
    // A class a plugin provides (`<project>/plugins/...`) belongs to the
    // project the folder is mounted in, whether or not that project has any of
    // the marker files below: walking up would pick an unrelated folder above it
    // (the engine's app data is a `Pulsar/` directory too). A plugin's own
    // folder, which looks like a project's `Pulsar/`, is never the project.
    if let Some(plugins) = class_dir
        .ancestors()
        .filter(|dir| virtual_fs::is_mounted(dir))
        .last()
    {
        return plugins.parent().map(Path::to_path_buf);
    }
    let parent = class_dir.parent()?;
    if parent.file_name().and_then(|n| n.to_str()) == Some("classes") {
        if let Some(src) = parent
            .parent()
            .filter(|p| p.file_name().and_then(|n| n.to_str()) == Some("src"))
        {
            if let Some(root) = src.parent() {
                return Some(root.to_path_buf());
            }
        }
    }
    parent
        .ancestors()
        .find(|dir| {
            virtual_fs::is_file(&dir.join("Pulsar.toml"))
                || virtual_fs::is_dir(&dir.join("Pulsar"))
                || virtual_fs::is_file(&dir.join("Cargo.toml"))
        })
        .map(Path::to_path_buf)
}

/// Whether `dir` looks like a class directory: it has class metadata, a
/// prefab, or a class marker of any enabled language
/// (`pulsar_language::Language::class_markers`, from the language registry:
/// a disabled plugin's classes are not found). A class from before the module
/// store may have only its old compiled module (`events/.build/module.json`):
/// it is found, so the store's migration
/// (`crate::modules::migrate_legacy_modules`) can move it.
pub fn is_class_dir(dir: &Path) -> bool {
    let module = dir.join("events").join(".build").join("module.json");
    virtual_fs::is_dir(dir)
        && ([CLASS_META_FILE, PREFAB_FILE]
            .iter()
            .any(|f| virtual_fs::is_file(&dir.join(f)))
            || pulsar_language::LanguageRegistry::current().is_class_dir(dir)
            || virtual_fs::is_file(&module))
}

/// Copy a class directory into the project's classes directory as a new,
/// editable class: the one action that turns a read-only class — a plugin's
/// `PlayerCharacter.class`, served from its mount — into one the project can
/// change.
///
/// The copy keeps the source's contents (graph, prefab, module) but is given a
/// fresh class id: the class-id rule gives a copied class directory a new id
/// rather than the one it was copied from, so the two never share one and the
/// source keeps its own. The source is not modified. Returns the new class
/// directory.
pub fn copy_class_dir(src: &Path, project_root: &Path) -> Result<PathBuf, String> {
    virtual_fs::mount_project(project_root);
    if !is_class_dir(src) {
        return Err(format!("{} is not a class directory", src.display()));
    }
    let name = class_name_of_dir(src);
    let parent = classes_dir(project_root);
    virtual_fs::create_dir_all(&parent)
        .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
    let mut dest = parent.join(format!("{name}.{CLASS_DIR_EXTENSION}"));
    let mut copy = 1;
    while virtual_fs::exists(&dest).unwrap_or(false) {
        dest = parent.join(format!("{name}_copy{copy}.{CLASS_DIR_EXTENSION}"));
        copy += 1;
    }
    copy_dir_virtual(src, &dest)?;
    crate::id::assign_fresh_class_id(&dest)?;
    Ok(dest)
}

/// Copy `src` into `dst` (created if absent) through the virtual filesystem,
/// so a read-only mount is read and the project is written.
fn copy_dir_virtual(src: &Path, dst: &Path) -> Result<(), String> {
    virtual_fs::create_dir_all(dst)
        .map_err(|error| format!("could not create {}: {error}", dst.display()))?;
    for entry in virtual_fs::list_dir(src).map_err(|error| error.to_string())? {
        let from = src.join(&entry.name);
        let to = dst.join(&entry.name);
        if entry.is_dir {
            copy_dir_virtual(&from, &to)?;
        } else {
            let bytes = virtual_fs::read_file(&from).map_err(|error| error.to_string())?;
            virtual_fs::create_file(&to, &bytes).map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

impl ClassRegistry {
    /// The project's classes: from its class index (`Pulsar/class_index.json`,
    /// written into packaged content, where nothing is scanned or
    /// written), otherwise by scanning `<project>/src/classes/*` and
    /// assigning a GUID to every class that has none yet.
    /// The classes this program's code defines ([`crate::code`]) are in it
    /// with or without a folder.
    pub fn scan(project_root: &Path) -> Self {
        let mut registry = match ClassIndex::read(project_root) {
            Some(index) => {
                let mut registry = index.registry(project_root);
                registry
                    .entries
                    .retain(|entry| !is_plugin_examples_path(project_root, &entry.dir));
                registry
            }
            None => Self::from_dirs(find_class_dirs(project_root)),
        };
        for entry in crate::code::entries(project_root) {
            if registry.by_id(&entry.id).is_none() {
                registry.entries.push(entry);
            }
        }
        registry
    }

    /// Scan one classes directory (its direct children only).
    pub fn scan_classes_dir(dir: &Path) -> Self {
        let dirs: Vec<PathBuf> = virtual_fs::list_dir(dir)
            .map(|entries| {
                entries
                    .into_iter()
                    .map(|e| dir.join(&e.name))
                    .filter(|p| is_class_dir(p))
                    .collect()
            })
            .unwrap_or_default();
        Self::from_dirs(dirs)
    }

    /// A registry of these class directories, assigning a GUID to any
    /// that has none yet.
    ///
    /// When two share an id the later one gets another, except that a class of
    /// a mounted folder (a plugin's or a package's, `plugins/...`) always
    /// gives way to the project's own, whatever their order: its files are
    /// read-only, and no id of theirs may make the project's be rewritten.
    pub fn from_dirs(mut dirs: Vec<PathBuf>) -> Self {
        dirs.sort();
        dirs.dedup();
        let mut registry = Self::default();
        let mounted: Vec<bool> = dirs.iter().map(|dir| virtual_fs::is_mounted(dir)).collect();
        // The project's own classes claim their ids first; the entries keep
        // the sorted order.
        let mut claim: Vec<usize> = (0..dirs.len()).collect();
        claim.sort_by_key(|&index| mounted[index]);
        let mut found: Vec<Option<ClassEntry>> = vec![None; dirs.len()];
        let mut taken: HashMap<ClassId, usize> = HashMap::new();
        for index in claim {
            let dir = &dirs[index];
            let name = class_name_of_dir(dir);
            let mut id = ensure_class_id(dir);
            if let Some(&first) = taken.get(&id) {
                if mounted[index] {
                    tracing::warn!(
                        dir = %dir.display(),
                        other = %dirs[first].display(),
                        %id,
                        "Duplicate class id; the read-only class is known by its name"
                    );
                    id = crate::id::fallback_class_id(&name);
                } else {
                    // A copied class dir brought its class.json along. Keep the
                    // first (sorted) one; the copy gets a fresh id.
                    tracing::warn!(dir = %dir.display(), %id, "Duplicate class id; assigning a new one");
                    let mut meta = crate::id::ClassMeta::read(dir).unwrap_or_default();
                    meta.class_id = ClassId::new_random();
                    id = match meta.write(dir) {
                        Ok(()) => meta.class_id,
                        Err(_) => crate::id::fallback_class_id(&name),
                    };
                }
            }
            // A name-derived id can be held too: two read-only classes of one
            // name, say a copy of a class in each of two packages.
            if taken.contains_key(&id) {
                id = distinct_fallback_id(&name, dir, &taken);
            }
            taken.insert(id.clone(), index);
            found[index] = Some(ClassEntry {
                id,
                name,
                dir: dir.clone(),
            });
        }
        registry.entries = found.into_iter().flatten().collect();
        registry.problems = crate::language::problems_of_dirs(&dirs);
        registry
    }

    /// Build a registry from known entries (tests, tools).
    pub fn from_entries(entries: Vec<ClassEntry>) -> Self {
        Self {
            entries,
            problems: Vec::new(),
            read: None,
        }
    }

    /// The classes with a problem the one-language rule found at scan: a
    /// class that is two languages', or whose module another language wrote.
    pub fn problems(&self) -> &[crate::language::ClassProblem] {
        &self.problems
    }

    pub fn entries(&self) -> &[ClassEntry] {
        &self.entries
    }

    pub fn by_id(&self, id: &ClassId) -> Option<&ClassEntry> {
        self.entries.iter().find(|e| &e.id == id)
    }

    /// The class a project-relative `asset` path belongs to: the class whose
    /// folder is the asset's folder (`classes/Hero.class/graph_save.json` is in
    /// the folder of `Hero`), or the asset itself when it is the folder. Paths
    /// compare as the project writes them (forward slashes, case-insensitive on
    /// Windows), relative to `root`.
    ///
    /// This is how a level's role names its class. It does not guess a class name
    /// from a marker file's name: a shipped game links no language, so it cannot
    /// know which file names are markers, but it has the class index, which says
    /// where every class is.
    pub fn by_asset(&self, root: &Path, asset: &str) -> Option<&ClassEntry> {
        let comparable = |path: &Path| {
            let text = path.to_string_lossy().replace('\\', "/");
            let text = text.trim_matches('/').to_owned();
            if cfg!(windows) {
                text.to_ascii_lowercase()
            } else {
                text
            }
        };
        let asset = Path::new(asset);
        let folders = [asset.parent(), Some(asset)];
        self.entries.iter().find(|entry| {
            let Ok(relative) = entry.dir.strip_prefix(root) else {
                return false;
            };
            let relative = comparable(relative);
            folders
                .iter()
                .flatten()
                .any(|folder| !folder.as_os_str().is_empty() && comparable(folder) == relative)
        })
    }

    /// The class named `name`. A `.class` extension on `name` (a folder
    /// name, as older levels recorded it) is ignored.
    pub fn by_name(&self, name: &str) -> Option<&ClassEntry> {
        let name = strip_class_ext(name);
        self.entries.iter().find(|e| e.name == name)
    }

    /// Resolve an instance's class: by GUID, then by its `class_name` hint.
    pub fn resolve(&self, instance: &ClassInstance) -> Option<&ClassEntry> {
        if !instance.class.is_empty() {
            if let Some(entry) = self.by_id(&instance.class) {
                return Some(entry);
            }
        }
        (!instance.class_name.is_empty())
            .then(|| self.by_name(&instance.class_name))
            .flatten()
    }

    /// Resolve a legacy `ScriptComponent.script_asset` path (absolute,
    /// project-relative, or from another machine) to a class: the same
    /// directory when it exists here, otherwise a class with the same
    /// directory name.
    pub fn resolve_script_asset(&self, script_asset: &str) -> Option<&ClassEntry> {
        let trimmed = script_asset.trim().trim_end_matches(['/', '\\']);
        if trimmed.is_empty() {
            return None;
        }
        let path = Path::new(trimmed);
        if let Ok(canonical) = virtual_fs::canonicalize(path) {
            if let Some(entry) = self.entries.iter().find(|e| {
                virtual_fs::canonicalize(&e.dir).ok().as_deref() == Some(canonical.as_path())
            }) {
                return Some(entry);
            }
        }
        let name = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
        self.by_name(name)
    }

    /// Read every class's definition now, for
    /// [`definition_for`](Self::definition_for) on a thread that may not read
    /// the disk. Reads it itself: call it from one that may.
    pub fn read_definitions(&mut self) {
        // Before reading: a change during it leaves the result unused.
        let changes = CLASS_CHANGES.load(Ordering::Relaxed);
        let by_id = self
            .entries
            .iter()
            // One that does not read is reported when it is asked for.
            .filter_map(|entry| Some((entry.id.clone(), entry.load_definition().ok()?)))
            .collect();
        self.read = Some(Arc::new(ReadDefinitions { changes, by_id }));
    }

    /// Load the definition of the class `instance` refers to.
    pub fn definition_for(&self, instance: &ClassInstance) -> Option<ClassDefinition> {
        let entry = self.resolve(instance)?;
        let read = self
            .read
            .as_deref()
            .filter(|read| read.changes == CLASS_CHANGES.load(Ordering::Relaxed));
        if let Some(def) = read.and_then(|read| read.by_id.get(&entry.id)) {
            return Some(def.clone());
        }
        match entry.load_definition() {
            Ok(def) => Some(def),
            Err(error) => {
                tracing::warn!(class = %entry.name, "Class definition unreadable: {error}");
                None
            }
        }
    }
}

/// The class index file, relative to the project (or content) root.
pub const CLASS_INDEX_FILE: &str = "Pulsar/class_index.json";

/// One class in a [`ClassIndex`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClassIndexEntry {
    pub id: ClassId,
    pub name: String,
    /// The class directory, relative to the root, `/`-separated.
    pub dir: String,
}

/// Class GUID -> class directory, resolved ahead of time (by the
/// packager) so a packaged game never scans or writes class directories.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClassIndex {
    pub format: u32,
    pub classes: Vec<ClassIndexEntry>,
}

impl ClassIndex {
    pub const FORMAT: u32 = 1;

    /// The index of `registry`'s classes, with directories relative to
    /// `root`. Classes outside `root` are left out.
    pub fn from_registry(registry: &ClassRegistry, root: &Path) -> Self {
        let classes = registry
            .entries()
            .iter()
            .filter_map(|entry| {
                let rel = entry.dir.strip_prefix(root).ok()?;
                let dir = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                Some(ClassIndexEntry {
                    id: entry.id.clone(),
                    name: entry.name.clone(),
                    dir,
                })
            })
            .collect();
        Self {
            format: Self::FORMAT,
            classes,
        }
    }

    /// Read `<root>/Pulsar/class_index.json` (through the virtual
    /// filesystem). `None` when there is none.
    pub fn read(root: &Path) -> Option<Self> {
        let bytes = engine_fs::virtual_fs::read_file(&root.join(CLASS_INDEX_FILE)).ok()?;
        match serde_json::from_slice(&bytes) {
            Ok(index) => Some(index),
            Err(error) => {
                tracing::warn!(root = %root.display(), "Unreadable class index: {error}");
                None
            }
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
    }

    /// The registry these classes form under `root`.
    pub fn registry(&self, root: &Path) -> ClassRegistry {
        ClassRegistry::from_entries(
            self.classes
                .iter()
                .map(|c| ClassEntry {
                    id: c.id.clone(),
                    name: c.name.clone(),
                    dir: root.join(&c.dir),
                })
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_asset_path_names_the_class_whose_folder_holds_it() {
        let root = Path::new("/project");
        let registry = ClassRegistry::from_entries(vec![
            ClassEntry {
                id: ClassId::from("a"),
                name: "RoleProbeMode".into(),
                dir: root.join("classes/RoleProbeMode.class"),
            },
            ClassEntry {
                id: ClassId::from("b"),
                name: "PlayerCharacter".into(),
                dir: root.join("plugins/Gameplay/classes/PlayerCharacter.class"),
            },
        ]);
        // No language is registered here (as in a shipped game): the folder decides.
        let class = |asset: &str| registry.by_asset(root, asset).map(|e| e.name.as_str());
        assert_eq!(
            class("classes/RoleProbeMode.class/graph_save.json"),
            Some("RoleProbeMode")
        );
        assert_eq!(
            class("plugins/Gameplay/classes/PlayerCharacter.class/graph_save.json"),
            Some("PlayerCharacter")
        );
        assert_eq!(class("classes/RoleProbeMode.class"), Some("RoleProbeMode"));
        assert_eq!(class("classes/Other.class/graph_save.json"), None);
        assert_eq!(class("graph_save.json"), None);
    }

    #[test]
    fn a_class_index_replaces_the_scan() {
        let root = tempfile::tempdir().unwrap();
        let classes = classes_dir(root.path());
        std::fs::create_dir_all(classes.join("Lamp")).unwrap();
        std::fs::write(classes.join("Lamp").join("graph_save.json"), "{}").unwrap();
        let scanned = ClassRegistry::scan(root.path());
        let index = ClassIndex::from_registry(&scanned, root.path());
        assert_eq!(index.classes[0].dir, "src/classes/Lamp");

        // Elsewhere (a packaged game): only the index, no class dirs to scan.
        let shipped = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(shipped.path().join("Pulsar")).unwrap();
        std::fs::write(shipped.path().join(CLASS_INDEX_FILE), index.to_json()).unwrap();
        let registry = ClassRegistry::scan(shipped.path());
        let lamp = registry.by_name("Lamp").unwrap();
        assert_eq!(lamp.id, scanned.by_name("Lamp").unwrap().id);
        assert_eq!(lamp.dir, shipped.path().join("src/classes/Lamp"));
    }

    #[test]
    fn class_folders_anywhere_in_the_project_are_classes_named_without_extension() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        std::fs::create_dir_all(root.join("Pulsar")).unwrap();
        for dir in [
            "src/classes/Door",
            "content/blueprints/NewBlueprintClass.class",
            "Lamp.class",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("graph_save.json"), "{}").unwrap();
        }
        // Build outputs and hidden directories are not searched.
        for dir in ["target/debug/Stale.class", ".git/Old.class"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("graph_save.json"), "{}").unwrap();
        }

        let registry = ClassRegistry::scan(root);
        let mut names: Vec<_> = registry.entries().iter().map(|e| e.name.clone()).collect();
        names.sort();
        assert_eq!(names, ["Door", "Lamp", "NewBlueprintClass"]);

        let class = registry
            .by_name("NewBlueprintClass")
            .expect("found by name");
        assert_eq!(
            class.dir,
            root.join("content/blueprints/NewBlueprintClass.class")
        );
        // Levels saved before names dropped the extension still resolve.
        assert_eq!(
            registry.by_name("NewBlueprintClass.class").map(|e| &e.id),
            Some(&class.id)
        );
        let instance = ClassInstance::new(class.id.clone(), "NewBlueprintClass.class");
        assert_eq!(
            registry.resolve(&instance).map(|e| &e.name),
            Some(&class.name)
        );
        assert_eq!(project_root_of_class_dir(&class.dir).as_deref(), Some(root));
    }

    #[test]
    fn scan_assigns_ids_and_resolves_paths() {
        let root = tempfile::tempdir().unwrap();
        let classes = classes_dir(root.path());
        std::fs::create_dir_all(classes.join("Lamp")).unwrap();
        std::fs::write(classes.join("Lamp").join("graph_save.json"), "{}").unwrap();
        std::fs::create_dir_all(classes.join("NotAClass")).unwrap();

        let registry = ClassRegistry::scan(root.path());
        assert_eq!(registry.entries().len(), 1);
        let lamp = registry.by_name("Lamp").unwrap().clone();
        assert!(!lamp.id.is_empty());

        // Stable across rescans.
        assert_eq!(
            ClassRegistry::scan(root.path()).by_name("Lamp").unwrap().id,
            lamp.id
        );

        // Legacy absolute path, this machine and another machine.
        let here = classes.join("Lamp").display().to_string();
        assert_eq!(registry.resolve_script_asset(&here).unwrap().id, lamp.id);
        assert_eq!(
            registry
                .resolve_script_asset("D:\\Other\\Project\\src\\classes\\Lamp\\")
                .unwrap()
                .id,
            lamp.id
        );
        assert!(registry.resolve_script_asset("/x/Missing").is_none());
    }

    #[test]
    fn copying_a_class_dir_into_the_project_gives_the_copy_a_fresh_id() {
        let project = tempfile::tempdir().unwrap();
        // The source stands in for a plugin's read-only class folder.
        let source = tempfile::tempdir().unwrap();
        let src = source.path().join("PlayerCharacter.class");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("class.json"), r#"{"class_id":"plugin-guid"}"#).unwrap();
        std::fs::write(src.join("graph_save.json"), "{}").unwrap();
        std::fs::write(src.join("prefab.json"), "{}").unwrap();

        let dest = copy_class_dir(&src, project.path()).unwrap();

        // It landed in the project's classes directory under the same name.
        assert_eq!(
            dest,
            classes_dir(project.path()).join("PlayerCharacter.class")
        );
        // The contents came along.
        assert!(virtual_fs::is_file(&dest.join("graph_save.json")));
        assert!(virtual_fs::is_file(&dest.join("prefab.json")));
        // The copy got a fresh id, not the source's.
        let id = crate::id::read_class_id(&dest).unwrap();
        assert_ne!(id.as_str(), "plugin-guid");
        // The source is untouched.
        assert_eq!(
            crate::id::read_class_id(&src).unwrap().as_str(),
            "plugin-guid"
        );
    }

    #[test]
    fn the_copied_class_is_a_project_class_of_its_own() {
        let project = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let src = source.path().join("Hero.class");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("class.json"), r#"{"class_id":"plugin-guid"}"#).unwrap();
        std::fs::write(src.join("graph_save.json"), "{}").unwrap();

        let dest = copy_class_dir(&src, project.path()).unwrap();
        let copied_id = crate::id::read_class_id(&dest).unwrap();

        // The project's scan finds the copy as a class with its own id.
        let registry = ClassRegistry::scan(project.path());
        let hero = registry
            .by_name("Hero")
            .expect("the copy is a project class");
        assert_eq!(hero.id, copied_id);
        assert_eq!(hero.dir, dest);
    }

    #[test]
    fn copying_a_class_twice_does_not_collide() {
        let project = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let src = source.path().join("Hero.class");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("class.json"), r#"{"class_id":"plugin-guid"}"#).unwrap();

        let first = copy_class_dir(&src, project.path()).unwrap();
        let second = copy_class_dir(&src, project.path()).unwrap();
        assert_ne!(first, second);
        assert!(virtual_fs::is_dir(&second));
    }
}

#[cfg(test)]
mod variable_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn variables_come_from_the_module_with_prefab_defaults() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join("Pulsar")).unwrap();
        let class_dir = project.path().join("C.class");
        std::fs::create_dir_all(&class_dir).unwrap();
        let entry = ClassEntry {
            id: ClassId::from("c-id"),
            name: "C".into(),
            dir: class_dir.clone(),
        };
        crate::modules::ModuleStore::of_project(project.path())
            .write(
                &entry,
                "blueprint",
                String::new(),
                json!({ "name": "C", "variables": [
                    { "name": "speed", "ty": { "kind": "float" } },
                    { "name": "alive", "ty": { "kind": "bool" } },
                    { "name": "__slot:x", "ty": { "kind": "component", "name": "A" } }
                ] })
                .to_string()
                .as_bytes(),
            )
            .unwrap();
        let mut def = ClassDefinition {
            id: entry.id.clone(),
            dir: class_dir,
            ..Default::default()
        };
        def.prefab.blueprint_class = Some(crate::prefab::BlueprintClassRef {
            class_path: String::new(),
            variable_defaults: [
                ("speed".to_string(), json!("5.0")),
                ("label".to_string(), json!("hi")),
            ]
            .into(),
        });
        let vars = def.variables();
        let names: Vec<_> = vars.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(
            names,
            ["speed", "alive", "label"],
            "hidden slot handles are not variables"
        );
        assert_eq!(vars[0].kind, VariableKind::Float);
        assert_eq!(vars[0].default, json!(5.0));
        assert_eq!(vars[1].default, json!(false));
        assert_eq!(vars[2].kind, VariableKind::String);
        assert_eq!(vars[2].default, json!("hi"));
    }
}
