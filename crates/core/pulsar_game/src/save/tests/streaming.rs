//! Saving and loading in a level whose objects come and go by distance.

use engine_backend::scene::level_streaming::layers::{self, LayerState};
use engine_backend::scene::level_streaming::StreamingClassRegistration;

use super::*;
use crate::save::track::ChangeTracker;

pulsar_plugins::inventory::submit! {
    StreamingClassRegistration {
        origin: "engine:save_test",
        class_name: "VaultComponent",
        reach: |_| Some(1.0),
        in_metres: false,
        reach_assets: None,
        scenery: false,
        as_loaded: None,
    }
}

/// `n0` to `n99`, 10 m apart along x, of which those within 100 m of the viewer
/// are in the world; and `hero`, a class instance, which stays.
pub(super) fn streaming_project() -> Project {
    let project = project();
    let transform = |x: u32| {
        json!({ "position": [f64::from(x), 0.0, 0.0], "rotation": [0.0, 0.0, 0.0],
                "scale": [1.0, 1.0, 1.0] })
    };
    let object = |id: String, x: u32, records: serde_json::Value| {
        json!({ "id": id, "name": id, "object_type": "Empty", "transform": transform(x),
                "visible": true, "locked": false, "props": {}, "component_instances": records })
    };
    let mut objects: Vec<_> = (0..100)
        .map(|n| object(format!("n{n}"), n * 10, json!([vault(1, None)])))
        .collect();
    objects.push(object("hero".into(), 0, json!([placed(HERO, "Hero")])));
    std::fs::write(
        project.path().join("test.level"),
        json!({
            "version": "2.3", "objects": objects, "components": {}, "metadata": {},
            "world_settings": {
                "level_streaming": true,
                "streaming_cell_size": 10.0,
                "streaming_load_range": 100.0
            },
        })
        .to_string(),
    )
    .unwrap();
    project
}

/// The viewer goes to `x`, and the level follows.
pub(super) fn go_to(game: &mut TickLoop, x: f64) {
    engine_backend::scene::set_asset_focus(&game.scene_store, [x, 0.0, 0.0]);
    game.tick_once();
}

pub(super) fn present(game: &TickLoop, id: &str) -> bool {
    game.scene_store.read().world.entity_for(id).is_some()
}

pub(super) fn coins(game: &TickLoop, id: &str) -> i32 {
    vaults(&game.scene_store.read().world, id)[0].1.coins
}

pub(super) fn despawn(game: &TickLoop, id: &str) {
    let mut store = game.scene_store.write();
    let object = entity(&store.world, id);
    store.world.despawn_tree(object);
}

pub(super) fn ids<'s>(ids: impl IntoIterator<Item = &'s String>) -> Vec<&'s str> {
    ids.into_iter().map(String::as_str).collect()
}

#[test]
fn an_object_whose_cell_is_out_is_neither_destroyed_nor_new() {
    let project = streaming_project();
    let mut game = play(project.path());
    assert!(present(&game, "n0") && !present(&game, "n90"), "it streams");
    let start = save(&mut game, "start");
    assert_eq!(start.destroyed.len(), 0);
    assert_eq!(start.objects.len(), 0, "{:?}", start.objects);

    go_to(&mut game, 900.0);
    assert!(!present(&game, "n0") && present(&game, "n90"));
    let there = save(&mut game, "there");
    assert_eq!(ids(&there.destroyed), [""; 0], "n0 only left");
    assert_eq!(
        there.objects.len(),
        0,
        "n90 only arrived: {:?}",
        there.objects
    );
    assert_eq!(there.viewed_from[0], [900.0, 0.0, 0.0]);

    // One that arrived is the level's: destroyed and changed like any other.
    despawn(&game, "n90");
    {
        let store = game.scene_store.read();
        move_to(&store.world, "n91", [910.0, 5.0, 0.0]);
    }
    let changed = save(&mut game, "changed");
    assert_eq!(ids(&changed.destroyed), ["n90"]);
    assert_eq!(ids(changed.objects.keys()), ["n91"]);
    assert!(changed.objects["n91"].spawned.is_none());

    // And it stays so when everything around it left.
    go_to(&mut game, 0.0);
    let back = save(&mut game, "back");
    assert_eq!(back.destroyed, changed.destroyed);
    assert_eq!(back.objects, changed.objects);
}

/// The same things happen in a level that streams and in one that is there as a
/// whole: the two saves are the same.
#[test]
fn a_play_through_saves_the_same_with_streaming_on_and_off() {
    let play_through = |streams: bool| {
        let project = streaming_project();
        if !streams {
            let file = project.path().join("test.level");
            let level = std::fs::read_to_string(&file).unwrap();
            let on = "\"level_streaming\":true";
            assert!(level.contains(on));
            std::fs::write(&file, level.replace(on, "\"level_streaming\":false")).unwrap();
        }
        let mut game = play(project.path());
        for (step, place) in [0, 40, 90, 10, 60, 0, 90].into_iter().enumerate() {
            go_to(&mut game, f64::from(place) * 10.0);
            let here = |n: u32| format!("n{}", place + n);
            // Pay into one, move one a little and one far, hide one.
            {
                let mut store = game.scene_store.write();
                let world = &mut store.world;
                let vault = vaults(world, &here(1))[0].0;
                world.get_mut::<VaultComponent>(vault).unwrap().coins += 1 + step as i32;
                let hidden = entity(world, &here(2));
                world.get_mut::<Visibility>(hidden).unwrap().visible = step % 2 == 0;
                let x = f64::from(place) * 10.0;
                move_to(world, &here(3), [x + 30.0, 0.25 * step as f64, 0.0]);
                move_to(world, &here(4), [x + 40.0, 300.0 + step as f64, 0.0]);
            }
            if step < 3 {
                despawn(&game, &here(5));
            }
            game.tick_once();
        }
        assert_eq!(present(&game, "n1"), !streams, "it left, changed");
        let there = save(&mut game, "there");
        go_to(&mut game, 0.0);
        let back = save(&mut game, "back");
        assert_eq!(there.objects, back.objects);
        assert_eq!(there.destroyed, back.destroyed);
        // The coins there were, and those of the two visits.
        assert_eq!(coins(&game, "n1"), 1 + 1 + 6);
        back
    };
    let (on, off) = (play_through(true), play_through(false));
    assert_eq!(on.objects, off.objects);
    assert_eq!(on.destroyed, off.destroyed);
    assert!(!on.objects.is_empty());
}

/// [`streaming_project`], in which `n1` to `n3` are in the layer `quest`. If it
/// `streams` it is split into regions.
pub(super) fn quest_project(streams: bool) -> Project {
    let project = streaming_project();
    let file = project.path().join("test.level");
    let mut level: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    level["world_settings"]["level_streaming"] = json!(streams);
    for n in 1..=3 {
        level["objects"][n]["props"] = json!({ "layer": "quest" });
    }
    std::fs::write(&file, level.to_string()).unwrap();
    if streams {
        split_into_regions(&file);
    }
    project
}

fn put_coins(game: &TickLoop, id: &str, coins: i32) {
    let mut store = game.scene_store.write();
    let vault = vaults(&store.world, id)[0].0;
    let mut vault = store.world.get_mut::<VaultComponent>(vault).unwrap();
    vault.coins = coins;
}

/// A layer that was unloaded has nothing of what play changed in it, in the game
/// and in a save of the same tick. What play changes after that is saved again.
#[test]
fn a_saved_game_forgets_what_was_unloaded() {
    for streams in [true, false] {
        let project = quest_project(streams);
        let mut game = play(project.path());
        let turn = |game: &mut TickLoop, on: bool| {
            let known = layers::set_on(&game.scene_store.read().world, "quest", on);
            assert!(known);
            go_to(game, 0.0);
            go_to(game, 0.0);
        };
        put_coins(&game, "n1", 50);
        despawn(&game, "n2");
        game.tick_once();
        // Once from a save that knows of the changes.
        let before = save(&mut game, "before");
        assert_eq!(ids(&before.destroyed), ["n2"]);
        drop(game);
        let mut game = load(project.path(), "before");
        assert_eq!(coins(&game, "n1"), 50);
        despawn(&game, "n3");

        assert!(layers::unload(&game.scene_store.read().world, "quest"));
        let unloaded = save(&mut game, "unloaded");
        assert_eq!(ids(&unloaded.destroyed), [""; 0]);
        assert_eq!(unloaded.objects.len(), 0, "{:?}", unloaded.objects);
        assert_eq!(unloaded.layers["quest"].state, LayerState::Off);
        let mut loaded = load(project.path(), "unloaded");
        for game in [&mut game, &mut loaded] {
            go_to(game, 0.0);
            assert!((1..=3).all(|n| !present(game, &format!("n{n}"))));
            let later = save(game, "later");
            assert_eq!(later.destroyed, unloaded.destroyed);
            assert_eq!(later.objects, unloaded.objects);
            turn(game, true);
            assert!((1..=3).all(|n| present(game, &format!("n{n}"))));
            assert_eq!(coins(game, "n1"), 1);
        }
        drop(loaded);

        put_coins(&game, "n1", 70);
        game.tick_once();
        turn(&mut game, false);
        let kept = save(&mut game, "kept");
        assert_eq!(ids(kept.objects.keys()), ["n1"]);
        assert_eq!(kept.layers, unloaded.layers, "how often it was is kept");
        let mut game = load(project.path(), "kept");
        turn(&mut game, true);
        assert_eq!(coins(&game, "n1"), 70);

        // It is gone from where nobody is, too.
        turn(&mut game, false);
        assert!(layers::unload(&game.scene_store.read().world, "quest"));
        assert!(layers::set_on(
            &game.scene_store.read().world,
            "quest",
            true
        ));
        go_to(&mut game, 900.0);
        let far = save(&mut game, "far");
        assert_eq!(far.objects.len(), 0, "{:?}", far.objects);
        assert_eq!(ids(&far.destroyed), [""; 0]);
    }
}

/// What the layers are set to is saved, and what play changed in one that is not on.
#[test]
fn a_saved_game_knows_its_layers() {
    use LayerState::{Off, On, Ready};

    for (streams, out) in [(true, Off), (false, Off), (true, Ready), (false, Ready)] {
        let project = quest_project(streams);
        let mut game = play(project.path());
        assert!(present(&game, "n1") && present(&game, "n3"));
        put_coins(&game, "n1", 50);
        despawn(&game, "n2");
        game.tick_once();
        let turn = |game: &mut TickLoop, to: LayerState| {
            assert!(layers::set(&game.scene_store.read().world, "quest", to));
            go_to(game, 0.0);
            go_to(game, 0.0);
        };
        turn(&mut game, out);
        assert!(present(&game, "n0") && !present(&game, "n1") && !present(&game, "n3"));
        let saved = save(&mut game, "off");
        assert_eq!(ids(&saved.destroyed), ["n2"]);
        assert_eq!(ids(saved.objects.keys()), ["n1"]);
        drop(game);

        let mut game = load(project.path(), "off");
        let quest = layers::state(&game.scene_store.read().world, "quest");
        assert_eq!(quest, Some(out));
        assert!(present(&game, "n0") && !present(&game, "n1") && !present(&game, "n3"));
        let again = save(&mut game, "again");
        assert_eq!(again.objects, saved.objects);
        assert_eq!(again.destroyed, saved.destroyed);
        assert_eq!(again.layers, saved.layers);
        turn(&mut game, On);
        assert!(present(&game, "n1") && !present(&game, "n2") && present(&game, "n3"));
        assert_eq!(coins(&game, "n1"), 50);
    }
}

/// Written, left for elsewhere, saved there and loaded: it is there in the
/// running game and in the loaded one.
#[test]
fn a_value_written_before_its_cell_was_left_is_saved() {
    let project = streaming_project();
    let mut game = play(project.path());
    {
        let mut store = game.scene_store.write();
        let changed = vaults(&store.world, "n0")[0].0;
        let mut vault = store.world.get_mut::<VaultComponent>(changed).unwrap();
        vault.coins = 50;
    }
    // Ticks that bring nothing in or out read the write too.
    game.tick_once();
    go_to(&mut game, 900.0);
    assert!(!present(&game, "n1"));
    let saved = save(&mut game, "away");
    assert_eq!(ids(saved.objects.keys()), ["n0"]);
    go_to(&mut game, 0.0);
    assert!(present(&game, "n1"));
    assert_eq!(coins(&game, "n0"), 50);
    assert_eq!(save(&mut game, "back").objects, saved.objects);
    drop(game);

    let game = load(project.path(), "away");
    assert_eq!(coins(&game, "n0"), 50);
}

/// What a script's variable refers to does not leave under it, although nothing
/// changed it, and leaves once the variable is something else.
#[test]
fn what_a_script_refers_to_does_not_leave() {
    let project = streaming_project();
    let dt = std::time::Duration::from_secs(1);
    let mut game = TickLoop::new(TickMode::Fixed { dt }, 0);
    game.set_blocking_level_loads(true);
    game.enable_scripting(project.path());
    game.request_level("test.level");
    game.process_level_requests().unwrap();
    game.tick_once();
    game.tick_once();
    let friend = entity(&game.scene_store.read().world, "n1");
    set_variable(&game, "hero", HERO, "friend", Value::Entity(friend));
    for _ in 0..12 {
        go_to(&mut game, 900.0);
    }
    assert!(!present(&game, "n0") && !present(&game, "n2"));
    assert!(present(&game, "n1"));
    assert!(game.scene_store.read().world.is_alive(friend));
    let away = save(&mut game, "away");
    assert_eq!(ids(&away.destroyed), [""; 0]);

    let nothing = Value::Entity(Entity::DANGLING);
    set_variable(&game, "hero", HERO, "friend", nothing);
    for _ in 0..6 {
        go_to(&mut game, 900.0);
    }
    assert!(!present(&game, "n1"));
    let left = save(&mut game, "left");
    assert_eq!(ids(&left.destroyed), [""; 0], "it only left");
    go_to(&mut game, 0.0);
    assert!(present(&game, "n1"));
}

#[test]
fn a_streamed_game_goes_on_where_it_was_saved() {
    let project = streaming_project();
    let mut game = play(project.path());
    despawn(&game, "n1");
    go_to(&mut game, 900.0);
    despawn(&game, "n95");
    let friend = {
        let mut store = game.scene_store.write();
        let world = &mut store.world;
        let changed = vaults(world, "n90")[0].0;
        world.get_mut::<VaultComponent>(changed).unwrap().coins = 50;
        // Under an object that streams.
        let (hero, seat) = (entity(world, "hero"), entity(world, "n92"));
        world.reparent(hero, Some(seat)).unwrap();
        entity(world, "n93")
    };
    set_variable(&game, "hero", HERO, "friend", Value::Entity(friend));
    let saved = save(&mut game, "far");
    drop(game);

    let mut game = load(project.path(), "far");
    assert!(present(&game, "n94"), "around where it was saved");
    assert!(!present(&game, "n0"), "not around where the level starts");
    assert!(!present(&game, "n95"));
    assert_eq!(coins(&game, "n90"), 50);

    // Nothing the save spoke of is lost while the player is elsewhere, and
    // what was destroyed there does not come back.
    go_to(&mut game, 0.0);
    assert!(present(&game, "n0") && !present(&game, "n1"));
    assert!(!present(&game, "n94") && !present(&game, "n90"));
    {
        let store = game.scene_store.read();
        let world = &store.world;
        let friend = Value::Entity(entity(world, "n93"));
        assert_eq!(
            world.parent_of(entity(world, "hero")),
            world.entity_for("n92")
        );
        assert_eq!(variable(&game, "hero", HERO, "friend"), friend);
    }

    let again = save(&mut game, "again");
    assert_eq!(again.destroyed, saved.destroyed);
    assert_eq!(again.objects, saved.objects);

    go_to(&mut game, 900.0);
    assert!(present(&game, "n94") && !present(&game, "n95"));
    assert_eq!(coins(&game, "n90"), 50);
}

/// What play changed far from where the game goes on is in the world only for
/// the save to be put back. It leaves then, and is as it was for who goes there
/// and for the next save.
#[test]
fn what_a_loaded_game_had_changed_leaves_too() {
    let project = streaming_project();
    let mut game = play(project.path());
    put_coins(&game, "n1", 50);
    {
        let store = game.scene_store.read();
        move_to(&store.world, "n2", [20.0, 1.0, 0.0]);
    }
    go_to(&mut game, 900.0);
    let saved = save(&mut game, "far");
    assert_eq!(ids(saved.objects.keys()), ["n1", "n2"]);
    drop(game);

    // Twice: from a save of a game that never went there itself, too.
    for slot in ["far", "again"] {
        let mut game = load_with_seconds(project.path(), slot);
        for _ in 0..7 {
            go_to(&mut game, 900.0);
        }
        assert!(!present(&game, "n1") && !present(&game, "n2"));
        assert_eq!(save(&mut game, "again").objects, saved.objects);
        go_to(&mut game, 0.0);
        assert_eq!(coins(&game, "n1"), 50);
        let store = game.scene_store.read();
        let moved = entity(&store.world, "n2");
        let position = store.world.get::<Transform>(moved).unwrap().load().position;
        assert_eq!(position, [20.0, 1.0, 0.0]);
    }
}

/// [`load`], and each tick is a second.
pub(super) fn load_with_seconds(root: &Path, slot: &str) -> TickLoop {
    let dt = std::time::Duration::from_secs(1);
    let mut game = TickLoop::new(TickMode::Fixed { dt }, 0);
    game.set_blocking_level_loads(true);
    game.enable_scripting(root);
    game.load_game(slot);
    game.process_level_requests().unwrap();
    game.tick_once();
    game
}

/// A save is of the level, not of how it was loaded: one made with streaming
/// off loads with it on.
#[test]
fn a_save_of_the_whole_level_loads_into_a_streaming_one() {
    let project = streaming_project();
    let file = project.path().join("test.level");
    let streaming = std::fs::read_to_string(&file).unwrap();
    let whole = streaming.replace("\"level_streaming\":true", "\"level_streaming\":false");
    assert_ne!(streaming, whole);
    std::fs::write(&file, whole).unwrap();
    let mut game = play(project.path());
    assert!(present(&game, "n0") && present(&game, "n90"));
    despawn(&game, "n90");
    {
        let store = game.scene_store.read();
        move_to(&store.world, "n80", [800.0, 5.0, 0.0]);
    }
    save(&mut game, "whole");
    drop(game);

    std::fs::write(&file, streaming).unwrap();
    let mut game = load(project.path(), "whole");
    assert!(!present(&game, "n85"), "it streams");
    go_to(&mut game, 900.0);
    assert!(present(&game, "n85") && !present(&game, "n90"));
    let store = game.scene_store.read();
    let moved = entity(&store.world, "n80");
    let position = store.world.get::<Transform>(moved).unwrap().load().position;
    assert_eq!(position, [800.0, 5.0, 0.0]);
}

/// So many objects arrive and leave at once that the journal of ids runs over:
/// slower, and the same answer.
#[test]
fn a_journal_that_ran_over_tells_arrived_from_destroyed() {
    let mut world = World::new();
    let spawn = |world: &mut World, id: String| {
        let object = world.spawn();
        world.insert(object, StableId(id));
        object
    };
    let leaves = spawn(&mut world, "leaves".into());
    let destroyed = spawn(&mut world, "destroyed".into());
    let mut tracker = ChangeTracker::open(&world, &|_| true);
    world.despawn(destroyed);
    let made = spawn(&mut world, "made".into());
    tracker.follow(&world);

    let mut journal = world.open_change_cursor::<StableId>();
    world.despawn(leaves);
    let arrived: Vec<Entity> = (0..70_000)
        .map(|n| spawn(&mut world, format!("arrived{n}")))
        .collect();
    let read = world.read_changes(&mut journal, &mut Vec::new());
    assert!(matches!(read, pulsar_scenedb::ChangeRead::Overflowed));
    tracker.follow_streaming(&world, &|_| true, &|id| id == "leaves", &|_| false);

    assert!(!tracker.level.contains_key(&leaves));
    assert_eq!(
        tracker.level.get(&destroyed).map(String::as_str),
        Some("destroyed")
    );
    assert!(arrived
        .iter()
        .all(|object| tracker.level.contains_key(object)));
    assert!(!tracker.level.contains_key(&made));
    tracker.follow(&world);
    assert_eq!(tracker.appeared, [made].into());
}
