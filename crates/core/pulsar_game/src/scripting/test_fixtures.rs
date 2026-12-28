//! Fixtures of the script driver's tests: class modules, class folders,
//! levels, the two startup paths and the role classes. Included by
//! `pulsar_game`'s own tests (`scripting/tests.rs`) and by the installed
//! set's (`plugins/installed/tests/scripting_plugins.rs`), so it names this
//! crate as `pulsar_game`.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use engine_backend::scene::{RuntimeLevel, SceneWorldExt};
use pulsar_class::ClassRegistry;
use pulsar_core::TickMode;
use pulsar_game::scripting::ScriptDriver;
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::Entity;
use pulsar_script_vm::{
    Constant, EventDecl, EventField, EventRef, Function, Host, Import, Instr, Module, NativeFn,
    Param, Signature, Subscription, SubscriptionScope, Type,
};
use pulsar_traits::builtin::{
    GAME_MODE_ROLE, GAME_MODE_TRAIT_ID, GAME_STATE_ROLE, GAME_STATE_TRAIT_ID,
    PLAYER_CHARACTER_ROLE, PLAYER_CHARACTER_TRAIT_ID, PLAYER_CONTROLLER_ROLE,
    PLAYER_CONTROLLER_TRAIT_ID,
};
use pulsar_traits::{RoleSelection, WorldRoles};
use serde_json::json;

pub type Log = Arc<Mutex<Vec<(String, String)>>>;

pub fn function(name: &str, params: Vec<Type>, extra: Vec<Type>, code: Vec<Instr>) -> Function {
    let mut registers = params.clone();
    registers.extend(extra);
    Function {
        name: name.into(),
        exported: true,
        params,
        ret: Type::Unit,
        registers,
        code,
        debug: None,
    }
}

pub fn import(name: &str, params: Vec<Type>, ret: Type) -> Import {
    Import {
        name: name.into(),
        sig: Signature::new(params.into_iter().map(Param::new), ret),
    }
}

// ---- project and level fixtures ---------------------------------------------

/// Store `module` as the compiled module of class `guid` in `dir`, in the
/// project's module store (as a language's build does).
pub fn store_module(root: &Path, dir: &Path, guid: &str, module: &Module) {
    let entry = pulsar_class::ClassEntry {
        id: pulsar_class::ClassId::from(guid),
        name: pulsar_class::registry::class_name_of_dir(dir),
        dir: dir.to_path_buf(),
    };
    pulsar_class::ModuleStore::of_project(root)
        .write(
            &entry,
            "blueprint",
            String::new(),
            module.to_json().unwrap().as_bytes(),
        )
        .unwrap();
}

pub fn write_class(
    root: &Path,
    name: &str,
    guid: &str,
    module: Option<Module>,
    prefab: Option<serde_json::Value>,
) {
    let dir = root.join("src").join("classes").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("class.json"),
        json!({ "class_id": guid }).to_string(),
    )
    .unwrap();
    if let Some(module) = module {
        store_module(root, &dir, guid, &module);
    }
    if let Some(prefab) = prefab {
        std::fs::write(dir.join("prefab.json"), prefab.to_string()).unwrap();
    }
}

/// Split the level `path`, which is one file, into regions. Its objects keep
/// their ids, so that a test can name them.
pub fn split_into_regions(path: &Path) {
    let text = std::fs::read(path).unwrap();
    let mut level: serde_json::Value = serde_json::from_slice(&text).unwrap();
    level["world_settings"]["split_into_regions"] = json!(true);
    let nothing_more = |_: &serde_json::Value, _: &mut level_files::Descriptor| {};
    level_files::SplitLevel::default()
        .save(path, &level, &Default::default(), &nothing_more)
        .unwrap();
    assert!(level_files::objects_folder(path).is_dir());
}

/// One level object: `(id, parent id, class (guid, name))`.
pub type LevelObject<'a> = (&'a str, Option<&'a str>, Option<(&'a str, &'a str)>);

/// Write a level file; parents must come before their children.
pub fn level(root: &Path, objects: &[LevelObject<'_>]) -> PathBuf {
    let mut components = serde_json::Map::new();
    let objects: Vec<serde_json::Value> = objects
        .iter()
        .map(|(id, parent, class)| {
            if let Some((guid, name)) = class {
                components.insert(
                    id.to_string(),
                    json!([{ "class_name": "ClassInstance", "enabled": true,
                             "data": { "class": guid, "class_name": name } }]),
                );
            }
            json!({
                "id": id, "name": id, "object_type": "Empty", "parent": parent,
                "visible": true, "locked": false, "props": {},
                "transform": { "position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] }
            })
        })
        .collect();
    let path = root.join("test.level");
    std::fs::write(
        &path,
        json!({ "version": "2.1", "objects": objects, "components": components }).to_string(),
    )
    .unwrap();
    path
}

/// Register `test::event(name)`, which logs `(name, StableId of self)`.
pub fn install_log(driver: &mut ScriptDriver) -> Log {
    let log = Log::default();
    let sink = Arc::clone(&log);
    driver
        .runtime_mut()
        .register_native(NativeFn::builder("test::event").params(["name"]).build(
            move |host: &mut Host<'_>, name: String| {
                let who = host
                    .world()
                    .stable_id_of(host.entity)
                    .unwrap_or_default()
                    .to_owned();
                sink.lock().unwrap().push((name, who));
            },
        ))
        .unwrap();
    log
}

pub fn events(log: &Log) -> Vec<(String, String)> {
    log.lock().unwrap().clone()
}

pub fn ev(name: &str, who: &str) -> (String, String) {
    (name.to_owned(), who.to_owned())
}

// ---- the two startup paths --------------------------------------------------

/// The standalone game: `setup()` enables scripting on the loop's own
/// world, then the level is loaded into it (`windowed_app`).
pub fn standalone(root: &Path, level: &Path) -> (TickLoop, Log) {
    let mut game = TickLoop::new(TickMode::default(), 0);
    let log = install_log(&mut game.enable_scripting(root).lock().unwrap());
    let registry = ClassRegistry::scan(root);
    let mut store = game.scene_store.write();
    RuntimeLevel::load_into_with_classes(level, &mut store.world, &registry).unwrap();
    drop(store);
    (game, log)
}

/// Play-in-Editor: the editor's world already holds the level; the game
/// adopts it and `setup()` enables scripting (`embed.rs`).
pub fn pie(root: &Path, level: &Path) -> (TickLoop, Log) {
    let editor = RuntimeLevel::load_with_classes(level, &ClassRegistry::scan(root)).unwrap();
    let mut game = TickLoop::with_scene_store(editor.scene(), TickMode::default(), 0);
    let log = install_log(&mut game.enable_scripting(root).lock().unwrap());
    (game, log)
}

pub type Hook<'a> = (&'a str, Vec<Type>, &'a str);

// A stand-in for the Blueprint plugin's implementer source (an editor
// tool the game runtime never links): a class's `graph_save.json`
// declares its traits, and the class folder is the binding. With it the
// tests build the trait index the editor would have stored.
pub fn claims_graph(relative: &str) -> bool {
    relative.ends_with("/graph_save.json")
}

pub fn scan_graph(relative: &str, bytes: &[u8]) -> Option<pulsar_traits::Scanned> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let ids = value
        .pointer("/blueprint_metadata/implemented_trait_ids")
        .and_then(|ids| ids.as_array())
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().map(str::to_owned))
        .collect();
    Some(pulsar_traits::Scanned {
        id: relative.to_owned(),
        declared: pulsar_traits::Declared {
            ids,
            paths: Vec::new(),
        },
        binding: Some(pulsar_traits::Binding::ScriptClass {
            dir: relative.rsplit_once('/')?.0.to_owned(),
        }),
    })
}

inventory::submit! {
    pulsar_traits::TraitImplementerSource {
        origin: pulsar_traits::pulsar_plugins::engine_origin!(),
        kind: "test.graph",
        label: "Test classes",
        claims: Some(claims_graph),
        scan: Some(scan_graph),
        list: None,
    }
}

/// A role class: one event `<Class>.<method>` per hook, each handled by a
/// function that logs `label`. This is what compiling a Blueprint with
/// trait event nodes placed produces.
pub fn role_module(class: &str, hooks: &[Hook<'_>]) -> Module {
    let mut m = Module::new(class);
    m.imports = vec![import("test::event", vec![Type::Str], Type::Unit)];
    for (index, (method, params, label)) in hooks.iter().enumerate() {
        m.constants.push(Constant::Str((*label).into()));
        let slot = params.len() as u16;
        let mut f = function(
            &format!("on_{index}"),
            params.clone(),
            vec![Type::Str],
            vec![
                Instr::Const {
                    dst: slot,
                    index: index as u32,
                },
                Instr::CallNative {
                    import: 0,
                    args: vec![slot],
                    dst: None,
                },
                Instr::Return { value: None },
            ],
        );
        f.exported = false;
        m.functions.push(f);
        m.events.push(EventDecl {
            name: format!("{class}.{method}"),
            fields: params
                .iter()
                .enumerate()
                .map(|(i, ty)| EventField::new(format!("arg{i}"), ty.clone()))
                .collect(),
        });
        m.subscriptions.push(Subscription {
            event: EventRef::Name(format!("{class}.{method}")),
            handler: index as u32,
            scope: SubscriptionScope::Self_,
        });
    }
    m
}

/// A role class that declares `traits` (ids), like a saved Blueprint.
pub fn write_role_class(root: &Path, class: &str, traits: &[&str], hooks: &[Hook<'_>]) {
    write_class(
        root,
        class,
        &format!("{class}-guid"),
        Some(role_module(class, hooks)),
        None,
    );
    std::fs::write(
        root.join("src/classes").join(class).join("graph_save.json"),
        json!({
            "format_version": 1, "main_graph": {}, "variables": [],
            "blueprint_metadata": { "implemented_trait_ids": traits },
        })
        .to_string(),
    )
    .unwrap();
}

pub fn int() -> Vec<Type> {
    vec![Type::Int]
}

/// Mode, State, Pad (controller) and Hero (character), each providing the
/// whole of its role trait.
pub fn role_project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_role_class(
        root,
        "Mode",
        &[GAME_MODE_TRAIT_ID],
        &[
            ("on_game_start", vec![], "mode:start"),
            ("on_player_joined", int(), "mode:joined"),
            ("on_game_end", vec![], "mode:end"),
        ],
    );
    write_role_class(
        root,
        "State",
        &[GAME_STATE_TRAIT_ID],
        &[
            ("on_init", vec![], "state:init"),
            ("on_player_added", int(), "state:added"),
            ("on_player_removed", int(), "state:removed"),
        ],
    );
    write_role_class(
        root,
        "Pad",
        &[PLAYER_CONTROLLER_TRAIT_ID],
        &[
            ("on_possess", int(), "pad:possess"),
            ("on_unpossess", vec![], "pad:unpossess"),
            ("on_input", vec![Type::Float], "pad:input"),
        ],
    );
    write_role_class(root, "Hero", &[PLAYER_CHARACTER_TRAIT_ID], &hero_hooks());
    // Declares nothing.
    write_role_class(root, "Plain", &[], &[]);
    // Has no Blueprint file to read, as in content shipped without one.
    write_class(
        root,
        "Opaque",
        "Opaque-guid",
        Some(role_module("Opaque", &[])),
        None,
    );
    // What the editor stores when it opens the project.
    pulsar_traits::TraitIndex::rebuild(root).unwrap();
    dir
}

pub fn hero_hooks() -> Vec<Hook<'static>> {
    vec![
        ("on_spawned", vec![], "hero:spawned"),
        ("on_possessed", int(), "hero:possessed"),
        ("on_unpossessed", vec![], "hero:unpossessed"),
    ]
}

pub fn selection(pairs: &[(&str, &str)]) -> RoleSelection {
    let mut selection = RoleSelection::default();
    for (role, class) in pairs {
        selection.set(*role, Some(format!("src/classes/{class}/graph_save.json")));
    }
    selection
}

pub fn all_roles() -> WorldRoles {
    WorldRoles::resolve(
        &selection(&[
            (GAME_MODE_ROLE, "Mode"),
            (GAME_STATE_ROLE, "State"),
            (PLAYER_CONTROLLER_ROLE, "Pad"),
            (PLAYER_CHARACTER_ROLE, "Hero"),
        ]),
        None,
    )
}

pub fn names(log: &Log) -> Vec<String> {
    events(log).into_iter().map(|(name, _)| name).collect()
}

pub fn role_entities(game: &TickLoop) -> Vec<(&'static str, Entity)> {
    game.scripts
        .as_ref()
        .unwrap()
        .lock()
        .unwrap()
        .role_entities()
}

pub fn driver_over(root: &Path) -> (ScriptDriver, Log) {
    let mut driver = ScriptDriver::with_parts(
        pulsar_game::scripting::new_runtime(),
        root,
        ClassRegistry::scan(root),
        Default::default(),
    );
    let log = install_log(&mut driver);
    (driver, log)
}
