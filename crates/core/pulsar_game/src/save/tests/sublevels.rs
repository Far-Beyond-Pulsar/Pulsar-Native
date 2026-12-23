//! Objects of the levels shown inside a level: saved like the level's own.

use engine_backend::scene::level_instances;
use helio_component::components::SubLevelDisplayComponent;

use super::left::{enter, world_of, write_other_level};
use super::streaming::{coins, despawn, ids, present};
use super::*;

fn display(root: &Path, level: &str) -> serde_json::Value {
    json!({ "class_name": "SubLevelDisplayComponent", "enabled": true,
            "data": { "enabled": true, "level": root.join(level) } })
}

/// A level of `(id, parent, component records)`.
fn write(root: &Path, name: &str, objects: &[(&str, Option<&str>, serde_json::Value)]) {
    let objects: Vec<_> = objects
        .iter()
        .map(|(id, parent, records)| {
            json!({ "id": id, "name": id, "object_type": "Empty", "parent": parent,
                    "visible": true, "locked": false, "props": {},
                    "transform": { "position": [1.0, 2.0, 3.0], "rotation": [0.0, 0.0, 0.0],
                                   "scale": [1.0, 1.0, 1.0] },
                    "component_instances": records })
        })
        .collect();
    std::fs::write(
        root.join(name),
        json!({ "version": "2.3", "objects": objects, "components": {}, "metadata": {} })
            .to_string(),
    )
    .unwrap();
}

/// `door` and `window` both show the room, whose `hatch` shows the cellar.
fn sublevel_project() -> Project {
    let project = project();
    let root = project.path();
    write(
        root,
        "cellar.level",
        &[("barrel", None, json!([vault(1, None)]))],
    );
    write(
        root,
        "room.level",
        &[
            ("lamp", None, json!([vault(1, None)])),
            ("bulb", Some("lamp"), json!([vault(1, None)])),
            ("chair", None, json!([vault(1, None)])),
            ("hatch", None, json!([display(root, "cellar.level")])),
        ],
    );
    write(
        root,
        "test.level",
        &[
            ("hero", None, json!([placed(HERO, "Hero")])),
            ("door", None, json!([display(root, "room.level")])),
            ("window", None, json!([display(root, "room.level")])),
        ],
    );
    project
}

fn set_coins(game: &TickLoop, id: &str, coins: i32) {
    let mut store = game.scene_store.write();
    let instance = vaults(&store.world, id)[0].0;
    store
        .world
        .get_mut::<VaultComponent>(instance)
        .unwrap()
        .coins = coins;
}

fn change_display(game: &TickLoop, id: &str, change: impl FnOnce(&mut SubLevelDisplayComponent)) {
    let mut store = game.scene_store.write();
    let world = &mut store.world;
    let instance = attachments::instances(world, entity(world, id))[0];
    change(&mut world.get_mut::<SubLevelDisplayComponent>(instance).unwrap());
}

/// Change the door's room, its cellar, and what refers to them.
fn change_sublevels(game: &TickLoop) {
    set_coins(game, "door/bulb", 7);
    set_coins(game, "door/hatch/barrel", 8);
    despawn(game, "door/chair");
    let lamp = {
        let mut store = game.scene_store.write();
        let world = &mut store.world;
        move_to(world, "door/lamp", [4.0, 5.0, 6.0]);
        let lamp = entity(world, "door/lamp");
        world
            .spawn_object(
                SpawnObject::new("Made")
                    .with_id("made")
                    .with_parent(Some(lamp)),
            )
            .unwrap();
        // One leaves the sublevel's tree.
        let (hatch, hero) = (entity(world, "door/hatch"), entity(world, "hero"));
        world.reparent(hatch, Some(hero)).unwrap();
        lamp
    };
    set_variable(game, "hero", HERO, "friend", Value::Entity(lamp));
}

#[test]
fn what_changed_in_sublevels_comes_back() {
    let dir = sublevel_project();
    let mut game = play(dir.path());
    assert!(present(&game, "window/hatch/barrel"), "sublevels nest");
    let new = save(&mut game, "new");
    assert_eq!(ids(new.objects.keys()), [""; 0]);
    assert!(new.sublevels.is_empty(), "nothing is said of them");

    change_sublevels(&game);
    let before = world_of(&game);
    let saved = save(&mut game, "s");
    assert_eq!(ids(&saved.destroyed), ["door/chair"]);
    assert_eq!(
        ids(saved.objects.keys()),
        [
            "door/bulb",
            "door/hatch",
            "door/hatch/barrel",
            "door/lamp",
            "made"
        ]
    );
    assert!(saved.objects["door/bulb"].spawned.is_none());
    assert_eq!(
        saved.objects["door/bulb"].components[0]
            .fields
            .keys()
            .collect::<Vec<_>>(),
        ["coins"]
    );
    assert_eq!(
        ids(saved.sublevels.keys()),
        ["door", "door/hatch"],
        "the window's room is as its file has it"
    );

    let mut again = load(dir.path(), "s");
    assert_eq!(world_of(&again), before);
    let lamp = entity(&again.scene_store.read().world, "door/lamp");
    assert_eq!(
        variable(&again, "hero", HERO, "friend"),
        Value::Entity(lamp)
    );
    let resaved = save(&mut again, "s2");
    assert_eq!(
        (resaved.objects, resaved.destroyed, resaved.sublevels),
        (saved.objects, saved.destroyed, saved.sublevels)
    );
}

/// A level left earlier has them too.
#[test]
fn a_level_is_left_with_its_sublevels() {
    let dir = sublevel_project();
    write_other_level(dir.path());
    let mut game = play(dir.path());
    change_sublevels(&game);
    let before = world_of(&game);
    enter(&mut game, "other.level");
    assert_eq!(world_of(&game).len(), 1);
    enter(&mut game, "test.level");
    assert_eq!(world_of(&game), before);
}

fn tick_until(game: &mut TickLoop, done: impl Fn(&TickLoop) -> bool) {
    for _ in 0..10_000 {
        if done(game) {
            return;
        }
        game.tick_once();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("it never came");
}

/// Sublevels come from a worker while the game runs. Arriving is no change, and
/// the changed ones are there when a loaded game begins.
#[test]
fn a_sublevel_that_arrives_while_playing_is_the_levels() {
    let dir = sublevel_project();
    let mut game = new_game(dir.path());
    game.set_blocking_level_loads(false);
    game.request_level("test.level");
    let all = |game: &TickLoop| {
        present(game, "door/hatch/barrel") && present(game, "window/hatch/barrel")
    };
    tick_until(&mut game, all);
    let store = game.save_store().unwrap();
    let written = |slot: &'static str| {
        let store = store.clone();
        move |_: &TickLoop| store.info(slot).is_ok()
    };
    game.save_game("new");
    tick_until(&mut game, written("new"));
    let new = store.read("new").unwrap().1;
    assert_eq!(ids(new.objects.keys()), [""; 0]);
    assert!(new.destroyed.is_empty() && new.sublevels.is_empty());

    change_sublevels(&game);
    let before = world_of(&game);
    game.save_game("s");
    tick_until(&mut game, written("s"));

    let mut again = new_game(dir.path());
    again.set_blocking_level_loads(false);
    again.load_game("s");
    tick_until(&mut again, |game| !game.level_load_pending());
    assert_eq!(
        coins(&again, "door/hatch/barrel"),
        8,
        "before its first tick"
    );
    assert!(!present(&again, "door/chair"));
    tick_until(&mut again, all);
    assert_eq!(world_of(&again), before);
}

/// What a display no longer shows is not saved, and is as its file has it when
/// it is shown again.
#[test]
fn a_sublevel_that_is_hidden_and_shown_is_new() {
    let dir = sublevel_project();
    let mut game = play(dir.path());
    change_sublevels(&game);
    save(&mut game, "s");
    let mut game = load(dir.path(), "s");

    let hidden = |game: &TickLoop, id: &str| {
        crate::save::sublevels::is_hidden(&game.scene_store.read().world, id)
    };
    assert!(!hidden(&game, "door/lamp"));
    change_display(&game, "door", |display| display.enabled = false);
    game.tick_once();
    assert!(!present(&game, "door/lamp"));
    assert!(hidden(&game, "door/lamp") && hidden(&game, "door/hatch/barrel"));
    assert!(!hidden(&game, "hero") && !hidden(&game, "window/hatch/barrel"));
    let hidden = save(&mut game, "hidden");
    assert_eq!(ids(&hidden.destroyed), [""; 0]);
    assert_eq!(ids(hidden.objects.keys()), ["door"]);
    assert!(!present(&load(dir.path(), "hidden"), "door/lamp"));

    change_display(&game, "door", |display| display.enabled = true);
    game.tick_once();
    assert!(present(&game, "door/chair"));
    assert_eq!(coins(&game, "door/bulb"), 1);
    let shown = save(&mut game, "shown");
    assert_eq!(ids(&shown.destroyed), [""; 0]);
    assert_eq!(ids(shown.objects.keys()), [""; 0]);

    // Another level behind the same door.
    let cellar = dir.path().join("cellar.level");
    change_display(&game, "door", |display| {
        display.level = cellar.to_string_lossy().into_owned().into();
    });
    game.tick_once();
    set_coins(&game, "door/barrel", 5);
    save(&mut game, "cellar");
    let again = load(dir.path(), "cellar");
    assert_eq!(coins(&again, "door/barrel"), 5);
    assert!(!present(&again, "door/lamp"));
}

/// The file of a sublevel is gone: a save that needs it fails, and a saved game
/// loads without it.
#[test]
fn a_sublevel_without_its_file() {
    let dir = sublevel_project();
    let mut game = play(dir.path());
    set_coins(&game, "door/hatch/barrel", 8);
    set_coins(&game, "door/bulb", 7);
    save(&mut game, "s");
    std::fs::remove_file(dir.path().join("cellar.level")).unwrap();

    let failed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = Arc::clone(&failed);
    let _saved = game.events.bus().subscribe(move |e: &GameSaved| {
        log.lock().unwrap().push(e.error.clone());
    });
    game.save_game("s2");
    game.tick_once();
    let failed = failed.lock().unwrap().clone();
    assert!(
        failed.len() == 1 && failed[0].contains("cellar.level"),
        "{failed:?}"
    );

    let again = load(dir.path(), "s");
    assert_eq!(coins(&again, "door/bulb"), 7);
    assert!(!present(&again, "door/hatch/barrel"));
}

/// An instance made in memory has no file to come back from.
#[test]
fn an_instance_made_in_play_is_not_saved() {
    let dir = sublevel_project();
    let mut game = play(dir.path());
    {
        let mut store = game.scene_store.write();
        let world = &mut store.world;
        let root = level_instances::create_level_instance(world, "temporary").unwrap();
        let spec = SpawnObject::new("wall").with_id("wall");
        level_instances::spawn_in_level_instance(world, root, spec).unwrap();
    }
    game.tick_once();
    let saved = save(&mut game, "s");
    assert!(!saved.objects.contains_key("wall"));
}

/// A sublevel saved before transforms were relative to the parent: what the
/// file says of a child is not where it stands, and the save does not mix them
/// up.
#[test]
fn a_sublevel_of_an_old_format() {
    let dir = sublevel_project();
    let room = dir.path().join("room.level");
    let mut json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&room).unwrap()).unwrap();
    json["version"] = json!("2.1");
    std::fs::write(&room, json.to_string()).unwrap();
    let mut game = play(dir.path());
    // Where the file has it, were the values relative.
    move_to(&game.scene_store.read().world, "door/bulb", [1.0, 2.0, 3.0]);
    set_coins(&game, "door/lamp", 3);
    game.tick_once();
    let before = world_of(&game);
    save(&mut game, "s");
    assert_eq!(world_of(&load(dir.path(), "s")), before);
}
