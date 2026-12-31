//! Saved games end to end over the tick loop: a level played, changed in
//! every way a save holds, saved, and loaded into another run.

use pulsar_class::replication::CopyOf;
use std::path::Path;
use std::sync::Arc;

use engine_backend::scene::{
    attachments, hierarchy_transform, SceneWorldExt, SpawnObject, StableId, Transform, Visibility,
};
use engine_class_derive::{engine_class, register_world_component};
use pulsar_core::TickMode;
use pulsar_events::builtin::{GameLoaded, GameSaved};
use pulsar_scenedb::{Entity, World};
use pulsar_script_vm::{BinOp, Constant, Instr, Module, Type, Value, Variable};
use serde_json::json;

use super::format::{ComponentChange, SaveData};
use super::session::with_session;
use crate::scripting::instance_id_for;
use crate::tick::TickLoop;

use crate::scripting::test_fixtures::*;

mod across;
mod beta;
mod blocks;
mod directed;
#[cfg(unix)]
mod disk_full;
mod far_squares;
mod files;
mod frames;
mod gateway;
mod keep;
mod killed;
mod killed_zones;
mod left;
mod logs;
mod news;
mod planets;
mod players;
mod scripted;
mod served;
mod shared_scenery;
mod slots;
mod streaming;
mod sublevels;
mod zones;
mod zones_by_height;
mod zones_nested;
mod zones_that_change;

const HERO: &str = "hero-guid";
const SPAWNER: &str = "spawner-guid";

/// A stand-in for a component that keeps gameplay state: reflected
/// properties, a plain field that is one whole value (a dug terrain's
/// journal), and one that is left out of the data while empty.
#[engine_class(category = "Test", default, clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct VaultComponent {
    #[property]
    pub coins: i32,
    #[property]
    pub gain: f32,
    #[property]
    pub label: String,
    pub edits: Vec<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[register_world_component]
impl VaultComponent {}

/// `begin_play`: `hits = 100`. `tick`: `ticks += 1`. `friend` is an entity
/// the test sets.
fn hero_module() -> Module {
    let mut m = Module::new("Hero");
    let variable = |name: &str, ty| Variable {
        name: name.into(),
        ty,
        default: None,
        id: None,
    };
    m.variables = vec![
        variable("hits", Type::Int),
        variable("ticks", Type::Int),
        variable("friend", Type::Entity),
    ];
    m.constants = vec![Constant::Int(100), Constant::Int(1)];
    m.functions = vec![
        function(
            "begin_play",
            vec![],
            vec![Type::Int],
            vec![
                Instr::Const { dst: 0, index: 0 },
                Instr::StoreVar { var: 0, src: 0 },
                Instr::Return { value: None },
            ],
        ),
        function(
            "tick",
            vec![Type::Float],
            vec![Type::Int, Type::Int],
            vec![
                Instr::LoadVar { dst: 1, var: 1 },
                Instr::Const { dst: 2, index: 1 },
                Instr::Binary {
                    op: BinOp::Add,
                    dst: 1,
                    a: 1,
                    b: 2,
                },
                Instr::StoreVar { var: 1, src: 1 },
                Instr::Return { value: None },
            ],
        ),
    ];
    m
}

/// `begin_play`: `spawned = world::spawn("Hero", 5, 0, 0)`.
fn spawner_module() -> Module {
    let mut m = Module::new("Spawner");
    m.variables = vec![Variable {
        name: "spawned".into(),
        ty: Type::Entity,
        default: None,
        id: None,
    }];
    m.constants = vec![
        Constant::Str("Hero".into()),
        Constant::Float(5.0),
        Constant::Float(0.0),
    ];
    m.imports = vec![import(
        "world::spawn",
        vec![Type::Str, Type::Float, Type::Float, Type::Float],
        Type::Entity,
    )];
    m.functions = vec![function(
        "begin_play",
        vec![],
        vec![Type::Str, Type::Float, Type::Float, Type::Entity],
        vec![
            Instr::Const { dst: 0, index: 0 },
            Instr::Const { dst: 1, index: 1 },
            Instr::Const { dst: 2, index: 2 },
            Instr::CallNative {
                import: 0,
                args: vec![0, 1, 2, 2],
                dst: Some(3),
            },
            Instr::StoreVar { var: 0, src: 3 },
            Instr::Return { value: None },
        ],
    )];
    m
}

fn vault(coins: i32, id: Option<&str>) -> serde_json::Value {
    let mut data = json!({
        "coins": coins, "gain": 0.1, "label": "level", "edits": [1, 2], "note": "from the level",
    });
    if let Some(id) = id {
        data["__instance_id"] = json!(id);
    }
    json!({ "class_name": "VaultComponent", "enabled": true, "data": data })
}

fn placed(guid: &str, name: &str) -> serde_json::Value {
    json!({ "class_name": "ClassInstance", "enabled": true,
            "data": { "class": guid, "class_name": name } })
}

/// The level: `(id, parent, component records)`.
fn write_level(root: &Path, vault_coins: i32) {
    let id = |n: u32| format!("{n:032x}");
    let objects = [
        ("hero", None, json!([placed(HERO, "Hero")])),
        ("spawner", None, json!([placed(SPAWNER, "Spawner")])),
        ("crate", None, json!([vault(vault_coins, Some(&id(7)))])),
        ("lid", Some("crate"), json!([])),
        ("shelf", None, json!([vault(1, None), vault(2, None)])),
        ("gone", None, json!([vault(1, Some(&id(8)))])),
        ("under_gone", Some("gone"), json!([])),
        ("saved_from_gone", Some("gone"), json!([])),
        (
            "scenery",
            None,
            json!([vault(1, Some(&id(9))),
                   { "class_name": "SaveGameComponent", "enabled": true, "data": { "saved": false } }]),
        ),
        ("untouched", None, json!([vault(1, Some(&id(10)))])),
    ];
    let mut components = serde_json::Map::new();
    let objects: Vec<_> = objects
        .into_iter()
        .map(|(id, parent, records)| {
            components.insert(id.into(), records);
            json!({
                "id": id, "name": id, "object_type": "Empty", "parent": parent,
                "visible": true, "locked": false, "props": {},
                "transform": { "position": [1.0, 2.0, 3.0], "rotation": [0.0, 0.0, 0.0],
                               "scale": [1.0, 1.0, 1.0] }
            })
        })
        .collect();
    std::fs::write(
        root.join("test.level"),
        json!({ "version": "2.1", "objects": objects, "components": components }).to_string(),
    )
    .unwrap();
}

/// A project's folder. The installed content is process-wide, and these games
/// run on their driver's project: no other test may install one meanwhile.
struct Project {
    dir: tempfile::TempDir,
    _no_content: std::sync::MutexGuard<'static, ()>,
}

impl Project {
    fn over(dir: tempfile::TempDir) -> Self {
        let no_content = crate::CONTENT_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // What a test before this one left there.
        pulsar_content::set_current(None);
        Self {
            dir,
            _no_content: no_content,
        }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }
}

/// `Hero` has a vault, and a second one, which its instances put on a child
/// object.
fn project() -> Project {
    let dir = Project::over(tempfile::tempdir().unwrap());
    let slot = |slot: &str, coins: i32| {
        json!({ "slot_id": slot, "class_name": "VaultComponent", "enabled": true,
                "data": { "coins": coins, "label": slot } })
    };
    write_class(
        dir.path(),
        "Hero",
        HERO,
        Some(hero_module()),
        Some(json!({ "components": [
            slot("11111111-1111-4111-8111-111111111111", 10),
            slot("22222222-2222-4222-8222-222222222222", 20),
        ] })),
    );
    write_class(dir.path(), "Spawner", SPAWNER, Some(spawner_module()), None);
    write_level(dir.path(), 1);
    dir
}

const POUCH: &str = "22222222-2222-4222-8222-222222222222";

fn new_game(root: &Path) -> TickLoop {
    let mut game = TickLoop::new(TickMode::default(), 0);
    game.set_blocking_level_loads(true);
    game.enable_scripting(root);
    game
}

fn play(root: &Path) -> TickLoop {
    let mut game = new_game(root);
    game.request_level("test.level");
    game.process_level_requests().unwrap();
    game.tick_once();
    game.tick_once();
    game
}

/// Another run of the game, with the save `slot` loaded.
fn load(root: &Path, slot: &str) -> TickLoop {
    let mut game = new_game(root);
    game.load_game(slot);
    game.process_level_requests().unwrap();
    game.tick_once();
    game
}

fn save(game: &mut TickLoop, slot: &str) -> SaveData {
    game.save_game(slot);
    game.tick_once();
    game.save_store().unwrap().read(slot).unwrap().1
}

fn entity(world: &World, id: &str) -> Entity {
    world
        .entity_for(id)
        .unwrap_or_else(|| panic!("no object {id}"))
}

fn vaults(world: &World, id: &str) -> Vec<(Entity, VaultComponent)> {
    attachments::instances(world, entity(world, id))
        .into_iter()
        .filter_map(|i| Some((i, world.get::<VaultComponent>(i)?.clone())))
        .collect()
}

fn move_to(world: &World, id: &str, position: [f64; 3]) {
    let object = entity(world, id);
    let mut transform = world.get::<Transform>(object).unwrap().load();
    transform.position = position;
    hierarchy_transform::write_transforms(world, &[(object, transform)]);
}

fn variable(game: &TickLoop, object: &str, guid: &str, name: &str) -> Value {
    let driver = game.scripts.as_ref().unwrap().lock().unwrap();
    driver
        .runtime()
        .variable(&instance_id_for(object, &guid.into()), name)
        .unwrap_or_else(|| panic!("{object} has no {name}"))
        .clone()
}

fn set_variable(game: &TickLoop, object: &str, guid: &str, name: &str, value: Value) {
    let mut driver = game.scripts.as_ref().unwrap().lock().unwrap();
    driver
        .runtime_mut()
        .set_variable(&instance_id_for(object, &guid.into()), name, value)
        .unwrap();
}

/// Everything a save holds of a world, readable: per object its parent,
/// transform, visibility and components' data.
fn describe(world: &World) -> std::collections::BTreeMap<String, serde_json::Value> {
    world
        .query::<&StableId>()
        .map(|(object, id)| {
            let transform = world.get::<Transform>(object).unwrap().load();
            let components: Vec<_> = pulsar_world_registry::component_records(world, object)
                .into_iter()
                .map(|record| {
                    let mut data = record.data;
                    if let Some(data) = data.as_object_mut() {
                        // Fresh every time the level gives it none.
                        data.remove("__instance_id");
                    }
                    json!([record.class_name, record.enabled, data])
                })
                .collect();
            let parent = world
                .parent_of(object)
                .and_then(|p| world.stable_id_of(p))
                .map(str::to_owned);
            (
                id.0.clone(),
                json!({
                    "parent": parent,
                    "position": transform.position,
                    "scale": transform.scale,
                    "visible": world.get::<Visibility>(object).unwrap().visible,
                    "components": components,
                }),
            )
        })
        .collect()
}

/// Change the running game in every way a save holds.
fn change_everything(game: &TickLoop) {
    let mut store = game.scene_store.write();
    let world = &mut store.world;

    move_to(world, "crate", [7.5, 0.1, -3.0]);
    let (instance, _) = vaults(world, "crate")[0];
    {
        let mut vault = world.get_mut::<VaultComponent>(instance).unwrap();
        vault.coins = 42;
        vault.edits = vec![9, 8, 7];
        vault.note = None;
    }
    let crate_object = entity(world, "crate");
    world.get_mut::<Visibility>(crate_object).unwrap().visible = false;
    // A component added in play.
    pulsar_world_registry::attach_value(
        world,
        crate_object,
        VaultComponent {
            label: "added".into(),
            ..VaultComponent::default()
        },
    )
    .unwrap();

    // The first of two components without ids goes, the second changes.
    let shelf = vaults(world, "shelf");
    attachments::detach(world, shelf[0].0);
    world.get_mut::<VaultComponent>(shelf[1].0).unwrap().coins = 77;
    attachments::set_enabled(world, shelf[1].0, false);

    // An object moves elsewhere before what it was under is destroyed.
    let (rescued, hero, gone) = (
        entity(world, "saved_from_gone"),
        entity(world, "hero"),
        entity(world, "gone"),
    );
    world.reparent(rescued, Some(hero)).unwrap();
    world.despawn_tree(gone);

    // Not saved: it says so.
    move_to(world, "scenery", [9.0, 9.0, 9.0]);

    // A class instance's own component and its child's.
    let own = vaults(world, "hero")[0].0;
    world.get_mut::<VaultComponent>(own).unwrap().coins = 11;
    let pouch = format!("hero#{POUCH}");
    move_to(world, &pouch, [0.0, 4.0, 0.0]);
    let child = vaults(world, &pouch)[0].0;
    world.get_mut::<VaultComponent>(child).unwrap().label = "worn".into();

    // The spawned hero loses its pouch.
    let spawned_pouch = entity(world, &format!("Hero_rt1#{POUCH}"));
    world.despawn_tree(spawned_pouch);
    move_to(world, "Hero_rt1", [5.0, 6.0, 7.0]);

    // An object of no class, made in play.
    let made = world
        .spawn_object(SpawnObject::new("Made").with_id("made"))
        .unwrap();
    world.insert(made, CopyOf("chest".into()));
    pulsar_world_registry::attach_value(
        world,
        made,
        VaultComponent {
            coins: 3,
            ..VaultComponent::default()
        },
    )
    .unwrap();
    let spawned = entity(world, "Hero_rt1");
    drop(store);
    set_variable(game, "hero", HERO, "hits", Value::Int(12));
    set_variable(game, "hero", HERO, "friend", Value::Entity(spawned));
    set_variable(game, "Hero_rt1", HERO, "hits", Value::Int(3));
}

#[test]
fn a_saved_game_comes_back_as_it_was() {
    let dir = project();
    let mut game = play(dir.path());
    change_everything(&game);
    let first = save(&mut game, "one");
    let mut before = describe(&game.scene_store.read().world);
    let Value::Int(ticks) = variable(&game, "hero", HERO, "ticks") else {
        panic!("ticks is an int");
    };

    let mut again = load(dir.path(), "one");
    let after = describe(&again.scene_store.read().world);
    // The one that is not saved is as the level has it.
    let scenery = before.remove("scenery").unwrap();
    assert_eq!(scenery["position"], json!([9.0, 9.0, 9.0]));
    assert_eq!(after["scenery"]["position"], json!([1.0, 2.0, 3.0]));
    for (id, object) in &before {
        assert_eq!(after.get(id), Some(object), "{id}");
    }
    assert_eq!(after.len(), before.len() + 1, "nothing else is there");
    assert!(!after.contains_key("under_gone"));
    {
        let world = &again.scene_store.read().world;
        let copy = world.get(entity(world, "made"));
        assert_eq!(copy, Some(&CopyOf("chest".into())));
    }

    // The variables are the saved ones, not begin_play's; the frame after the
    // load ticked once.
    assert_eq!(variable(&again, "hero", HERO, "hits"), Value::Int(12));
    assert_eq!(
        variable(&again, "hero", HERO, "ticks"),
        Value::Int(ticks + 1)
    );
    assert_eq!(variable(&again, "Hero_rt1", HERO, "hits"), Value::Int(3));
    let spawned = entity(&again.scene_store.read().world, "Hero_rt1");
    assert_eq!(
        variable(&again, "hero", HERO, "friend"),
        Value::Entity(spawned),
        "an entity is found again by its id"
    );
    assert_eq!(
        variable(&again, "spawner", SPAWNER, "spawned"),
        Value::Entity(spawned),
        "begin_play's own spawn did not stay"
    );

    // Saving the loaded game loses nothing.
    let mut second = save(&mut again, "two");
    for id in ["hero", "Hero_rt1"] {
        let id = instance_id_for(id, &HERO.into());
        second
            .scripts
            .insert(id.clone(), first.scripts[&id].clone());
    }
    assert_eq!(second, first);
}

/// What hot reload goes on from: a save beside the build, which is none of the
/// player's.
#[test]
fn a_host_keeps_a_save_of_its_own() {
    let dir = project();
    let elsewhere = tempfile::tempdir().unwrap();
    let store = || super::SaveStore::at(elsewhere.path());
    let mut game = play(dir.path());
    change_everything(&game);
    let answer = game.save_game_in(store(), "host");
    assert!(answer.try_recv().is_err(), "it is made in a tick");
    game.tick_once();
    let waited = std::time::Duration::from_secs(10);
    assert_eq!(answer.recv_timeout(waited), Ok(Ok(())));
    assert!(game.save_store().unwrap().info("host").is_err());

    let mut again = new_game(dir.path());
    again.load_game_from(store(), "host");
    again.process_level_requests().unwrap();
    again.tick_once();
    assert_eq!(variable(&again, "hero", HERO, "hits"), Value::Int(12));

    let mut lost = new_game(dir.path());
    lost.load_game_from(store(), "other");
    assert!(!lost.level_load_pending(), "nothing to go on from");
}

#[test]
fn a_save_holds_only_what_changed() {
    let dir = project();
    let mut game = play(dir.path());
    let untouched = save(&mut game, "start");
    // What begin_play spawned is all there is.
    assert_eq!(untouched.objects.keys().collect::<Vec<_>>(), ["Hero_rt1"]);
    assert!(untouched.objects["Hero_rt1"].components.is_empty());
    assert!(untouched.destroyed.is_empty());

    change_everything(&game);
    let saved = save(&mut game, "changed");
    assert_eq!(
        saved
            .destroyed
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [&*format!("Hero_rt1#{POUCH}"), "gone", "under_gone"]
    );
    assert!(!saved.objects.contains_key("untouched"));
    assert!(!saved.objects.contains_key("scenery"));
    let vault = &saved.objects["crate"].components;
    let changed = vault.iter().find(|c| c.change.is_none()).unwrap();
    assert_eq!(
        changed.fields.keys().collect::<Vec<_>>(),
        ["coins", "edits"],
        "a field play did not write is the level's"
    );
    assert_eq!(changed.cleared, ["note"]);
    let shelf = &saved.objects["shelf"].components;
    assert_eq!(shelf[0].change, Some(ComponentChange::Removed));
    // Without ids, which of two alike went cannot be told, nor does it matter.
    assert_eq!((shelf[0].key.nth, shelf[1].key.nth), (1, 0));
}

/// The game is updated between saving and loading: what play changed is the
/// save's, whole, and the rest is the new level's.
#[test]
fn the_saved_value_wins_over_a_newer_level() {
    let dir = project();
    let mut game = play(dir.path());
    let coins_of =
        |game: &TickLoop, id: &str| vaults(&game.scene_store.read().world, id)[0].1.coins;
    {
        let mut store = game.scene_store.write();
        let instance = vaults(&store.world, "crate")[0].0;
        let mut vault = store.world.get_mut::<VaultComponent>(instance).unwrap();
        vault.edits = vec![5];
    }
    save(&mut game, "s");

    let path = dir.path().join("test.level");
    let mut level: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let data = &mut level["components"]["crate"][0]["data"];
    data["edits"] = json!([1, 2, 3, 4]);
    data["coins"] = json!(500);
    level["objects"][3]["name"] = json!("new lid");
    std::fs::write(&path, level.to_string()).unwrap();

    let again = load(dir.path(), "s");
    let vault = vaults(&again.scene_store.read().world, "crate")[0]
        .1
        .clone();
    assert_eq!(vault.edits, [5], "play changed it");
    assert_eq!(coins_of(&again, "crate"), 500, "only the level changed it");
}

/// A load over frames, the way a windowed game does it, while another level
/// is being played; and Play-in-Editor, where the open level is the editor's
/// world.
#[test]
fn a_game_loads_across_ticks_and_in_play_in_editor() {
    let dir = project();
    let mut game = play(dir.path());
    change_everything(&game);
    save(&mut game, "s");
    let before = describe(&game.scene_store.read().world);

    let editor = pulsar_class::ClassRegistry::scan(dir.path());
    let editor = engine_backend::scene::RuntimeLevel::load_with_classes(
        &dir.path().join("test.level"),
        &editor,
    )
    .unwrap();
    let mut pie = TickLoop::with_scene_store(editor.scene(), TickMode::default(), 0);
    pie.enable_scripting(dir.path());
    pie.adopt_open_level("test.level");
    pie.tick_once();
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = Arc::clone(&heard);
    let _loaded = pie.events.bus().subscribe(move |e: &GameLoaded| {
        log.lock().unwrap().push(e.clone());
    });
    pie.load_game("s");
    let mut ticks = 0;
    while pie.level_load_pending() {
        pie.tick_once();
        std::thread::sleep(std::time::Duration::from_millis(1));
        ticks += 1;
        assert!(ticks < 10_000, "the load ends");
    }
    pie.tick_once();
    let after = describe(&pie.scene_store.read().world);
    for id in [
        "crate",
        "shelf",
        "hero",
        "Hero_rt1",
        "made",
        "saved_from_gone",
    ] {
        assert_eq!(after.get(id), before.get(id), "{id}");
    }
    assert_eq!(
        *heard.lock().unwrap(),
        [GameLoaded {
            slot: "s".into(),
            error: String::new()
        }]
    );

    // And a save made there is written off the tick.
    pie.save_game("pie");
    pie.tick_once();
    pie.end_session();
    let store = pie.save_store().unwrap();
    assert!(store.read("pie").is_ok(), "the session waits for its saves");
}

#[test]
fn a_failed_load_or_save_leaves_the_game_and_says_so() {
    let dir = project();
    let mut game = new_game(dir.path());
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = Arc::clone(&heard);
    let _saved = game.events.bus().subscribe(move |e: &GameSaved| {
        log.lock().unwrap().push(("saved", e.error.clone()));
    });
    let log = Arc::clone(&heard);
    let _loaded = game.events.bus().subscribe(move |e: &GameLoaded| {
        log.lock().unwrap().push(("loaded", e.error.clone()));
    });
    game.save_game("early");
    game.tick_once();
    game.request_level("test.level");
    game.process_level_requests().unwrap();
    game.tick_once();
    game.load_game("nothing");
    game.load_game("../elsewhere");
    game.save_game("a/b");
    game.tick_once();
    assert_eq!(game.current_level(), Some("test.level"));
    let heard = heard.lock().unwrap();
    let kinds: Vec<&str> = heard.iter().map(|(kind, _)| *kind).collect();
    assert_eq!(kinds, ["saved", "loaded", "loaded", "saved"]);
    assert!(
        heard.iter().all(|(_, error)| !error.is_empty()),
        "{heard:?}"
    );
    assert!(game.save_store().unwrap().slots().is_empty());
}

/// Play time runs on through a save, and the natives' session knows the slot.
#[test]
fn the_session_knows_its_slot_and_its_play_time() {
    let dir = project();
    let mut game = play(dir.path());
    save(&mut game, "s");
    let info = game.save_store().unwrap().info("s").unwrap();
    assert_eq!(info.level, "test.level");
    assert!(info.saved_at > 1_700_000_000);

    let mut again = load(dir.path(), "s");
    again.tick_once();
    let world = &again.scene_store.read().world;
    with_session(world, |session| {
        assert_eq!(session.loaded.as_deref(), Some("s"));
        assert_eq!(session.slots().len(), 1);
        assert!(session.play_seconds >= info.play_seconds);
    });
}

/// An instance placed with overrides of its class keeps them: they are the
/// level's, and are not in the save.
#[test]
fn class_overrides_of_the_level_are_not_changes() {
    let dir = project();
    let path = dir.path().join("test.level");
    let mut level: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    level["components"]["hero"][0]["data"]["component_overrides"] =
        json!({ POUCH: { "coins": 21 } });
    std::fs::write(&path, level.to_string()).unwrap();
    let mut game = play(dir.path());
    let pouch = format!("hero#{POUCH}");
    {
        let mut store = game.scene_store.write();
        let instance = vaults(&store.world, &pouch)[0].0;
        store
            .world
            .get_mut::<VaultComponent>(instance)
            .unwrap()
            .gain = 2.5;
    }
    let saved = save(&mut game, "s");
    let fields = &saved.objects[&pouch].components[0].fields;
    assert_eq!(fields.keys().collect::<Vec<_>>(), ["gain"]);
    let again = load(dir.path(), "s");
    let vault = vaults(&again.scene_store.read().world, &pouch)[0].1.clone();
    assert_eq!((vault.coins, vault.gain), (21, 2.5));
}

/// The roles' objects are the session's, and part of a save all the same: the
/// character stands where it was, there is one of each, and the player has
/// their character again.
#[test]
fn the_roles_come_back_and_the_player_has_their_character() {
    let dir = Project::over(role_project());
    let level = level(dir.path(), &[]);
    let mut json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&level).unwrap()).unwrap();
    let class = |name: &str| format!("src/classes/{name}/graph_save.json");
    json["world_settings"] = json!({
        "game_mode_blueprint": class("Mode"),
        "game_state_blueprint": class("State"),
        "player_controller_blueprint": class("Pad"),
        "player_character_blueprint": class("Hero"),
    });
    std::fs::write(&level, json.to_string()).unwrap();
    let started = |saved: Option<&str>| {
        let mut game = TickLoop::new(TickMode::default(), 0);
        game.set_blocking_level_loads(true);
        let log = install_log(&mut game.enable_scripting(dir.path()).lock().unwrap());
        match saved {
            Some(slot) => game.load_game(slot),
            None => game.request_level("test.level"),
        }
        game.process_level_requests().unwrap();
        game.tick_once();
        game.tick_once();
        (game, log)
    };
    let pawn = |game: &TickLoop| {
        let driver = game.scripts.as_ref().unwrap().lock().unwrap();
        driver.possessed_pawn().expect("the player has a pawn")
    };
    let id = |game: &TickLoop, object: Entity| {
        let store = game.scene_store.read();
        store.world.stable_id_of(object).unwrap().to_owned()
    };

    let (mut game, _) = started(None);
    let hero = id(&game, pawn(&game));
    move_to(&game.scene_store.read().world, &hero, [10.0, 0.0, 20.0]);
    let saved = save(&mut game, "s");
    assert_eq!(saved.objects.len(), 4, "the four roles");

    let (again, log) = started(Some("s"));
    let pawn = pawn(&again);
    assert_eq!(id(&again, pawn), hero);
    let store = again.scene_store.read();
    assert_eq!(
        store.world.get::<Transform>(pawn).unwrap().load().position,
        [10.0, 0.0, 20.0]
    );
    assert_eq!(store.world.query::<&StableId>().count(), 4);
    assert_eq!(role_entities(&again).len(), 4);
    let names = names(&log);
    for hook in ["mode:start", "pad:possess", "hero:possessed"] {
        assert_eq!(names.iter().filter(|n| *n == hook).count(), 1, "{hook}");
    }
}

/// A class that says it is not saved: its objects are not in the save, and
/// what `begin_play` spawns of it is spawned again.
#[test]
fn a_class_that_is_not_saved_starts_fresh() {
    let dir = project();
    std::fs::write(
        dir.path().join("src/classes/Hero/prefab.json"),
        json!({ "components": [
            { "slot_id": "33333333-3333-4333-8333-333333333333",
              "class_name": "SaveGameComponent", "enabled": true, "data": { "saved": false } },
        ] })
        .to_string(),
    )
    .unwrap();
    let mut game = play(dir.path());
    move_to(&game.scene_store.read().world, "Hero_rt1", [0.0; 3]);
    let saved = save(&mut game, "s");
    assert!(saved.objects.is_empty(), "{:?}", saved.objects);
    assert!(
        saved.scripts.is_empty(),
        "a reference to it is not saved either: {:?}",
        saved.scripts
    );

    let mut again = load(dir.path(), "s");
    again.tick_once();
    let Value::Entity(spawned) = variable(&again, "spawner", SPAWNER, "spawned") else {
        panic!("an object");
    };
    let store = again.scene_store.read();
    let id = store.world.stable_id_of(spawned).unwrap();
    assert_ne!(id, "Hero_rt1", "another object has another id");
    assert_eq!(
        store
            .world
            .get::<Transform>(spawned)
            .unwrap()
            .load()
            .position,
        [5.0, 0.0, 0.0]
    );
}

/// What following the changes costs a tick, over a level of 20,000 objects:
/// nothing changes, 1,000 objects move and change a property, and all do.
/// And what a save then takes on the tick.
/// `cargo test -p pulsar_game --release ... -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a check"]
fn what_following_the_changes_costs() {
    const OBJECTS: usize = 20_000;
    const TICKS: usize = 50;
    let run = |busy: usize, watched: bool| {
        let mut world = World::new();
        let objects: Vec<(Entity, Entity)> = (0..OBJECTS)
            .map(|n| {
                let object = world
                    .spawn_object(SpawnObject::new(format!("o{n}")))
                    .unwrap();
                let vault = pulsar_world_registry::attach_value(
                    &mut world,
                    object,
                    VaultComponent::default(),
                )
                .unwrap();
                (object, vault)
            })
            .collect();
        let mut tracker = watched.then(|| super::track::ChangeTracker::open(&world, &|_| true));
        let (mut writes, mut follows) = (Vec::new(), Vec::new());
        for tick in 0..TICKS {
            let start = std::time::Instant::now();
            let moves: Vec<_> = objects[..busy]
                .iter()
                .map(|(object, _)| {
                    let mut transform = world.get::<Transform>(*object).unwrap().load();
                    transform.position[1] = tick as f64;
                    (*object, transform)
                })
                .collect();
            hierarchy_transform::write_transforms(&world, &moves);
            for (_, vault) in &objects[..busy] {
                world.get_mut::<VaultComponent>(*vault).unwrap().coins += 1;
            }
            writes.push(start.elapsed());
            let start = std::time::Instant::now();
            if let Some(tracker) = &mut tracker {
                tracker.follow(&world);
            }
            follows.push(start.elapsed());
        }
        writes.sort();
        follows.sort();
        let start = std::time::Instant::now();
        let savable = super::capture::Savable::new(&world, Default::default());
        let captured = tracker
            .map(|tracker| super::capture::capture_objects(&world, &tracker, &savable))
            .map_or(0, |capture| capture.objects.len());
        assert_eq!(captured, if watched { busy } else { 0 });
        (writes[TICKS / 2], follows[TICKS / 2], start.elapsed())
    };
    for busy in [0, 1_000, OBJECTS] {
        let (without, _, _) = run(busy, false);
        let (with, follow, capture) = run(busy, true);
        println!(
            "{busy:>6} of {OBJECTS} change: writes {without:?} -> {with:?}, \
             follow {follow:?}; saving captures them in {capture:?}"
        );
    }
}
