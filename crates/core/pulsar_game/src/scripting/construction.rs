//! The script side of construction hooks (`pulsar_class::construction`): a
//! class whose compiled script exports `construct` has it run on every
//! instance as it is built, in the level editor and in the game.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use pulsar_class::construction::ConstructionHook;
use pulsar_class::registry::{ClassDefinition, ClassEntry};
use pulsar_class::ClassInstance;
use pulsar_scene_model::SceneWorldExt as _;
use pulsar_scenedb::{Entity, World};
use pulsar_script_runtime::{ScriptRuntime, CONSTRUCT};
use pulsar_script_vm::Module;

use super::{bind_class_slots, new_runtime};

inventory::submit! {
    ConstructionHook { applies, run }
}

type Read = (Option<u128>, Option<Arc<Module>>);

thread_local! {
    /// Modules as last read, by path and file time: a level builds many
    /// instances of one class.
    static MODULES: RefCell<HashMap<PathBuf, Read>> = RefCell::default();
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
    let path = pulsar_class::module_file(&root, &entry);
    let written = engine_fs::virtual_fs::metadata(&path).ok()?.modified_ns;
    MODULES.with_borrow_mut(|modules| {
        if let Some((at, module)) = modules.get(&path) {
            if *at == written {
                return module.clone();
            }
        }
        let module = engine_fs::virtual_fs::read_file(&path)
            .ok()
            .and_then(|bytes| Module::decode(&bytes).ok())
            .filter(|module| module.functions.iter().any(|f| f.name == CONSTRUCT))
            .map(Arc::new);
        modules.insert(path, (written, module.clone()));
        module
    })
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
