//! The levels the player left earlier: going back finds them as they were, in
//! the same run and in a loaded one.

use super::streaming::{coins, go_to, present, streaming_project};
use super::*;

/// Another level, with one object.
pub(super) fn write_other_level(root: &Path) {
    let box_ = json!({
        "id": "box", "name": "Box", "object_type": "Empty", "parent": null,
        "visible": true, "locked": false, "props": {},
        "transform": { "position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0],
                       "scale": [1.0, 1.0, 1.0] }
    });
    std::fs::write(
        root.join("other.level"),
        json!({ "version": "2.1", "objects": [box_], "components": { "box": [vault(1, None)] } })
            .to_string(),
    )
    .unwrap();
}

/// Load `level` as a script does, and play its first tick.
pub(super) fn enter(game: &mut TickLoop, level: &str) {
    game.request_level(level);
    game.process_level_requests().unwrap();
    game.tick_once();
}

pub(super) fn world_of(game: &TickLoop) -> std::collections::BTreeMap<String, serde_json::Value> {
    describe(&game.scene_store.read().world)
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

/// What `change_everything` did is there again, and only that.
fn assert_as_left(game: &TickLoop, left: &std::collections::BTreeMap<String, serde_json::Value>) {
    let now = world_of(game);
    for (id, object) in left {
        if id != "scenery" {
            assert_eq!(now.get(id), Some(object), "{id}");
        }
    }
    assert_eq!(now["scenery"]["position"], json!([1.0, 2.0, 3.0]));
    assert_eq!(now.len(), left.len(), "nothing else is there");
    assert_eq!(variable(game, "hero", HERO, "hits"), Value::Int(12));
    let spawned = entity(&game.scene_store.read().world, "Hero_rt1");
    assert_eq!(
        variable(game, "hero", HERO, "friend"),
        Value::Entity(spawned)
    );
}

#[test]
fn a_level_is_as_the_player_left_it() {
    let dir = project();
    write_other_level(dir.path());
    let mut game = play(dir.path());
    let heard = Arc::new(std::sync::Mutex::new(0));
    let count = Arc::clone(&heard);
    let _loaded = game.events.bus().subscribe(move |_: &GameLoaded| {
        *count.lock().unwrap() += 1;
    });
    change_everything(&game);
    let left = world_of(&game);

    enter(&mut game, "other.level");
    assert_eq!(world_of(&game).len(), 1, "the other level is alone");
    set_coins(&game, "box", 9);
    // As a game writes a path, and the level's name for itself.
    enter(&mut game, "./test.level");
    assert_as_left(&game, &left);
    assert_eq!(*heard.lock().unwrap(), 0, "it is no saved game");

    // It can be left again, and so can the other one.
    set_coins(&game, "crate", 43);
    enter(&mut game, "other.level");
    assert_eq!(coins(&game, "box"), 9);
    enter(&mut game, "test.level");
    assert_eq!(coins(&game, "crate"), 43);
}

#[test]
fn a_save_holds_the_levels_left_before_it() {
    let dir = project();
    write_other_level(dir.path());
    let mut game = play(dir.path());
    change_everything(&game);
    let left = world_of(&game);
    enter(&mut game, "other.level");
    set_coins(&game, "box", 9);
    let saved = save(&mut game, "s");
    assert_eq!(saved.level, "other.level");
    assert_eq!(saved.left.len(), 1);
    assert_eq!(saved.left[0].level, "test.level");
    assert!(saved.left[0].viewed_from.is_empty() && saved.left[0].left.is_empty());
    assert!(!saved.scripts.contains_key("hero"), "of its own level only");

    // In another run, which has left a level of its own.
    let mut again = play(dir.path());
    enter(&mut again, "other.level");
    again.load_game("s");
    again.process_level_requests().unwrap();
    again.tick_once();
    assert_eq!(coins(&again, "box"), 9);
    let resaved = save(&mut again, "s2");
    assert_eq!(resaved.left, saved.left);
    enter(&mut again, "test.level");
    assert_as_left(&again, &left);

    // The level that is played is not among the ones left.
    let back = save(&mut again, "s3");
    assert_eq!(back.left.len(), 1);
    assert_eq!(back.left[0].level, "other.level");
}

/// Off the tick: the level comes back however soon it is asked for again, and
/// a save made right after leaving has it.
#[test]
fn leaving_and_going_back_across_ticks() {
    let dir = project();
    write_other_level(dir.path());
    let mut game = play(dir.path());
    change_everything(&game);
    let left = world_of(&game);
    game.set_blocking_level_loads(false);
    let go = |game: &mut TickLoop, level: &str| {
        game.request_level(level);
        let mut ticks = 0;
        while game.level_load_pending() {
            game.tick_once();
            std::thread::sleep(std::time::Duration::from_millis(1));
            ticks += 1;
            assert!(ticks < 10_000, "the load ends");
        }
    };
    go(&mut game, "other.level");
    game.save_game("s");
    go(&mut game, "test.level");
    game.tick_once();
    assert_as_left(&game, &left);
    let store = game.save_store().unwrap();
    game.end_session();
    assert_eq!(store.read("s").unwrap().1.left.len(), 1);
}

#[test]
fn a_level_starts_over_when_it_is_loaded_again_or_forgotten() {
    let dir = project();
    write_other_level(dir.path());
    let mut game = play(dir.path());
    let is_new = |game: &TickLoop| coins(game, "crate") == 1 && present(game, "gone");

    // Loaded while it is played: a restart.
    change_everything(&game);
    enter(&mut game, "test.level");
    assert!(is_new(&game));
    enter(&mut game, "other.level");
    enter(&mut game, "test.level");
    assert!(is_new(&game), "as the restarted one was left");

    // Forgotten by name.
    set_coins(&game, "crate", 5);
    enter(&mut game, "other.level");
    set_coins(&game, "box", 9);
    game.forget_level("test.level");
    enter(&mut game, "test.level");
    assert!(is_new(&game));

    // All of them, the one being played too.
    set_coins(&game, "crate", 5);
    game.forget_levels();
    enter(&mut game, "other.level");
    assert_eq!(coins(&game, "box"), 1);
    enter(&mut game, "test.level");
    assert!(is_new(&game));
    // Which holds for that time only.
    set_coins(&game, "crate", 5);
    enter(&mut game, "other.level");
    enter(&mut game, "test.level");
    assert_eq!(coins(&game, "crate"), 5);
}

/// The level's file went bad while it was played: what changed cannot be told,
/// and the level is new when the file is good again.
#[test]
fn a_level_that_cannot_be_compared_starts_over() {
    let dir = project();
    write_other_level(dir.path());
    let mut game = play(dir.path());
    set_coins(&game, "crate", 5);
    let file = dir.path().join("test.level");
    let good = std::fs::read(&file).unwrap();
    std::fs::write(&file, "{").unwrap();
    enter(&mut game, "other.level");
    std::fs::write(&file, good).unwrap();
    assert!(save(&mut game, "s").left.is_empty());
    enter(&mut game, "test.level");
    assert_eq!(coins(&game, "crate"), 1);
}

#[test]
fn a_streaming_level_is_entered_where_it_starts() {
    let dir = streaming_project();
    write_other_level(dir.path());
    let mut game = play(dir.path());
    go_to(&mut game, 900.0);
    set_coins(&game, "n90", 50);
    enter(&mut game, "other.level");
    enter(&mut game, "test.level");
    assert!(present(&game, "n0"), "around where the level starts");
    assert!(!present(&game, "n89"), "not around where it was left");
    assert_eq!(coins(&game, "n90"), 50, "what changed is there");
}

/// `module` with a `begin_play` that spawns a `Plain`.
fn spawning(mut module: Module) -> Module {
    let mut spawner = spawner_module();
    let (constants, imports) = (module.constants.len() as u32, module.imports.len() as u32);
    let mut begin = spawner.functions.remove(0);
    for instr in &mut begin.code {
        match instr {
            Instr::Const { index, .. } => *index += constants,
            Instr::CallNative { import, .. } => *import += imports,
            _ => {}
        }
    }
    module.constants.push(Constant::Str("Plain".into()));
    module.constants.extend(spawner.constants.drain(1..));
    module.imports.append(&mut spawner.imports);
    module.variables = spawner.variables;
    module.functions.push(begin);
    module
}

/// The controller and the character go with the player, with what is theirs;
/// the game mode is the level's.
#[test]
fn the_player_enters_a_level_new_and_its_game_mode_goes_on() {
    let dir = Project::over(role_project());
    for class in ["Pad", "Mode"] {
        let hooks: &[Hook<'_>] = match class {
            "Pad" => &[("on_possess", int(), "pad:possess")],
            _ => &[("on_game_start", vec![], "mode:start")],
        };
        write_class(
            dir.path(),
            class,
            &format!("{class}-guid"),
            Some(spawning(role_module(class, hooks))),
            None,
        );
    }
    let level = level(
        dir.path(),
        &[
            ("key", None, None),
            ("gem", None, None),
            ("door", None, None),
        ],
    );
    let mut json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&level).unwrap()).unwrap();
    let class = |name: &str| format!("src/classes/{name}/graph_save.json");
    json["world_settings"] = json!({
        "game_mode_blueprint": class("Mode"),
        "player_controller_blueprint": class("Pad"),
        "player_character_blueprint": class("Hero"),
    });
    std::fs::write(&level, json.to_string()).unwrap();
    write_other_level(dir.path());

    let mut game = TickLoop::new(TickMode::default(), 0);
    game.set_blocking_level_loads(true);
    let log = install_log(&mut game.enable_scripting(dir.path()).lock().unwrap());
    enter(&mut game, "test.level");
    game.tick_once();
    let pawn = |game: &TickLoop| {
        let driver = game.scripts.as_ref().unwrap().lock().unwrap();
        driver.possessed_pawn().expect("the player has a pawn")
    };
    let plain = |game: &TickLoop| -> Vec<String> {
        let mut ids: Vec<String> = world_of(game)
            .into_keys()
            .filter(|id| id.starts_with("Plain"))
            .collect();
        ids.sort();
        ids
    };
    assert_eq!(plain(&game).len(), 2, "the mode's and the controller's");
    let mode = role_entities(&game)[0].1;
    let mode = game
        .scene_store
        .read()
        .world
        .stable_id_of(mode)
        .unwrap()
        .to_owned();
    let Value::Entity(modes) = variable(&game, &mode, "Mode-guid", "spawned") else {
        panic!("the mode spawned");
    };
    {
        let mut store = game.scene_store.write();
        let world = &mut store.world;
        let (hero, key) = (pawn(&game), entity(world, "key"));
        world.reparent(key, Some(hero)).unwrap();
        move_to(world, "door", [0.0, 3.0, 0.0]);
        let id = world.stable_id_of(hero).unwrap().to_owned();
        move_to(world, &id, [50.0, 0.0, 0.0]);
        let id = world.stable_id_of(modes).unwrap().to_owned();
        move_to(world, &id, [8.0, 0.0, 0.0]);
    }

    enter(&mut game, "other.level");
    let saved = save(&mut game, "s");
    let left = &saved.left[0];
    let roles: Vec<_> = left
        .objects
        .values()
        .filter_map(|object| object.spawned.as_ref()?.role.as_deref())
        .collect();
    assert_eq!(roles, ["pulsar.game_mode"]);
    assert_eq!(left.destroyed.iter().collect::<Vec<_>>(), ["key"]);

    log.lock().unwrap().clear();
    enter(&mut game, "test.level");
    game.tick_once();
    let store = game.scene_store.read();
    let position = |object| {
        store
            .world
            .get::<Transform>(object)
            .unwrap()
            .load()
            .position
    };
    assert_eq!(position(pawn(&game))[0], 0.0, "at the start");
    assert_eq!(position(entity(&store.world, "door"))[1], 3.0);
    assert!(!present(&game, "key"), "the player took it");
    assert!(present(&game, "gem"));
    assert_eq!(role_entities(&game).len(), 3);
    assert_eq!(plain(&game).len(), 2, "one of each, not one more");
    let Value::Entity(modes) = variable(&game, &mode, "Mode-guid", "spawned") else {
        panic!("the mode has its object");
    };
    assert_eq!(position(modes)[0], 8.0, "where it was left");
    assert_eq!(
        names(&log).iter().filter(|n| *n == "pad:possess").count(),
        1
    );
}

#[test]
fn the_checkpoint_and_the_match_come_back_with_their_level() {
    use crate::save::format::RulesState;

    let project = project();
    let root = project.path();
    write_other_level(root);
    let rules = RulesState {
        checkpoint: Some([4.0, 5.0, 6.0]),
        // No game mode in this level, so there is no match clock.
        match_seconds: None,
        won: Some(true),
        phase: None,
        phase_seconds: None,
        own_checkpoint: Some([7.0, 8.0, 9.0]),
    };
    let held = |game: &TickLoop| {
        let store = game.scene_store.read();
        let driver = game.scripts.as_ref().unwrap().lock().unwrap();
        driver.rules_state(&store.world)
    };

    let mut game = play(root);
    {
        let mut store = game.scene_store.write();
        let mut driver = game.scripts.as_ref().unwrap().lock().unwrap();
        driver.restore_rules(&mut store.world, &rules);
    }
    let saved = save(&mut game, "rules");
    assert_eq!(saved.rules, Some(rules.clone()));
    assert_eq!(held(&load(root, "rules")), Some(rules.clone()));

    // Another level has its own; going back finds this one's again.
    enter(&mut game, "other.level");
    assert_eq!(held(&game), None);
    enter(&mut game, "test.level");
    assert_eq!(held(&game), Some(rules));
}
