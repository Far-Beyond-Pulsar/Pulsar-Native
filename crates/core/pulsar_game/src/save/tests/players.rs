//! Players on other machines: each finds what is theirs when they come back,
//! in the same run and in a loaded one, and nothing is there twice.

use std::collections::{BTreeMap, BTreeSet};

use pulsar_class::replication::{has_returned, owner_of, set_identity, PlayerId};
use pulsar_script_vm::{Host, NativeFn};
use pulsar_traits::builtin::{
    PLAYER_CHARACTER_ROLE, PLAYER_CHARACTER_TRAIT_ID, PLAYER_CONTROLLER_ROLE,
};

use super::left::{enter, world_of, write_other_level};
use super::*;

pub(super) const FIGHTER: &str = "Fighter-guid";
const SLOT: &str = "11111111-1111-4111-8111-111111111111";

/// A character with a vault: `begin_play` sets `hits = 100` and spawns a
/// `Hero` with a vault of its own; `end_play` tells the test.
fn fighter() -> Module {
    let mut m = role_module("Fighter", &hero_hooks());
    let constant = m.constants.len() as u32;
    m.constants.extend([
        Constant::Int(100),
        Constant::Str("Blade".into()),
        Constant::Float(0.0),
        Constant::Str("fighter:end".into()),
    ]);
    m.imports.push(import(
        "world::spawn",
        vec![Type::Str, Type::Float, Type::Float, Type::Float],
        Type::Entity,
    ));
    m.variables = ["hits", "friend"]
        .into_iter()
        .zip([Type::Int, Type::Entity])
        .map(|(name, ty)| Variable {
            name: name.into(),
            ty,
            default: None,
            id: None,
        })
        .collect();
    let load = |dst, index| Instr::Const {
        dst,
        index: constant + index,
    };
    m.functions.push(function(
        "begin_play",
        vec![],
        vec![Type::Int, Type::Str, Type::Float, Type::Entity],
        vec![
            load(0, 0),
            Instr::StoreVar { var: 0, src: 0 },
            load(1, 1),
            load(2, 2),
            Instr::CallNative {
                import: 1,
                args: vec![1, 2, 2, 2],
                dst: Some(3),
            },
            Instr::Return { value: None },
        ],
    ));
    m.functions.push(function(
        "end_play",
        vec![],
        vec![Type::Str],
        vec![
            load(0, 3),
            Instr::CallNative {
                import: 0,
                args: vec![0],
                dst: None,
            },
            Instr::Return { value: None },
        ],
    ));
    m
}

pub(super) fn project() -> Project {
    let dir = Project::over(role_project());
    let root = dir.path();
    let slot = |coins: i32| {
        json!({ "components": [{ "slot_id": SLOT, "class_name": "VaultComponent", "enabled": true,
                "data": { "coins": coins, "label": "slot" } }] })
    };
    let hooks = hero_hooks();
    write_role_class(root, "Fighter", &[PLAYER_CHARACTER_TRAIT_ID], &hooks);
    write_class(root, "Fighter", FIGHTER, Some(fighter()), Some(slot(10)));
    write_class(
        root,
        "Blade",
        "Blade-guid",
        Some(role_module("Blade", &[])),
        Some(slot(1)),
    );
    pulsar_traits::TraitIndex::rebuild(root).unwrap();
    let class = |name: &str| format!("src/classes/{name}/graph_save.json");
    let object = |id: &str, parent: Option<&str>| {
        json!({ "id": id, "name": id, "object_type": "Empty", "parent": parent,
                "visible": true, "locked": false, "props": {},
                "transform": { "position": [1.0, 2.0, 3.0], "rotation": [0.0, 0.0, 0.0],
                               "scale": [1.0, 1.0, 1.0] } })
    };
    std::fs::write(
        root.join("test.level"),
        json!({
            "version": "2.1",
            "objects": [object("crate", None), object("lid", Some("crate"))],
            "components": { "crate": [vault(1, None)] },
            "world_settings": {
                "game_mode_blueprint": class("Mode"),
                "game_state_blueprint": class("State"),
                "player_controller_blueprint": class("Pad"),
                "player_character_blueprint": class("Fighter"),
            },
        })
        .to_string(),
    )
    .unwrap();
    write_other_level(root);
    dir
}

/// A game that is a server; with `slot`, that saved game.
pub(super) fn serve(root: &Path, slot: Option<&str>) -> TickLoop {
    let mut game = new_game(root);
    install_log(&mut game.scripts.as_ref().unwrap().lock().unwrap());
    begin(&mut game, slot);
    game
}

pub(super) fn begin(game: &mut TickLoop, slot: Option<&str>) {
    match slot {
        Some(slot) => game.load_game(slot),
        None => game.request_level("test.level"),
    }
    game.process_level_requests().unwrap();
    ticks(game);
}

pub(super) fn ticks(game: &mut TickLoop) {
    for _ in 0..4 {
        game.tick_once();
    }
}

/// These play now, each by number and by who they are.
pub(super) fn seat(game: &mut TickLoop, players: &[(PlayerId, &str)]) {
    let mut store = game.scene_store.write();
    for (player, identity) in players {
        set_identity(&mut store.world, *player, Some((*identity).to_owned()));
    }
    drop(store);
    let players: BTreeSet<PlayerId> = players.iter().map(|(player, _)| *player).collect();
    let driver = game.scripts.as_ref().unwrap();
    driver.lock().unwrap().seat_players(&players);
    ticks(game);
}

/// The StableIds of a player's character and controller.
pub(super) fn roles_of(game: &TickLoop, player: PlayerId) -> [String; 2] {
    let driver = game.scripts.as_ref().unwrap().lock().unwrap();
    let store = game.scene_store.read();
    [PLAYER_CHARACTER_ROLE, PLAYER_CONTROLLER_ROLE].map(|role| {
        let entity = driver.role_of(role, Some(player)).expect("they play");
        store.world.stable_id_of(entity).unwrap().to_owned()
    })
}

/// Everything that is `player`'s, by id.
pub(super) fn theirs(game: &TickLoop, player: PlayerId) -> BTreeMap<String, serde_json::Value> {
    let mut all = world_of(game);
    let store = game.scene_store.read();
    all.retain(|id, _| owner_of(&store.world, entity(&store.world, id)) == Some(player));
    all
}

pub(super) fn set_coins(game: &TickLoop, id: &str, coins: i32) {
    let mut store = game.scene_store.write();
    let instance = vaults(&store.world, id)[0].0;
    let mut vault = store.world.get_mut::<VaultComponent>(instance).unwrap();
    vault.coins = coins;
}

pub(super) fn put_under(game: &TickLoop, id: &str, parent: Option<&str>) {
    let mut store = game.scene_store.write();
    let world = &mut store.world;
    let (object, parent) = (entity(world, id), parent.map(|id| entity(world, id)));
    world.reparent(object, parent).unwrap();
}

/// `player` played: they walked, were hit, spent, and carry the crate of the
/// level. What is theirs.
pub(super) fn play_as(game: &TickLoop, player: PlayerId) -> BTreeMap<String, serde_json::Value> {
    let [hero, _] = roles_of(game, player);
    move_to(&game.scene_store.read().world, &hero, [30.0, 0.0, 40.0]);
    set_coins(game, &hero, 55);
    set_coins(game, "crate", 42);
    put_under(game, "crate", Some(&hero));
    set_variable(game, &hero, FIGHTER, "hits", Value::Int(12));
    let friend = entity(&game.scene_store.read().world, "crate");
    set_variable(game, &hero, FIGHTER, "friend", Value::Entity(friend));
    let all = theirs(game, player);
    // The character, the controller, the blade, the crate and its lid.
    assert_eq!(all.len(), 5, "{:?}", all.keys());
    all
}

/// `player` has what `before` says, and it works.
pub(super) fn assert_has(
    game: &TickLoop,
    player: PlayerId,
    before: &BTreeMap<String, serde_json::Value>,
    roles: &[String; 2],
) {
    assert_eq!(&theirs(game, player), before);
    assert_eq!(&roles_of(game, player), roles);
    let [hero, _] = roles;
    assert_eq!(variable(game, hero, FIGHTER, "hits"), Value::Int(12));
    let store = game.scene_store.read();
    let friend = Value::Entity(entity(&store.world, "crate"));
    assert_eq!(variable(game, hero, FIGHTER, "friend"), friend);
    let driver = game.scripts.as_ref().unwrap().lock().unwrap();
    let pawn = driver.pawn_of(player).expect("they control it");
    assert_eq!(store.world.stable_id_of(pawn), Some(hero.as_str()));
    // No id is there twice.
    let ids = store.world.query::<&StableId>().map(|(_, id)| &id.0);
    let ids: Vec<&String> = ids.collect();
    assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), ids.len());
}

#[test]
fn a_player_who_comes_back_finds_what_is_theirs() {
    let dir = project();
    let mut game = serve(dir.path(), None);
    seat(&mut game, &[(1, "ann")]);
    let before = play_as(&game, 1);
    let roles = roles_of(&game, 1);
    let host = theirs(&game, 0);

    seat(&mut game, &[]);
    let world = world_of(&game);
    assert!(before.keys().all(|id| !world.contains_key(id)));
    assert_eq!(theirs(&game, 0), host);

    // Someone else gets nothing of it, and she has another number.
    seat(&mut game, &[(2, "bob"), (3, "ann")]);
    assert_has(&game, 3, &before, &roles);
    assert_eq!(theirs(&game, 2).len(), 3);
    assert_ne!(roles_of(&game, 2), roles);
    let came_back = [0, 2, 3].map(|p| has_returned(&game.scene_store.read().world, p));
    assert_eq!(came_back, [false, false, true]);

    // What she puts down is the level's.
    put_under(&game, "crate", None);
    seat(&mut game, &[(2, "bob")]);
    assert_eq!(world_of(&game)["crate"]["components"][0][2]["coins"], 42);
    seat(&mut game, &[(2, "bob"), (4, "ann")]);
    assert_eq!(theirs(&game, 4).len(), 3);
    assert_eq!(world_of(&game)["crate"]["parent"], json!(null));
}

#[test]
fn a_saved_game_has_every_player() {
    let dir = project();
    let mut game = serve(dir.path(), None);
    seat(&mut game, &[(1, "ann"), (2, "bob")]);
    let before = play_as(&game, 1);
    let roles = roles_of(&game, 1);
    let bob = theirs(&game, 2);
    let host = theirs(&game, 0);
    let present = save(&mut game, "present");
    seat(&mut game, &[(2, "bob")]);
    let away = save(&mut game, "away");

    for (slot, saved) in [("present", &present), ("away", &away)] {
        assert_eq!(saved.players.len(), 2, "{slot}");
        assert_eq!(saved.players["ann"], present.players["ann"], "{slot}");
        assert!(saved.destroyed.contains("crate"), "{slot}");
        assert!(before.keys().all(|id| !saved.objects.contains_key(id)));

        let mut game = serve(dir.path(), Some(slot));
        assert_eq!(theirs(&game, 0), host);
        assert!(has_returned(&game.scene_store.read().world, 0));
        let world = world_of(&game);
        assert!(before
            .keys()
            .chain(bob.keys())
            .all(|id| !world.contains_key(id)));
        // Nobody new gets an id that is hers.
        seat(&mut game, &[(1, "eve")]);
        assert!(theirs(&game, 1).keys().all(|id| !before.contains_key(id)));
        // Those who are not back yet are in the next save too.
        let next = save(&mut game, "next");
        assert_eq!(next.players["ann"], present.players["ann"], "{slot}");
        assert_eq!(next.players.len(), 3);
        seat(&mut game, &[(1, "eve"), (2, "ann"), (3, "bob")]);
        assert_has(&game, 2, &before, &roles);
        assert_eq!(theirs(&game, 3), bob);

        // She puts the crate down: it is the level's, once, from then on.
        put_under(&game, "crate", None);
        save(&mut game, "down");
        let mut game = serve(dir.path(), Some("down"));
        assert_eq!(world_of(&game)["crate"]["components"][0][2]["coins"], 42);
        assert_eq!(world_of(&game)["lid"]["parent"], json!("crate"));
        let again = save(&mut game, "down");
        assert!(again.objects["crate"].spawned.is_some());
        // Whoever takes it has it, and the level does not.
        seat(&mut game, &[(1, "bob")]);
        put_under(&game, "crate", Some(&roles_of(&game, 1)[0]));
        let taken = save(&mut game, "taken");
        assert!(taken.destroyed.contains("crate"));
        assert!(taken.players["bob"].objects.contains_key("crate"));
        put_under(&game, "crate", None);
        let store = Arc::clone(&game.scene_store);
        let gone = entity(&store.read().world, "crate");
        store.write().world.despawn_tree(gone);
        save(&mut game, "down");
        let game = serve(dir.path(), Some("down"));
        assert!(!world_of(&game).contains_key("crate"), "gone for good");
    }
}

#[test]
fn a_player_who_is_coming_back_is_saved_as_they_left() {
    let dir = project();
    let mut game = serve(dir.path(), None);
    seat(&mut game, &[(1, "ann")]);
    play_as(&game, 1);
    let first = save(&mut game, "s");
    seat(&mut game, &[]);
    // A save in every tick of her coming back, and one after she left in the
    // middle of it.
    for ticks in 0..4 {
        let mut store = game.scene_store.write();
        set_identity(&mut store.world, 2, Some("ann".into()));
        drop(store);
        let seat = |game: &TickLoop, players: &BTreeSet<PlayerId>| {
            let driver = game.scripts.as_ref().unwrap();
            driver.lock().unwrap().seat_players(players);
        };
        seat(&game, &BTreeSet::from([2]));
        for _ in 0..ticks {
            game.tick_once();
        }
        assert_eq!(save(&mut game, "s").players, first.players, "tick {ticks}");
        seat(&game, &BTreeSet::new());
        assert_eq!(save(&mut game, "s").players, first.players, "tick {ticks}");
    }
}

#[test]
fn a_level_keeps_the_players_who_left_it() {
    let dir = project();
    let mut game = serve(dir.path(), None);
    seat(&mut game, &[(1, "ann")]);
    let before = play_as(&game, 1);
    let roles = roles_of(&game, 1);
    seat(&mut game, &[]);
    enter(&mut game, "other.level");
    enter(&mut game, "test.level");
    ticks(&mut game);
    assert!(!world_of(&game).contains_key("crate"));
    seat(&mut game, &[(1, "ann")]);
    assert_has(&game, 1, &before, &roles);
}

#[test]
fn what_stays_behind_is_not_in_the_record() {
    let dir = project();
    // Her character drops the crate as she lets go of it, or as it ends.
    for moment in ["hero:unpossessed", "fighter:end"] {
        let mut game = new_game(dir.path());
        {
            let mut driver = game.scripts.as_ref().unwrap().lock().unwrap();
            let native = NativeFn::builder("test::event").params(["name"]);
            driver.runtime_mut().register_native(native.build(
                move |host: &mut Host<'_>, name: String| {
                    if name == moment {
                        let object = entity(host.world(), "crate");
                        let world = host.world_mut().unwrap();
                        world.reparent(object, None).unwrap();
                    }
                },
            ));
        }
        begin(&mut game, None);
        seat(&mut game, &[(1, "ann")]);
        play_as(&game, 1);
        seat(&mut game, &[]);
        assert_eq!(world_of(&game)["crate"]["parent"], json!(null), "{moment}");
        seat(&mut game, &[(1, "ann")]);
        assert_eq!(theirs(&game, 1).len(), 3, "{moment}");
        assert_eq!(world_of(&game)["crate"]["parent"], json!(null), "{moment}");
    }
}
