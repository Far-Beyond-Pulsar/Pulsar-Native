//! Objects of classes that leave a streaming level with their scripts, played,
//! saved and loaded over the tick loop.

use std::time::Duration;

use engine_backend::scene::level_streaming::{cook, cooked_path, layers, ClassStays, KeptReason};
use engine_backend::scene::{set_asset_focus, RuntimeLevel};
use pulsar_class::ClassRegistry;

use super::keep::{keep, Shelf};
use super::streaming::{
    coins, despawn, go_to, ids, load_with_seconds, present, quest_project, streaming_project,
};
use super::*;

const DOOR: &str = "door-guid";
const STONE: &str = "stone-guid";
const LOCK: &str = "33333333-3333-4333-8333-333333333333";
const BELL: &str = "44444444-4444-4444-8444-444444444444";
const RULE: &str = "55555555-5555-4555-8555-555555555555";
const KEEP: &str = "66666666-6666-4666-8666-666666666666";

/// `begin_play`: `begun += 1; count = 7`. `on_return(seconds)`: `away = seconds`.
/// `arm`: a timer of 12 seconds. `friend` is an entity the test sets.
fn door_module(name: &str) -> Module {
    let mut module = Module::new(name);
    let variable = |name: &str, ty| Variable {
        name: name.into(),
        ty,
        default: None,
        id: None,
    };
    module.variables = vec![
        variable("begun", Type::Int),
        variable("count", Type::Int),
        variable("away", Type::Float),
        variable("friend", Type::Entity),
    ];
    module.constants = vec![
        Constant::Int(1),
        Constant::Int(7),
        Constant::Float(12.0),
        Constant::Bool(false),
    ];
    let timer = vec![Type::Float, Type::Bool];
    module.imports = vec![import("timer::set", timer, Type::Int)];
    let constant = |dst, index| Instr::Const { dst, index };
    let end = Instr::Return { value: None };
    module.functions = vec![
        function(
            "begin_play",
            vec![],
            vec![Type::Int, Type::Int],
            vec![
                Instr::LoadVar { dst: 0, var: 0 },
                constant(1, 0),
                Instr::Binary {
                    op: BinOp::Add,
                    dst: 0,
                    a: 0,
                    b: 1,
                },
                Instr::StoreVar { var: 0, src: 0 },
                constant(1, 1),
                Instr::StoreVar { var: 1, src: 1 },
                end.clone(),
            ],
        ),
        function(
            "on_return",
            vec![Type::Float],
            vec![],
            vec![Instr::StoreVar { var: 2, src: 0 }, end.clone()],
        ),
        function(
            "arm",
            vec![],
            vec![Type::Float, Type::Bool, Type::Int],
            vec![
                constant(0, 2),
                constant(1, 3),
                Instr::CallNative {
                    import: 0,
                    args: vec![0, 1],
                    dst: Some(2),
                },
                end,
            ],
        ),
    ];
    module
}

/// A door that leaves with its script (`Door`), and one that does not (`Stone`).
/// Each has a vault and, on an object of its own, another.
fn write_doors(root: &Path) {
    let slot = |id: &str, class: &str, data: serde_json::Value| json!({ "slot_id": id, "class_name": class, "enabled": true, "data": data });
    let vaults = [
        slot(LOCK, "VaultComponent", json!({ "coins": 10 })),
        slot(BELL, "VaultComponent", json!({ "coins": 20 })),
    ];
    let rule = slot(RULE, "LevelStreamingComponent", json!({}));
    let door: Vec<_> = vaults.iter().cloned().chain([rule]).collect();
    for (name, guid, components) in [("Door", DOOR, json!(door)), ("Stone", STONE, json!(vaults))] {
        let prefab = json!({ "components": components });
        write_class(root, name, guid, Some(door_module(name)), Some(prefab));
    }
}

fn edit_level(project: &Project, edit: impl FnOnce(&mut serde_json::Value)) {
    let file = project.path().join("test.level");
    let text = std::fs::read_to_string(&file).unwrap();
    let mut level = serde_json::from_str(&text).unwrap();
    edit(&mut level);
    std::fs::write(&file, level.to_string()).unwrap();
}

fn object(id: &str, x: f64, records: serde_json::Value) -> serde_json::Value {
    json!({ "id": id, "name": id, "object_type": "Empty", "visible": true, "locked": false,
            "transform": { "position": [x, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0],
                           "scale": [1.0, 1.0, 1.0] },
            "props": {}, "component_instances": records })
}

/// [`streaming_project`] with `door` and `stone` at 0 m and `far` at 900 m.
fn doors_project() -> Project {
    let project = streaming_project();
    write_doors(project.path());
    edit_level(&project, |level| {
        let mut own_lock = placed(DOOR, "Door");
        own_lock["data"]["component_overrides"] = json!({ LOCK: { "coins": 11 } });
        let objects = level["objects"].as_array_mut().unwrap();
        objects.push(object("door", 0.0, json!([own_lock])));
        objects.push(object("stone", 0.0, json!([placed(STONE, "Stone")])));
        objects.push(object("far", 900.0, json!([placed(DOOR, "Door")])));
    });
    project
}

/// [`play`], and each tick is a second.
fn play_with_seconds(root: &Path) -> TickLoop {
    let dt = Duration::from_secs(1);
    let mut game = TickLoop::new(TickMode::Fixed { dt }, 0);
    game.set_blocking_level_loads(true);
    game.enable_scripting(root);
    game.request_level("test.level");
    game.process_level_requests().unwrap();
    game.tick_once();
    game.tick_once();
    game
}

fn stay_at(game: &mut TickLoop, x: f64, seconds: usize) {
    for _ in 0..seconds {
        go_to(game, x);
    }
}

fn count(game: &TickLoop, id: &str) -> Value {
    variable(game, id, DOOR, "count")
}

fn put_coins(game: &TickLoop, id: &str, coins: i32) {
    let mut store = game.scene_store.write();
    let vault = vaults(&store.world, id)[0].0;
    store.world.get_mut::<VaultComponent>(vault).unwrap().coins = coins;
}

fn bell(id: &str) -> String {
    pulsar_class::child_stable_id(id, BELL)
}

fn script_of(id: &str) -> String {
    instance_id_for(id, &DOOR.into())
}

fn runs(game: &TickLoop, id: &str) -> bool {
    let driver = game.scripts.as_ref().unwrap().lock().unwrap();
    let runs = driver.runtime().variable(&script_of(id), "count").is_some();
    runs
}

#[test]
fn a_door_that_was_away_goes_on_where_it_was() {
    let project = doors_project();
    let mut game = play_with_seconds(project.path());
    assert_eq!(count(&game, "door"), Value::Int(7));
    assert_eq!(
        (coins(&game, "door"), coins(&game, &bell("door"))),
        (11, 20)
    );
    assert!(!present(&game, "far"), "it was never there");
    set_variable(&game, "door", DOOR, "count", Value::Int(30));
    put_coins(&game, "door", 50);
    put_coins(&game, &bell("door"), 60);

    // Twice: it also leaves as it came back.
    for _ in 0..2 {
        stay_at(&mut game, 900.0, 6);
        assert!(!present(&game, "door") && !present(&game, &bell("door")));
        assert!(!runs(&game, "door"));
        assert!(present(&game, "stone"), "its class did not say it may");
        assert!(present(&game, "far") && runs(&game, "far"));

        stay_at(&mut game, 0.0, 2);
        assert_eq!(count(&game, "door"), Value::Int(30));
        assert_eq!(variable(&game, "door", DOOR, "begun"), Value::Int(1));
        assert_eq!(variable(&game, "door", DOOR, "away"), Value::Float(6.0));
        assert_eq!(
            (coins(&game, "door"), coins(&game, &bell("door"))),
            (50, 60)
        );
        assert!(!present(&game, "far"));
    }
    let world = &game.scene_store.read().world;
    let door = entity(world, "door");
    assert_eq!(pulsar_class::world::placement(world, door).slots.len(), 3);
    assert!(pulsar_class::world::built_definition(world, door).is_some());
}

/// The rule is a component like any other: one instance can say otherwise, and a
/// script can change its mind.
#[test]
fn one_door_can_say_otherwise() {
    let project = doors_project();
    edit_level(&project, |level| {
        for object in level["objects"].as_array_mut().unwrap() {
            let (class, leaves) = match object["id"].as_str() {
                Some("door") => (placed(DOOR, "Door"), false),
                Some("stone") => (placed(STONE, "Stone"), true),
                _ => continue,
            };
            let rule = json!({ "leaves_when_far": leaves });
            object["component_instances"] = json!([class,
                { "class_name": "LevelStreamingComponent", "enabled": true, "data": rule }]);
        }
    });
    let mut game = play_with_seconds(project.path());
    stay_at(&mut game, 900.0, 2);
    assert!(present(&game, "door") && !present(&game, "stone"));

    let mut store = game.scene_store.write();
    let far = entity(&store.world, "far");
    let rule = attachments::instances(&store.world, far)
        .into_iter()
        .find(|it| {
            let rule = store
                .world
                .get::<pulsar_class::LevelStreamingComponent>(*it);
            rule.is_some()
        });
    let stays = pulsar_class::LevelStreamingComponent {
        leaves_when_far: false,
    };
    store.world.insert(rule.unwrap(), stays);
    drop(store);
    stay_at(&mut game, 0.0, 12);
    assert!(present(&game, "far"));
}

#[test]
fn a_running_timer_keeps_a_door_until_it_ends() {
    let project = doors_project();
    let mut game = play_with_seconds(project.path());
    {
        let mut driver = game.scripts.as_ref().unwrap().lock().unwrap();
        let world = &mut game.scene_store.write().world;
        let runtime = driver.runtime_mut();
        runtime
            .send_event(&script_of("door"), "arm", &[], world)
            .unwrap();
    }
    stay_at(&mut game, 900.0, 10);
    assert!(present(&game, "door") && !present(&game, "n0"));
    stay_at(&mut game, 900.0, 10);
    assert!(!present(&game, "door"));
}

/// Who holds it finds it, in both directions: a door that refers to what may
/// leave under it stays with it. Its own components are no reason to stay.
#[test]
fn a_door_that_is_held_stays() {
    let project = doors_project();
    let mut game = play_with_seconds(project.path());
    let nothing = Value::Entity(Entity::DANGLING);
    let object = |game: &TickLoop, id: &str| {
        let world = &game.scene_store.read().world;
        Value::Entity(entity(world, id))
    };
    let door = object(&game, "door");
    set_variable(&game, "stone", STONE, "friend", door.clone());
    stay_at(&mut game, 900.0, 12);
    assert!(present(&game, "door"));
    set_variable(&game, "stone", STONE, "friend", nothing);
    set_variable(&game, "door", DOOR, "friend", door);
    stay_at(&mut game, 900.0, 6);
    assert!(!present(&game, "door"));

    stay_at(&mut game, 0.0, 2);
    let door = object(&game, "door");
    assert_eq!(
        variable(&game, "door", DOOR, "friend"),
        door,
        "itself, anew"
    );
    let coin = object(&game, "n1");
    set_variable(&game, "door", DOOR, "friend", coin);
    stay_at(&mut game, 900.0, 12);
    assert!(present(&game, "door") && present(&game, "n1"));
    let stone = object(&game, "stone");
    set_variable(&game, "door", DOOR, "friend", stone.clone());
    stay_at(&mut game, 900.0, 6);
    assert!(!present(&game, "door"), "what stays is found again");
    stay_at(&mut game, 0.0, 2);
    assert_eq!(variable(&game, "door", DOOR, "friend"), stone);
}

/// Two doors that name each other are one unit: when one cannot go, neither does.
#[test]
fn doors_of_one_unit_go_together() {
    let project = doors_project();
    edit_level(&project, |level| {
        let mut other = placed(DOOR, "Door");
        other["data"]["variable_overrides"] = json!({ "friend": "door" });
        let objects = level["objects"].as_array_mut().unwrap();
        objects.push(object("other", 1.0, json!([other])));
    });
    let mut game = play_with_seconds(project.path());
    let stone = Value::Entity(entity(&game.scene_store.read().world, "stone"));
    let door = Value::Entity(entity(&game.scene_store.read().world, "door"));
    assert_eq!(variable(&game, "other", DOOR, "friend"), door);
    let other = Value::Entity(entity(&game.scene_store.read().world, "other"));
    set_variable(&game, "stone", STONE, "friend", other);
    stay_at(&mut game, 900.0, 6);
    assert!(present(&game, "door") && runs(&game, "door"));
    assert!(present(&game, "other") && runs(&game, "other"));
    set_variable(&game, "stone", STONE, "friend", stone);
    stay_at(&mut game, 900.0, 6);
    assert!(!present(&game, "door") && !present(&game, "other"));
    stay_at(&mut game, 0.0, 2);
    let door = Value::Entity(entity(&game.scene_store.read().world, "door"));
    assert_eq!(variable(&game, "other", DOOR, "friend"), door);
}

#[test]
fn a_save_has_the_doors_that_are_away() {
    let project = doors_project();
    let mut game = play_with_seconds(project.path());
    set_variable(&game, "door", DOOR, "count", Value::Int(30));
    put_coins(&game, "door", 50);
    put_coins(&game, &bell("door"), 60);
    let here = save(&mut game, "here");
    stay_at(&mut game, 900.0, 6);
    assert!(!present(&game, "door"));
    let away = save(&mut game, "away");
    assert_eq!(ids(away.objects.keys()), ["door", &bell("door")]);
    assert_eq!(away.objects, here.objects);
    assert_eq!(away.destroyed, here.destroyed);
    assert_eq!(
        away.scripts[&script_of("door")],
        here.scripts[&script_of("door")]
    );
    drop(game);

    // Twice: from a save of a game that never went there itself, too.
    for slot in ["away", "again"] {
        let mut game = load_with_seconds(project.path(), slot);
        stay_at(&mut game, 900.0, 7);
        assert!(!present(&game, "door"), "it is not loaded for good");
        let again = save(&mut game, "again");
        assert_eq!(again.objects, away.objects);
        assert_eq!(again.destroyed, away.destroyed);
        assert_eq!(
            again.scripts[&script_of("door")],
            away.scripts[&script_of("door")]
        );
        stay_at(&mut game, 0.0, 2);
        assert_eq!(count(&game, "door"), Value::Int(30));
        assert_eq!(
            (coins(&game, "door"), coins(&game, &bell("door"))),
            (50, 60)
        );
    }
}

/// A Save Game component on `object`, or in the class of one, that says `saved`.
fn saved_rule(saved: bool) -> serde_json::Value {
    json!({ "class_name": "SaveGameComponent", "enabled": true, "data": { "saved": saved } })
}

/// [`doors_project`] with a Save Game component in `Door` that keeps it out of
/// saves. Beside the doors are a plain thing that is not saved, with a part that
/// says it is.
fn unsaved_project(streams: bool) -> Project {
    let project = doors_project();
    let class = |slot: &str, class: &str, data: serde_json::Value| json!({ "slot_id": slot, "class_name": class, "enabled": true, "data": data });
    let components = json!([
        class(LOCK, "VaultComponent", json!({ "coins": 10 })),
        class(BELL, "VaultComponent", json!({ "coins": 20 })),
        class(RULE, "LevelStreamingComponent", json!({})),
        class(KEEP, "SaveGameComponent", json!({ "saved": false })),
    ]);
    let prefab = json!({ "components": components });
    write_class(
        project.path(),
        "Door",
        DOOR,
        Some(door_module("Door")),
        Some(prefab),
    );
    edit_level(&project, |level| {
        level["world_settings"]["level_streaming"] = json!(streams);
        let objects = level["objects"].as_array_mut().unwrap();
        objects.push(object(
            "prop",
            0.0,
            json!([vault(1, None), saved_rule(false)]),
        ));
        let mut part = object("part", 0.0, json!([vault(2, None), saved_rule(true)]));
        part["parent"] = json!("prop");
        objects.push(part);
        // The rule of what stays in the world holds for what left it.
        let mut ship = object("ship", 0.0, json!([saved_rule(false)]));
        ship["props"] = json!({ "rigid_frame": true });
        objects.push(ship);
        let mut cargo = object("cargo", 0.0, json!([vault(3, None)]));
        cargo["parent"] = json!("ship");
        objects.push(cargo);
    });
    project
}

/// A Save Game component does not keep an object in the world, and what it
/// keeps out of a save stays out while the object is away.
#[test]
fn what_is_not_saved_leaves_and_is_not_saved_from_there() {
    let play_through = |streams: bool| {
        let project = unsaved_project(streams);
        let mut game = play_with_seconds(project.path());
        set_variable(&game, "door", DOOR, "count", Value::Int(30));
        put_coins(&game, "door", 50);
        put_coins(&game, "prop", 60);
        put_coins(&game, "part", 70);
        put_coins(&game, "cargo", 80);
        stay_at(&mut game, 900.0, 6);
        for id in ["door", "prop", "part", "cargo"] {
            assert_eq!(present(&game, id), !streams, "{id}");
        }
        let away = save(&mut game, "away");
        stay_at(&mut game, 0.0, 2);
        // It is as play left it for as long as the level is.
        assert_eq!(count(&game, "door"), Value::Int(30));
        assert_eq!((coins(&game, "door"), coins(&game, "prop")), (50, 60));
        stay_at(&mut game, 900.0, 6);
        drop(game);

        let mut game = load_with_seconds(project.path(), "away");
        stay_at(&mut game, 0.0, 2);
        assert_eq!(count(&game, "door"), Value::Int(7));
        assert_eq!((coins(&game, "door"), coins(&game, "prop")), (11, 1));
        assert_eq!((coins(&game, "part"), coins(&game, "cargo")), (70, 3));
        away
    };
    let (on, off) = (play_through(true), play_through(false));
    assert_eq!(ids(off.objects.keys()), ["part"]);
    assert_eq!(on.objects, off.objects);
    assert_eq!(on.destroyed, off.destroyed);
    assert!(!off.scripts.contains_key(&script_of("door")));
    assert!(!on.scripts.contains_key(&script_of("door")));
}

/// A script may turn the rule off and on; the value goes with the object.
#[test]
fn a_save_rule_that_play_changed_holds_while_away() {
    let play_through = |streams: bool| {
        let project = unsaved_project(streams);
        edit_level(&project, |level| {
            let objects = level["objects"].as_array_mut().unwrap();
            objects.push(object(
                "toggled",
                0.0,
                json!([vault(1, None), saved_rule(true)]),
            ));
        });
        let mut game = play_with_seconds(project.path());
        {
            let mut store = game.scene_store.write();
            let toggled = entity(&store.world, "toggled");
            let rule = attachments::instances(&store.world, toggled)
                .into_iter()
                .find(|it| {
                    let rule = store.world.get::<pulsar_class::SaveGameComponent>(*it);
                    rule.is_some()
                });
            let off = pulsar_class::SaveGameComponent { saved: false };
            store.world.insert(rule.unwrap(), off);
        }
        game.tick_once();
        stay_at(&mut game, 900.0, 6);
        assert_eq!(present(&game, "toggled"), !streams);
        let away = save(&mut game, "away");
        stay_at(&mut game, 0.0, 2);
        {
            let store = game.scene_store.read();
            let toggled = entity(&store.world, "toggled");
            let is_saved = pulsar_class::save_rule::is_saved(&store.world, toggled);
            assert!(!is_saved, "it came back with the rule it left with");
        }
        despawn(&game, "toggled");
        (away, save(&mut game, "gone"))
    };
    let (on, off) = (play_through(true), play_through(false));
    assert!(!off.0.objects.contains_key("toggled"));
    assert_eq!(on.0.objects, off.0.objects);
    assert_eq!(on.1.destroyed, off.1.destroyed);
    assert_eq!(ids(&off.1.destroyed), ["toggled"]);
}

/// Only a variable of it changed, so a save names nothing but its script.
#[test]
fn a_door_of_which_only_the_script_changed_is_loaded() {
    let project = doors_project();
    let mut game = play_with_seconds(project.path());
    set_variable(&game, "door", DOOR, "count", Value::Int(30));
    stay_at(&mut game, 900.0, 2);
    let away = save(&mut game, "away");
    assert_eq!(away.objects.len(), 0, "{:?}", away.objects);
    drop(game);
    let mut game = load_with_seconds(project.path(), "away");
    stay_at(&mut game, 900.0, 7);
    assert!(!present(&game, "door"));
    stay_at(&mut game, 0.0, 2);
    assert_eq!(count(&game, "door"), Value::Int(30));

    // And in a level that does not stream any more.
    edit_level(&project, |level| {
        level["world_settings"]["level_streaming"] = json!(false);
    });
    let game = load_with_seconds(project.path(), "away");
    assert!(present(&game, "far"));
    assert_eq!(count(&game, "door"), Value::Int(30));
}

/// The same things happen in a level that streams and in one that is there as a
/// whole: the two saves are the same.
#[test]
fn doors_save_the_same_with_streaming_on_and_off() {
    let play_through = |streams: bool| {
        let project = doors_project();
        edit_level(&project, |level| {
            level["world_settings"]["level_streaming"] = json!(streams);
        });
        let mut game = play_with_seconds(project.path());
        for (step, (x, id)) in [(0.0, "door"), (900.0, "far"), (0.0, "door"), (900.0, "far")]
            .into_iter()
            .enumerate()
        {
            stay_at(&mut game, x, 6);
            set_variable(&game, id, DOOR, "count", Value::Int(step as i64));
            put_coins(&game, &bell(id), 100 + step as i32);
        }
        assert_eq!(present(&game, "door"), !streams);
        save(&mut game, "end")
    };
    let (on, off) = (play_through(true), play_through(false));
    assert_eq!(on.objects, off.objects);
    assert_eq!(on.destroyed, off.destroyed);
    let counts = |save: &SaveData| {
        ["door", "far"].map(|id| {
            let script = &save.scripts[&script_of(id)];
            ["count", "begun"].map(|name| {
                let mut variables = script.variables.iter();
                variables.find(|it| it.name == name).cloned()
            })
        })
    };
    assert_eq!(counts(&on), counts(&off));
    assert_eq!(on.scripts.len(), off.scripts.len());
}

#[test]
fn a_destroyed_door_does_not_come_back() {
    let project = doors_project();
    let mut game = play_with_seconds(project.path());
    despawn(&game, "door");
    stay_at(&mut game, 900.0, 2);
    let away = save(&mut game, "away");
    assert_eq!(ids(&away.destroyed), ["door"]);
    assert!(!away.scripts.contains_key(&script_of("door")));
    stay_at(&mut game, 0.0, 7);
    assert!(!present(&game, "door") && !present(&game, &bell("door")));

    // While it is away: what it was is forgotten too.
    stay_at(&mut game, 900.0, 2);
    stay_at(&mut game, 0.0, 6);
    assert!(!present(&game, "far"));
    assert!(save(&mut game, "before")
        .scripts
        .contains_key(&script_of("far")));
    {
        let store = game.scene_store.clone();
        game.destroyed_elsewhere(&store.read().world, "far");
    }
    let after = save(&mut game, "after");
    assert!(!after.scripts.contains_key(&script_of("far")));
    stay_at(&mut game, 900.0, 2);
    assert!(!present(&game, "far"));
}

/// A level that starts over starts with new doors.
#[test]
fn a_level_that_ends_forgets_its_doors() {
    let project = doors_project();
    let mut game = play_with_seconds(project.path());
    set_variable(&game, "door", DOOR, "count", Value::Int(30));
    stay_at(&mut game, 900.0, 2);
    set_asset_focus(&game.scene_store, [0.0; 3]);
    game.request_level("test.level");
    game.process_level_requests().unwrap();
    stay_at(&mut game, 0.0, 2);
    assert_eq!(count(&game, "door"), Value::Int(7));
    assert_eq!(variable(&game, "door", DOOR, "begun"), Value::Int(1));
    assert_eq!(variable(&game, "door", DOOR, "away"), Value::Float(0.0));
}

/// A door in a layer goes with it and comes back as it was; one whose layer is
/// unloaded begins anew.
#[test]
fn a_door_goes_with_its_layer() {
    for streams in [true, false] {
        let project = quest_project(false);
        write_doors(project.path());
        edit_level(&project, |level| {
            let mut door = object("door", 0.0, json!([placed(DOOR, "Door")]));
            door["props"] = json!({ "layer": "quest" });
            level["objects"].as_array_mut().unwrap().push(door);
            level["world_settings"]["level_streaming"] = json!(streams);
        });
        let mut game = play_with_seconds(project.path());
        assert!(present(&game, "door"), "streams: {streams}");
        set_variable(&game, "door", DOOR, "count", Value::Int(30));
        let turn = |game: &mut TickLoop, on: bool| {
            assert!(layers::set_on(&game.scene_store.read().world, "quest", on));
            stay_at(game, 0.0, 2);
        };
        turn(&mut game, false);
        assert!(!present(&game, "door"));
        turn(&mut game, true);
        assert_eq!(count(&game, "door"), Value::Int(30));
        assert_eq!(variable(&game, "door", DOOR, "begun"), Value::Int(1));

        turn(&mut game, false);
        assert!(layers::unload(&game.scene_store.read().world, "quest"));
        turn(&mut game, true);
        assert_eq!(count(&game, "door"), Value::Int(7));
    }
}

/// A game that begins to host while it plays answers for its level as before.
#[test]
fn doors_leave_a_game_that_hosts() {
    let project = doors_project();
    for starts_over in [true, false] {
        let mut game = play_with_seconds(project.path());
        game.host(([127, 0, 0, 1], 0).into(), None).unwrap();
        if starts_over {
            game.request_level("test.level");
            game.process_level_requests().unwrap();
            stay_at(&mut game, 0.0, 2);
        }
        stay_at(&mut game, 900.0, 12);
        assert!(!present(&game, "door") && !present(&game, "n0"));
    }
}

/// What a player has goes where they go, not with the level.
#[test]
fn a_door_of_a_player_stays() {
    let project = doors_project();
    let mut game = play_with_seconds(project.path());
    {
        let mut store = game.scene_store.write();
        let door = entity(&store.world, "door");
        store
            .world
            .insert(door, crate::scripting::driver::PlayerSpawn);
    }
    stay_at(&mut game, 900.0, 7);
    assert!(present(&game, "door") && !present(&game, "n0"));
}

/// Many doors come in over several ticks. The script of each starts when all of
/// it is there, and with what it left with.
#[test]
fn no_script_starts_before_its_door_is_whole() {
    let project = doors_project();
    edit_level(&project, |level| {
        let objects = level["objects"].as_array_mut().unwrap();
        for n in 0..400 {
            objects.push(object(&format!("d{n}"), 0.0, json!([placed(DOOR, "Door")])));
        }
    });
    let mut game = play_with_seconds(project.path());
    let doors: Vec<String> = (0..400).map(|n| format!("d{n}")).collect();
    for id in &doors {
        set_variable(&game, id, DOOR, "count", Value::Int(30));
    }
    stay_at(&mut game, 900.0, 2);
    assert!(!present(&game, "d0"));
    game.set_blocking_level_loads(false);
    let mut partly = false;
    while !runs(&game, "d399") {
        go_to(&mut game, 0.0);
        partly |= present(&game, "d0") && !runs(&game, "d0");
        for id in doors.iter().filter(|id| runs(&game, id)) {
            assert_eq!(coins(&game, &bell(id)), 20);
            assert_eq!(count(&game, id), Value::Int(30));
        }
    }
    assert!(partly, "all of it came in one tick, so this says nothing");
}

/// A package has the doors in its cells.
#[test]
fn doors_leave_a_packaged_level() {
    let project = doors_project();
    cook_level(&project);
    let mut game = play_with_seconds(project.path());
    set_variable(&game, "door", DOOR, "count", Value::Int(30));
    stay_at(&mut game, 900.0, 2);
    assert!(!present(&game, "door") && present(&game, &bell("far")));
    stay_at(&mut game, 0.0, 2);
    assert_eq!(count(&game, "door"), Value::Int(30));
    assert_eq!(coins(&game, "door"), 11);
    drop(game);

    // A server that keeps its world reads them too.
    let mut game = super::keep::serve(project.path(), &Default::default());
    stay_at(&mut game, 900.0, 3);
    assert!(!present(&game, "door"));
}

/// Put the packaged cells of the level beside it.
fn cook_level(project: &Project) {
    let file = project.path().join("test.level");
    let registry = ClassRegistry::scan(project.path());
    let cells = cook(&std::fs::read(&file).unwrap(), &registry);
    std::fs::write(cooked_path(&file), cells.unwrap().unwrap()).unwrap();
}

/// The report says what an author sees: a door is one object.
#[test]
fn the_report_counts_a_door_once() {
    let project = doors_project();
    let level = RuntimeLevel::prepare(
        &project.path().join("test.level"),
        &ClassRegistry::scan(project.path()),
    );
    let report = level.unwrap().streaming_report().unwrap();
    assert_eq!(report.streaming, 100 + 2);
    for (class, id) in [("Hero", "hero"), ("Stone", "stone")] {
        let by_class = KeptReason::ScriptClass {
            class: class.into(),
            why: ClassStays::NotAllowed,
        };
        let kept = report.kept.iter().find(|group| group.reason == by_class);
        assert_eq!(kept.unwrap().causes, [id]);
    }
    assert_eq!(report.kept_objects(), 2);
}

/// And it says which of the other reasons a class has that did ask to leave.
#[test]
fn the_report_tells_why_a_class_cannot_leave() {
    let project = doors_project();
    edit_level(&project, |level| {
        let mut off = placed(DOOR, "Door");
        off["enabled"] = json!(false);
        let gone = placed("no-such-class", "Gone");
        let objects = level["objects"].as_array_mut().unwrap();
        objects.push(object("off", 0.0, json!([])));
        objects.push(object("lost", 0.0, json!([gone])));
        level["components"]["off"] = json!([off]);
    });
    let level = RuntimeLevel::prepare(
        &project.path().join("test.level"),
        &ClassRegistry::scan(project.path()),
    );
    let report = level.unwrap().streaming_report().unwrap();
    for (class, id) in [("Door", "off"), ("Gone", "lost")] {
        let unmade = KeptReason::ScriptClass {
            class: class.into(),
            why: ClassStays::CannotBeMade,
        };
        let kept = report.kept.iter().find(|group| group.reason == unmade);
        assert_eq!(kept.unwrap().causes, [id]);
    }
}

/// Not a check of a time: run it in a release build and read what it prints.
#[test]
#[ignore = "a measurement"]
fn a_thousand_doors_in_the_streaming_budget() {
    let project = doors_project();
    edit_level(&project, |level| {
        let objects = level["objects"].as_array_mut().unwrap();
        for n in 0..1000 {
            let x = f64::from(n % 40) * 2.0;
            let id = format!("d{n}");
            objects.push(object(&id, x, json!([placed(DOOR, "Door")])));
        }
    });
    let mut game = play_with_seconds(project.path());
    game.set_blocking_level_loads(false);
    let doors = |game: &TickLoop| {
        (0..1000)
            .filter(|n| present(game, &format!("d{n}")))
            .count()
    };
    assert_eq!(doors(&game), 1000);
    for x in [2000.0, 0.0, 2000.0, 0.0] {
        set_asset_focus(&game.scene_store, [x, 0.0, 0.0]);
        let mut ticks: Vec<Duration> = Vec::new();
        let there = if x == 0.0 { 1000 } else { 0 };
        while doors(&game) != there && ticks.len() < 5000 {
            let started = std::time::Instant::now();
            game.tick_once();
            ticks.push(started.elapsed());
        }
        assert_eq!(doors(&game), there);
        ticks.sort_unstable();
        println!(
            "to {x}: {} ticks, {:?} in all, a tick {:?} in the middle and {:?} at most",
            ticks.len(),
            ticks.iter().sum::<Duration>(),
            ticks[ticks.len() / 2],
            ticks[ticks.len() - 1],
        );
    }
    let still = std::time::Instant::now();
    stay_at(&mut game, 0.0, 100);
    println!("a tick with nothing to stream: {:?}", still.elapsed() / 100);
}

/// [`play_with_seconds`], on a server that keeps its world on `shelf`, going on
/// with the world it finds there.
fn keep_with_seconds(root: &Path, shelf: &Shelf) -> TickLoop {
    let dt = Duration::from_secs(1);
    let mut game = TickLoop::new(TickMode::Fixed { dt }, 0);
    game.set_blocking_level_loads(true);
    game.enable_scripting(root);
    let long = Duration::from_secs(3600);
    if game.keep_world_in(Box::new(shelf.clone()), long).unwrap() {
        assert!(game.request_kept_world());
    } else {
        game.request_level("test.level");
    }
    game.process_level_requests().unwrap();
    game.tick_once();
    game.tick_once();
    game
}

/// The state of a door that is away is in the kept world, whether the cut that
/// has it was made before it left or while it was out.
#[test]
fn a_kept_world_has_the_door_that_is_away() {
    let project = doors_project();
    let shelf = Shelf::default();
    let mut game = keep_with_seconds(project.path(), &shelf);
    keep(&mut game);
    set_variable(&game, "door", DOOR, "count", Value::Int(30));
    put_coins(&game, "door", 50);
    stay_at(&mut game, 900.0, 6);
    assert!(!present(&game, "door") && !runs(&game, "door"));
    keep(&mut game);
    // Only what changed since: the door is still out.
    keep(&mut game);
    drop(game);

    // The door is there from the start, and leaves with what it was left with.
    let mut game = keep_with_seconds(project.path(), &shelf);
    assert_eq!(count(&game, "door"), Value::Int(30));
    assert_eq!(coins(&game, "door"), 50);
    stay_at(&mut game, 900.0, 12);
    assert!(!present(&game, "door"));
    keep(&mut game);
    stay_at(&mut game, 0.0, 2);
    assert_eq!(count(&game, "door"), Value::Int(30));
    assert_eq!(coins(&game, "door"), 50);
}

/// A server's door leaves with its script, and a player's machine keeps its
/// copy, which the server says nothing of. A player does not use packaged cells,
/// which have the doors in them.
#[test]
fn a_door_leaves_on_a_server_and_stays_on_a_players_machine() {
    let project = doors_project();
    cook_level(&project);
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let start = || {
        let dt = Duration::from_secs(1);
        let mut game = TickLoop::new(TickMode::Fixed { dt }, 0);
        game.set_blocking_level_loads(true);
        game.enable_scripting(project.path());
        game
    };

    let mut server = start();
    let address = server.host(([127, 0, 0, 1], 0).into(), None);
    let address = address.expect("listens").to_string();
    server.request_level("test.level");
    server.process_level_requests().unwrap();
    server.tick_once();
    server.tick_once();
    set_variable(&server, "door", DOOR, "count", Value::Int(30));

    let mut client = start();
    client.connect(&address, None).expect("connects");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !(client.current_level() == Some("test.level") && present(&client, "door")) {
        assert!(
            std::time::Instant::now() < deadline,
            "the player loads nothing"
        );
        server.tick_once();
        client.tick_once();
        std::thread::sleep(Duration::from_millis(3));
    }
    for _ in 0..6 {
        go_to(&mut server, 900.0);
        go_to(&mut client, 900.0);
    }
    assert!(!present(&server, "door") && !runs(&server, "door"));
    assert!(present(&client, "door"), "nobody would give it back");

    stay_at(&mut server, 0.0, 2);
    assert_eq!(count(&server, "door"), Value::Int(30));
    assert_eq!(variable(&server, "door", DOOR, "begun"), Value::Int(1));
}
