//! The script side of construction hooks (`pulsar_class::construction`): a
//! class whose compiled script exports `construct` has it run on every
//! instance as it is built, in the level editor and in the game.
//!
//! Instances are built on the UI thread too, so a class's module is read once
//! and kept: the class-registry tasks read it ahead
//! (`pulsar_class::construction::read_ahead`), and it is read again when a
//! change of it is heard of, on the thread that says so. Three say so: the
//! module store (`watch_module_changes`, every write in this process), a watch
//! on the file (another program's writes, in a project whose watcher runs), and
//! a class's asset update (a Play library, which has a bus of its own).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Once};

use engine_fs::watchers::{watch_file, FileWatch};
use pulsar_class::construction::ConstructionHook;
use pulsar_class::modules::{store_folder, watch_module_changes};
use pulsar_class::registry::{ClassDefinition, ClassEntry};
use pulsar_class::{ClassId, ClassInstance};
use pulsar_scene_model::SceneWorldExt as _;
use pulsar_scenedb::{Entity, World};
use pulsar_script_runtime::{ScriptRuntime, CONSTRUCT};
use pulsar_script_vm::Module;

use super::{bind_class_slots, new_runtime};

inventory::submit! {
    ConstructionHook { applies, run }
}

/// A project root and a class.
type Key = (PathBuf, ClassId);

/// A module as last read; `None`: the class has no construction hook.
struct Held {
    entry: ClassEntry,
    folder: String,
    module: Option<Arc<Module>>,
    _watch: FileWatch,
}

#[derive(Default)]
struct Cache {
    held: HashMap<Key, Held>,
    /// How often each store folder was heard to change, and all of them at
    /// once: a read that a change overtook is not kept.
    folders: HashMap<String, u64>,
    all: u64,
}

impl Cache {
    fn changes(&self, folder: &str) -> (u64, u64) {
        (self.all, self.folders.get(folder).copied().unwrap_or(0))
    }
}

fn cache() -> MutexGuard<'static, Cache> {
    static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);
    CACHE.lock().unwrap_or_else(|poison| poison.into_inner())
}

thread_local! {
    /// The runtime the hooks run in, with the module each class has loaded.
    static RUNTIME: RefCell<Option<(ScriptRuntime, HashMap<String, Arc<Module>>)>> =
        const { RefCell::new(None) };
}

/// The class's module, when it has a construction hook.
fn module_of(def: &ClassDefinition) -> Option<Arc<Module>> {
    let root = PathBuf::from(engine_state::get_project_path()?);
    let entry = ClassEntry {
        id: def.id.clone(),
        name: def.name.clone(),
        dir: def.dir.clone(),
    };
    module_in(&root, &entry)
}

/// [`module_of`] in the project at `root`. Reads no file when the module is
/// held.
fn module_in(root: &Path, entry: &ClassEntry) -> Option<Arc<Module>> {
    follow_changes();
    let key = (root.to_path_buf(), entry.id.clone());
    if let Some(held) = cache().held.get(&key) {
        return held.module.clone();
    }
    read(key, entry)
}

fn read(key: Key, entry: &ClassEntry) -> Option<Arc<Module>> {
    let folder = store_folder(&entry.id);
    let before = cache().changes(&folder);
    let path = pulsar_class::module_file(&key.0, entry);
    // Watched before it is read, so no write falls between the two.
    let changed = folder.clone();
    let watch = watch_file(path.clone(), move || module_changed(Some(&changed)));
    let module = engine_fs::virtual_fs::read_file(&path)
        .ok()
        .and_then(|bytes| Module::decode(&bytes).ok())
        .filter(|module| module.functions.iter().any(|f| f.name == CONSTRUCT))
        .map(Arc::new);
    let mut cache = cache();
    if cache.changes(&folder) == before {
        let held = Held {
            entry: entry.clone(),
            folder,
            module: module.clone(),
            _watch: watch,
        };
        cache.held.insert(key, held);
    }
    module
}

/// The module in store folder `folder` changed: read it again where it was
/// held, here, so that the next instance finds it. `None`: any may have, and
/// each is read when next asked for.
fn module_changed(folder: Option<&str>) {
    let stale: Vec<(Key, ClassEntry)> = {
        let mut cache = cache();
        let Some(folder) = folder else {
            cache.all += 1;
            cache.held.clear();
            return;
        };
        *cache.folders.entry(folder.to_owned()).or_default() += 1;
        let stale: Vec<_> = cache
            .held
            .iter()
            .filter(|(_, held)| held.folder == folder)
            .map(|(key, held)| (key.clone(), held.entry.clone()))
            .collect();
        for (key, _) in &stale {
            cache.held.remove(key);
        }
        stale
    };
    for (key, entry) in stale {
        read(key, &entry);
    }
}

/// A class asset update names its class by id, else by folder.
fn asset_updated(event: &pulsar_events::AssetUpdated) {
    let folders: Vec<String> = match (&event.id, &event.path) {
        (Some(id), _) => vec![store_folder(&ClassId::from(id.as_str()))],
        (None, Some(dir)) => {
            let name = pulsar_class::class_name_of_dir(dir);
            cache()
                .held
                .values()
                .filter(|held| held.entry.name == name)
                .map(|held| held.folder.clone())
                .collect()
        }
        (None, None) => Vec::new(),
    };
    for folder in folders {
        module_changed(Some(&folder));
    }
}

/// Listen for changes, before the first module is held.
fn follow_changes() {
    static FOLLOWING: Once = Once::new();
    FOLLOWING.call_once(|| {
        watch_module_changes(module_changed);
        let updates = pulsar_events::subscribe_asset_updates(
            Some(pulsar_events::AssetKind::Blueprint),
            asset_updated,
        );
        // For as long as the process runs.
        std::mem::forget(updates);
    });
}

fn applies(def: &ClassDefinition) -> bool {
    module_of(def).is_some()
}

fn run(world: &mut World, root: Entity, def: &ClassDefinition, instance: &ClassInstance) {
    const ID: &str = "construction";
    let Some(module) = module_of(def) else {
        return;
    };
    let variables: HashMap<String, serde_json::Value> =
        instance.variable_overrides.clone().into_iter().collect();
    let outcome = RUNTIME.with_borrow_mut(|held| -> Result<(), String> {
        let (runtime, loaded) = held.get_or_insert_with(|| (new_runtime(), HashMap::new()));
        let class = module.name.clone();
        if !loaded.get(&class).is_some_and(|m| Arc::ptr_eq(m, &module)) {
            runtime
                .load_class((*module).clone())
                .map_err(|e| e.to_string())?;
            loaded.insert(class.clone(), Arc::clone(&module));
        }
        let entity_for = |id: &str| world.entity_for(id);
        runtime
            .spawn_with_json(ID.to_string(), &class, Some(root), &variables, &entity_for)
            .map_err(|e| e.to_string())?;
        bind_class_slots(runtime, ID, world, root);
        let ran = runtime.construct(ID, world).map_err(|e| e.to_string());
        runtime.despawn(ID, world).map_err(|e| e.to_string())?;
        ran
    });
    if let Err(why) = outcome {
        tracing::warn!(class = %def.name, "Construction hook: {why}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_class::ModuleStore;
    use pulsar_script_vm::{Function, Type};

    /// A module whose construction hook is told apart by `version`.
    fn module(version: u32) -> Vec<u8> {
        let mut module = Module::new("Door");
        module.class_version = version;
        module.functions = vec![Function {
            name: CONSTRUCT.into(),
            exported: true,
            params: Vec::new(),
            ret: Type::Unit,
            registers: Vec::new(),
            code: Vec::new(),
            debug: None,
        }];
        module.to_json().unwrap().into_bytes()
    }

    #[test]
    fn a_module_is_read_once_and_again_after_it_is_compiled() {
        let project = tempfile::tempdir().unwrap();
        let entry = ClassEntry {
            id: ClassId::from("construction-cache-door"),
            name: "Door".into(),
            dir: project.path().join("Door.class"),
        };
        let store = ModuleStore::of_project(project.path());
        let version = || module_in(project.path(), &entry).map(|m| m.class_version);
        let compile = |v: u32| {
            store
                .write(&entry, "blueprint", String::new(), &module(v))
                .unwrap();
        };
        assert_eq!(version(), None, "not compiled yet");
        compile(1);
        assert_eq!(version(), Some(1));

        // Written behind the engine's back, in a project nothing watches: the
        // held module answers, so no file was read.
        std::fs::write(store.module_path(&entry.id), module(2)).unwrap();
        assert_eq!(version(), Some(1));
        compile(3);
        assert_eq!(version(), Some(3), "a recompile is never served stale");

        // A Play library hears of a compile from the class's asset update.
        std::fs::write(store.module_path(&entry.id), module(4)).unwrap();
        asset_updated(
            &pulsar_events::AssetUpdated::new(pulsar_events::AssetKind::Blueprint)
                .with_id(entry.id.as_str()),
        );
        assert_eq!(version(), Some(4));

        store.remove(&entry.id);
        assert_eq!(version(), None, "a removed module runs no longer");
    }
}
