//! A server that keeps its world: it goes on where the last one was, however
//! that one ended.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use engine_backend::scene::level_streaming::layers;
use pulsar_world_store::{Batch, Store, StoreError, Visit};

use super::left::{enter, world_of};
use super::players::{
    assert_has, begin, play_as, project, put_under, roles_of, seat, set_coins, theirs, ticks,
    FIGHTER,
};
use super::streaming::{coins, despawn, go_to, present, streaming_project};
use super::*;

const LONG: Duration = Duration::from_secs(3600);

/// A store in memory, which outlives the server and can be made to fail.
#[derive(Clone, Default)]
pub(super) struct Shelf(Arc<Mutex<Books>>);

#[derive(Default)]
pub(super) struct Books {
    pub values: BTreeMap<String, Vec<u8>>,
    /// How many values each commit wrote.
    pub commits: Vec<usize>,
    pub reads: usize,
    /// What the next commits answer instead.
    pub fails: Vec<StoreError>,
}

impl Shelf {
    pub(super) fn books(&self) -> MutexGuard<'_, Books> {
        self.0.lock().unwrap()
    }
}

impl Store for Shelf {
    fn place(&self) -> &str {
        "memory"
    }

    fn get(&mut self, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        let mut books = self.books();
        books.reads += 1;
        Ok(books.values.get(key).cloned())
    }

    fn scan(&mut self, prefix: &str, visit: &mut Visit) -> Result<(), StoreError> {
        for (key, value) in &self.books().values {
            if key.starts_with(prefix) {
                visit(key, value.clone());
            }
        }
        Ok(())
    }

    fn commit(&mut self, batch: &Batch) -> Result<(), StoreError> {
        let mut books = self.books();
        if let Some(error) = books.fails.pop() {
            return Err(error);
        }
        for prefix in &batch.clear {
            books.values.retain(|key, _| !key.starts_with(prefix));
        }
        for (key, value) in &batch.values {
            match value {
                Some(value) => books.values.insert(key.clone(), value.clone()),
                None => books.values.remove(key),
            };
        }
        books.commits.push(batch.values.len());
        Ok(())
    }
}

/// A server that keeps its world on `shelf`, in the world it finds there or a
/// new one.
pub(super) fn serve(root: &Path, shelf: &Shelf) -> TickLoop {
    serve_in(root, Box::new(shelf.clone()), LONG)
}

pub(super) fn serve_in(root: &Path, store: Box<dyn Store>, every: Duration) -> TickLoop {
    let mut game = new_game(root);
    install_log(&mut game.scripts.as_ref().unwrap().lock().unwrap());
    if game.keep_world_in(store, every).unwrap() {
        assert!(game.request_kept_world());
        game.process_level_requests().unwrap();
        ticks(&mut game);
    } else {
        begin(&mut game, None);
    }
    game
}

/// Tick until `done`.
#[track_caller]
pub(super) fn until(game: &mut TickLoop, done: impl Fn(&TickLoop) -> bool) {
    let give_up = Instant::now() + Duration::from_secs(20);
    while !done(game) {
        assert!(Instant::now() < give_up, "it never happened");
        game.tick_once();
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[track_caller]
pub(super) fn keep(game: &mut TickLoop) {
    game.save_game("now");
    until(game, TickLoop::is_kept);
}

/// [`seat`], and wait for what is theirs.
#[track_caller]
pub(super) fn come(game: &mut TickLoop, players: &[(i64, &str)]) {
    seat(game, players);
    let here = players.iter().map(|(player, _)| *player);
    let here: Vec<_> = here.collect();
    until(game, |game| {
        let driver = game.scripts.as_ref().unwrap().lock().unwrap();
        here.iter()
            .all(|player| driver.character_of(*player).is_some())
    });
    ticks(game);
}

#[test]
fn a_server_goes_on_where_the_last_one_was() {
    let dir = project();
    let shelf = Shelf::default();
    let mut game = serve(dir.path(), &shelf);
    come(&mut game, &[(1, "ann"), (2, "bob")]);
    let ann = play_as(&game, 1);
    let roles = roles_of(&game, 1);
    let bob = theirs(&game, 2);
    let host = theirs(&game, 0);
    keep(&mut game);
    // What happens from here on is lost.
    let [hero, _] = &roles;
    set_coins(&game, hero, 1);
    drop(game);

    let mut game = serve(dir.path(), &shelf);
    assert_eq!(theirs(&game, 0), host);
    let world = world_of(&game);
    let theirs_too = ann.keys().chain(bob.keys());
    assert!(theirs_too.clone().all(|id| !world.contains_key(id)));
    // Nobody new gets an id of theirs.
    come(&mut game, &[(1, "eve")]);
    assert!(theirs_too
        .clone()
        .all(|id| !world_of(&game).contains_key(id)));
    come(&mut game, &[(1, "eve"), (2, "ann"), (3, "bob")]);
    assert_has(&game, 2, &ann, &roles);
    assert_eq!(theirs(&game, 3), bob);

    // She puts the crate down and leaves, and the server is told to stop.
    put_under(&game, "crate", None);
    come(&mut game, &[]);
    game.end_session();
    drop(game);
    let mut game = serve(dir.path(), &shelf);
    assert_eq!(world_of(&game)["crate"]["components"][0][2]["coins"], 42);
    come(&mut game, &[(1, "ann")]);
    assert_eq!(theirs(&game, 1).len(), 3);
    let store = Arc::clone(&game.scene_store);
    let gone = entity(&store.read().world, "crate");
    store.write().world.despawn_tree(gone);
    keep(&mut game);
    drop(game);
    let game = serve(dir.path(), &shelf);
    assert!(!world_of(&game).contains_key("crate"), "gone for good");
}

/// A layer that is off is off in the next server's world too, and what play
/// changed in it is there when it is turned on.
#[test]
fn a_layer_that_is_off_is_kept_with_what_play_changed_in_it() {
    let dir = streaming_project();
    let file = dir.path().join("test.level");
    let text = std::fs::read_to_string(&file).unwrap();
    let mut level: serde_json::Value = serde_json::from_str(&text).unwrap();
    for n in 1..=3 {
        level["objects"][n]["props"] = json!({ "layer": "quest" });
    }
    std::fs::write(&file, level.to_string()).unwrap();
    let turn = |game: &mut TickLoop, on: bool| {
        assert!(layers::set_on(&game.scene_store.read().world, "quest", on));
        ticks(game);
    };
    let shelf = Shelf::default();
    let mut game = serve(dir.path(), &shelf);
    set_coins(&game, "n1", 50);
    despawn(&game, "n2");
    keep(&mut game);
    drop(game);

    // Nothing was said of a layer: they are as the level has them.
    let mut game = serve(dir.path(), &shelf);
    assert!(present(&game, "n3"));
    assert_eq!(coins(&game, "n1"), 50);
    turn(&mut game, false);
    assert!(!present(&game, "n1") && !present(&game, "n3"));
    keep(&mut game);
    drop(game);

    // The second one writes what it was given, and never had it in its world.
    for _ in 0..2 {
        let mut game = serve(dir.path(), &shelf);
        assert!(present(&game, "n0"));
        assert!(!present(&game, "n1") && !present(&game, "n3"));
        keep(&mut game);
    }
    let mut game = serve(dir.path(), &shelf);
    turn(&mut game, true);
    assert!(present(&game, "n3") && !present(&game, "n2"));
    assert_eq!(coins(&game, "n1"), 50);
    keep(&mut game);
    drop(game);
    let game = serve(dir.path(), &shelf);
    assert!(present(&game, "n1"), "it is on again");
}

/// Nobody is near what play changed: it leaves a kept world too, is written down
/// as it was then, and is there for who comes back, on this server and the next.
#[test]
fn what_play_changed_leaves_a_kept_world_and_comes_back() {
    let dir = streaming_project();
    let shelf = Shelf::default();
    let mut game = serve(dir.path(), &shelf);
    set_coins(&game, "n1", 50);
    despawn(&game, "n2");
    ticks(&mut game);
    go_to(&mut game, 900.0);
    assert!(!present(&game, "n1") && !present(&game, "n3"));
    keep(&mut game);
    set_coins(&game, "n90", 60);
    ticks(&mut game);
    keep(&mut game);
    go_to(&mut game, 0.0);
    assert_eq!(coins(&game, "n1"), 50);
    assert!(present(&game, "n3") && !present(&game, "n2") && !present(&game, "n90"));
    // It changes again after it came back.
    set_coins(&game, "n1", 70);
    ticks(&mut game);
    go_to(&mut game, 900.0);
    keep(&mut game);
    drop(game);

    // The second one had it only to put it back.
    for _ in 0..2 {
        let mut game = serve(dir.path(), &shelf);
        go_to(&mut game, 900.0);
        assert_eq!(coins(&game, "n90"), 60);
        keep(&mut game);
        go_to(&mut game, 0.0);
        assert_eq!(coins(&game, "n1"), 70);
        assert!(!present(&game, "n2"));
        go_to(&mut game, 900.0);
        assert!(!present(&game, "n1"));
        keep(&mut game);
    }
}

/// What play changed in a layer goes from the store when the layer is unloaded.
#[test]
fn an_unloaded_layer_is_forgotten_by_a_kept_world() {
    let dir = project();
    let path = dir.path().join("test.level");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut level: serde_json::Value = serde_json::from_str(&text).unwrap();
    level["objects"][0]["props"]["layer"] = json!("quest");
    // An older one never streams.
    level["version"] = json!("2.3");
    std::fs::write(&path, level.to_string()).unwrap();
    split_into_regions(&path);
    let has_lid = |game: &TickLoop| present(game, "lid");
    let coins = |game: &TickLoop| coins(game, "crate");

    let shelf = Shelf::default();
    let mut game = serve(dir.path(), &shelf);
    assert!(has_lid(&game));
    set_coins(&game, "crate", 50);
    despawn(&game, "lid");
    ticks(&mut game);
    keep(&mut game);
    drop(game);

    let mut game = serve(dir.path(), &shelf);
    assert!(!has_lid(&game) && coins(&game) == 50);
    {
        let store = game.scene_store.read();
        assert!(layers::unload(&store.world, "quest"));
        assert!(layers::set_on(&store.world, "quest", true));
    }
    keep(&mut game);
    ticks(&mut game);
    assert!(has_lid(&game) && coins(&game) == 1);
    drop(game);
    let mut game = serve(dir.path(), &shelf);
    assert!(has_lid(&game) && coins(&game) == 1);

    // And it is kept again from then on.
    set_coins(&game, "crate", 60);
    ticks(&mut game);
    keep(&mut game);
    drop(game);
    assert_eq!(coins(&serve(dir.path(), &shelf)), 60);
}

#[test]
fn a_cut_writes_only_what_is_new() {
    let dir = project();
    let shelf = Shelf::default();
    let mut game = serve(dir.path(), &shelf);
    come(&mut game, &[(1, "ann")]);
    play_as(&game, 1);
    keep(&mut game);
    keep(&mut game);
    // Who plays which level, for how long.
    assert_eq!(shelf.books().commits.last(), Some(&1));
    set_coins(&game, "crate", 43);
    keep(&mut game);
    assert_eq!(shelf.books().commits.last(), Some(&2), "her record");
}

#[test]
fn players_who_are_away_are_in_the_store_and_not_in_memory() {
    let dir = project();
    let shelf = Shelf::default();
    let mut game = serve(dir.path(), &shelf);
    come(&mut game, &[(1, "ann")]);
    let ann = play_as(&game, 1);
    let roles = roles_of(&game, 1);
    // Back before the store has it, and after.
    for kept in [false, true] {
        come(&mut game, &[]);
        if kept {
            keep(&mut game);
        }
        let reads = shelf.books().reads;
        come(&mut game, &[(1, "ann")]);
        assert_has(&game, 1, &ann, &roles);
        assert_eq!(shelf.books().reads - reads, usize::from(kept));
        set_variable(&game, &roles[0], FIGHTER, "hits", Value::Int(12));
    }
    // One who left and is not cut yet is, when the server stops.
    come(&mut game, &[]);
    game.end_session();
    drop(game);
    let mut game = serve(dir.path(), &shelf);
    come(&mut game, &[(1, "ann")]);
    assert_has(&game, 1, &ann, &roles);
}

#[test]
fn the_levels_left_are_kept_too() {
    let dir = project();
    let file = |level: &str| dir.path().join(level);
    std::fs::copy(file("test.level"), file("second.level")).unwrap();
    let shelf = Shelf::default();
    let mut game = serve(dir.path(), &shelf);
    come(&mut game, &[(1, "ann"), (2, "bob")]);
    let ann = play_as(&game, 1);
    let roles = roles_of(&game, 1);
    keep(&mut game);
    come(&mut game, &[(2, "bob")]);
    // Nothing is written of a level that was left before the next one is there.
    enter(&mut game, "second.level");
    come(&mut game, &[(2, "bob")]);
    keep(&mut game);
    drop(game);

    let mut game = serve(dir.path(), &shelf);
    assert_eq!(game.current_level(), Some("second.level"));
    come(&mut game, &[(1, "ann")]);
    assert_eq!(theirs(&game, 1).len(), 3, "hers is in the first level");
    come(&mut game, &[]);
    enter(&mut game, "test.level");
    ticks(&mut game);
    assert!(!world_of(&game).contains_key("crate"));
    // He went to the other level, and left nothing here.
    let store = shelf.clone();
    let bobs = |level: u32| {
        store
            .books()
            .values
            .contains_key(&format!("player/{level}/bob"))
    };
    assert_eq!([bobs(1), bobs(2)], [false, true]);
    come(&mut game, &[(1, "ann")]);
    assert_has(&game, 1, &ann, &roles);

    // The level starts over: nobody finds anything of before.
    game.request_level("test.level");
    game.process_level_requests().unwrap();
    ticks(&mut game);
    assert_eq!(world_of(&game)["crate"]["components"][0][2]["coins"], 1);
    keep(&mut game);
    assert!(!shelf.books().values.keys().any(|key| key.contains("/1/")));
    game.forget_levels();
    enter(&mut game, "second.level");
    ticks(&mut game);
    keep(&mut game);
    drop(game);
    let mut game = serve(dir.path(), &shelf);
    enter(&mut game, "test.level");
    assert_eq!(world_of(&game)["crate"]["components"][0][2]["coins"], 1);
}

#[test]
fn a_save_is_answered_when_it_is_on_the_disk() {
    let dir = project();
    let shelf = Shelf::default();
    let mut game = serve(dir.path(), &shelf);
    let heard = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&heard);
    let _saved = game.events.bus().subscribe(move |e: &GameSaved| {
        log.lock()
            .unwrap()
            .push((e.slot.clone(), e.error.is_empty()));
    });
    let said = || std::mem::take(&mut *heard.lock().unwrap());
    let full = || StoreError::Failed("the disk is full".into());
    shelf.books().fails.push(full());
    set_coins(&game, "crate", 7);
    game.save_game("trade 1");
    until(&mut game, TickLoop::is_kept);
    ticks(&mut game);
    assert_eq!(said(), [("trade 1".to_owned(), false)]);
    assert!(shelf.books().values.is_empty());
    // It is tried again, and nothing is missing then.
    game.save_game("trade 2");
    until(&mut game, TickLoop::is_kept);
    ticks(&mut game);
    assert_eq!(said(), [("trade 2".to_owned(), true)]);
    let game = {
        drop(game);
        serve(dir.path(), &shelf)
    };
    assert_eq!(world_of(&game)["crate"]["components"][0][2]["coins"], 7);

    // Another server has it: this one stops.
    let mut game = serve(dir.path(), &shelf);
    shelf.books().fails.push(StoreError::Taken("memory".into()));
    let written = shelf.books().commits.len();
    game.save_game("trade 3");
    until(&mut game, |game| game.world_lost().is_some());
    game.end_session();
    assert_eq!(shelf.books().commits.len(), written);
}

#[test]
fn there_are_no_saved_games() {
    let dir = project();
    let mut game = serve(dir.path(), &Shelf::default());
    keep(&mut game);
    assert!(game.save_store().is_none());
    game.load_game("now");
    assert!(!game.level_load_pending());

    // The host's own is one all the same, and no answer of the store's.
    let elsewhere = tempfile::tempdir().unwrap();
    let store = || crate::save::SaveStore::at(elsewhere.path());
    let answer = game.save_game_in(store(), "host");
    game.tick_once();
    assert_eq!(answer.recv_timeout(Duration::from_secs(10)), Ok(Ok(())));
    assert!(store().info("host").is_ok());
}

#[test]
fn a_damaged_or_newer_world_is_left_as_it_is() {
    let dir = project();
    for value in [&b"\x00{\"format\":4}"[..], b"\x07", b"\x01\x05", b"\x00{"] {
        let shelf = Shelf::default();
        shelf.books().values.insert("session".into(), value.into());
        let mut game = new_game(dir.path());
        assert!(game.keep_world_in(Box::new(shelf.clone()), LONG).is_err());
    }
}

#[test]
fn a_world_is_kept_in_a_file() {
    let dir = project();
    let place = dir.path().join("world.db").display().to_string();
    let open = || pulsar_world_store::open(&place).unwrap();
    let mut game = serve_in(dir.path(), open(), LONG);
    come(&mut game, &[(1, "ann")]);
    let ann = play_as(&game, 1);
    let roles = roles_of(&game, 1);
    keep(&mut game);
    drop(game);
    let mut game = serve_in(dir.path(), open(), LONG);
    come(&mut game, &[(1, "ann")]);
    assert_has(&game, 1, &ann, &roles);
}

/// Not a check: what a cut costs the tick it is made in, and the thread that
/// writes it. In a release build:
/// `cargo test --release -p pulsar_game --lib what_a_cut_costs -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn what_a_cut_costs() {
    const PLAYERS: i64 = 1_000;
    const OBJECTS: usize = 20_000;
    let dir = project();
    let place = dir.path().join("world.db").display().to_string();
    let store = pulsar_world_store::open(&place).unwrap();
    let mut game = serve_in(dir.path(), store, LONG);
    let names: Vec<String> = (1..=PLAYERS).map(|n| format!("player {n}")).collect();
    let mut objects = Vec::new();
    {
        let mut store = game.scene_store.write();
        for n in 0..OBJECTS {
            let world = &mut store.world;
            let object = world
                .spawn_object(SpawnObject::new(format!("o{n}")))
                .unwrap();
            let vault = VaultComponent::default();
            let vault = pulsar_world_registry::attach_value(world, object, vault).unwrap();
            objects.push((object, vault));
        }
    }
    let ids: Vec<(i64, &str)> = (1..).zip(names.iter().map(String::as_str)).collect();
    come(&mut game, &ids);
    let heroes: Vec<String> = ids
        .iter()
        .map(|(n, _)| roles_of(&game, *n)[0].clone())
        .collect();
    let run = |game: &mut TickLoop, busy: usize, walking: usize| {
        let mut ticks = Vec::new();
        for tick in 0..60 {
            {
                let store = game.scene_store.read();
                for (object, vault) in &objects[..busy] {
                    let mut at = store.world.get::<Transform>(*object).unwrap().load();
                    at.position[1] = f64::from(tick);
                    hierarchy_transform::write_transforms(&store.world, &[(*object, at)]);
                    let _ = vault;
                }
                for hero in &heroes[..walking] {
                    move_to(&store.world, hero, [f64::from(tick), 0.0, 0.0]);
                }
            }
            let started = Instant::now();
            game.tick_once();
            ticks.push(started.elapsed());
        }
        ticks.sort();
        let started = Instant::now();
        game.save_game("now");
        game.tick_once();
        let cut = started.elapsed();
        let started = Instant::now();
        while !game.is_kept() {
            std::thread::sleep(Duration::from_millis(1));
            game.advance_keep();
        }
        println!(
            "{busy:>6} objects and {walking:>4} players move: a tick {:?}, with a cut {cut:?}; written after {:?}",
            ticks[ticks.len() / 2],
            started.elapsed(),
        );
    };
    println!("{PLAYERS} players, {OBJECTS} objects made in play");
    for (busy, walking) in [(OBJECTS, 1000), (0, 0), (0, 0), (100, 100), (2_000, 1000)] {
        run(&mut game, busy, walking);
    }
}
