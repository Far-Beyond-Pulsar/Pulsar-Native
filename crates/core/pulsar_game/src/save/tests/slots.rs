//! The slots of a player: what the nodes do, in which order, and what is left
//! when the game is killed or the disk is full.

use std::io::{BufRead as _, BufReader};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_backend::scene::lock::SceneLockExt as _;

use super::super::format::SaveData;
use super::*;
use crate::save::{SaveStore, SlotInfo};
use crate::scripts::ScriptTag;

const KEEPER: &str = "aaaaaaaa-0000-4000-8000-00000000000b";

/// `keep(slot)`, `back(slot)` and `erase(slot)`, as three nodes in a graph.
fn keeper_module() -> Module {
    let mut m = Module::new("Keeper");
    let nodes = [
        ("keep", "save::save"),
        ("back", "save::load"),
        ("erase", "save::delete"),
    ];
    for (index, (name, native)) in nodes.into_iter().enumerate() {
        m.imports.push(import(native, vec![Type::Str], Type::Unit));
        m.functions.push(function(
            name,
            vec![Type::Str],
            vec![],
            vec![
                Instr::CallNative {
                    import: index as u32,
                    args: vec![0],
                    dst: None,
                },
                Instr::Return { value: None },
            ],
        ));
    }
    m
}

fn call(game: &TickLoop, function: &str, slot: &str) {
    let mut store = game.scene_store.write_traced();
    let keeper = entity(&store.world, "keeper");
    let mut driver = game.scripts.as_ref().unwrap().lock().unwrap();
    driver.call_now(&mut store.world, keeper, function, &[Value::from(slot)]);
}

fn coins(game: &TickLoop) -> i32 {
    vaults(&game.scene_store.read_traced().world, "chest")[0]
        .1
        .coins
}

fn set_coins(game: &TickLoop, coins: i32) {
    let world = &mut game.scene_store.write_traced().world;
    let vault = vaults(world, "chest")[0].0;
    world.get_mut::<VaultComponent>(vault).unwrap().coins = coins;
}

/// The project, with a `Keeper` and a chest of one coin in its level.
fn with_keeper() -> Project {
    let dir = project();
    write_class(dir.path(), "Keeper", KEEPER, Some(keeper_module()), None);
    let object = |id: &str| json!({ "id": id, "name": id, "object_type": "Empty" });
    let level = json!({
        "version": "2.1",
        "objects": [object("keeper"), object("chest")],
        "components": { "keeper": [placed(KEEPER, "Keeper")], "chest": [vault(1, None)] },
    });
    std::fs::write(dir.path().join("test.level"), level.to_string()).unwrap();
    dir
}

#[test]
fn the_nodes_save_overwrite_load_and_delete() {
    let dir = with_keeper();
    let mut game = play(dir.path());
    let slots = |game: &TickLoop| game.save_store().unwrap().slots().len();
    set_coins(&game, 5);
    call(&game, "keep", "one");
    game.tick_once();
    assert_eq!(slots(&game), 1);
    set_coins(&game, 6);
    call(&game, "keep", "one");
    game.tick_once();
    assert_eq!(slots(&game), 1, "the same slot");

    set_coins(&game, 7);
    call(&game, "back", "one");
    game.tick_once();
    game.process_level_requests().unwrap();
    game.tick_once();
    assert_eq!(coins(&game), 6, "the newer save");

    call(&game, "erase", "one");
    game.tick_once();
    assert_eq!(slots(&game), 0, "with the save before it");
    call(&game, "back", "one");
    game.tick_once();
    assert_eq!(coins(&game), 6, "nothing to load, and the game goes on");
}

/// Saves of one slot that are asked for while another is being written come out
/// in the order asked, the last one on top.
#[test]
fn saves_of_one_slot_are_written_in_order() {
    let dir = with_keeper();
    let mut game = play(dir.path());
    game.set_blocking_level_loads(false);
    let heard = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&heard);
    let _saved = game.events.bus().subscribe(move |e: &GameSaved| {
        assert_eq!(e.error, "");
        log.lock().unwrap().push(e.slot.clone());
    });
    let slots = ["auto", "quick", "auto", "auto"];
    for (number, slot) in slots.into_iter().enumerate() {
        set_coins(&game, 10 + number as i32);
        game.save_game(slot);
        game.tick_once();
    }
    let started = std::time::Instant::now();
    while heard.lock().unwrap().len() < slots.len() {
        assert!(started.elapsed().as_secs() < 30, "the saves never came");
        std::thread::sleep(Duration::from_millis(1));
        game.tick_once();
    }
    assert_eq!(*heard.lock().unwrap(), slots);
    drop(game);
    assert_eq!(coins(&load(dir.path(), "auto")), 13);
    assert_eq!(coins(&load(dir.path(), "quick")), 11);
}

/// What stays from level to level (here an actor of the game's code) may have
/// an id that an earlier run gave to an object of the save.
#[test]
fn a_save_loads_beside_an_object_that_has_an_id_of_it() {
    let dir = project();
    let mut game = play(dir.path());
    let own = |game: &TickLoop| {
        let store = game.scene_store.read_traced();
        let ids = store.world.query::<&engine_backend::scene::StableId>();
        let mut ids: Vec<String> = ids.map(|(_, id)| id.0.clone()).collect();
        ids.sort();
        ids
    };
    let saved = own(&game);
    let spawned = saved.iter().find(|id| id.starts_with("Hero_rt")).unwrap();
    save(&mut game, "one");
    drop(game);

    let mut game = new_game(dir.path());
    let actor = {
        let world = &mut game.scene_store.write_traced().world;
        let spec = engine_backend::scene::SpawnObject::new("Actor").with_id(spawned);
        let actor = world.spawn_object(spec).unwrap();
        let type_path = "game::Actor".into();
        world.insert(actor, ScriptTag { type_path });
        actor
    };
    game.load_game("one");
    game.process_level_requests().unwrap();
    let store = game.scene_store.read_traced();
    assert!(store.world.is_alive(actor), "it stays");
    assert_ne!(store.world.stable_id_of(actor), Some(spawned.as_str()));
    assert_ne!(entity(&store.world, spawned), actor);
    drop(store);
    assert_eq!(own(&game).len(), saved.len() + 1);
}

/// The same of a component of what stays. What is under it stays under it.
#[test]
fn a_save_loads_beside_a_component_that_has_an_id_of_it() {
    use engine_backend::scene::attachments::{self, NewInstance};
    let dir = project();
    let mut game = play(dir.path());
    save(&mut game, "one");
    drop(game);

    let mut game = new_game(dir.path());
    let id = "00000000000000000000000000000007".parse().unwrap();
    let (component, under) = {
        let world = &mut game.scene_store.write_traced().world;
        let actor = world
            .spawn_object(engine_backend::scene::SpawnObject::new("Actor"))
            .unwrap();
        let type_path = "game::Actor".into();
        world.insert(actor, ScriptTag { type_path });
        let mut spec = NewInstance::new("Of the game");
        spec.id = id;
        let component = attachments::spawn_instance(world, actor, spec).unwrap();
        let mut spec = NewInstance::new("Under it");
        spec.parent = Some(id);
        let under = attachments::spawn_instance(world, actor, spec).unwrap();
        (component, under)
    };
    game.load_game("one");
    game.process_level_requests().unwrap();
    let store = game.scene_store.read_traced();
    let world = &store.world;
    let now = attachments::meta(world, component).expect("it stays").id;
    assert_ne!(now, id);
    assert_eq!(attachments::meta(world, under).unwrap().parent, Some(now));
    let holder = attachments::instance_by_id(world, id).unwrap();
    assert_eq!(
        attachments::owner_of(world, holder),
        Some(entity(world, "crate"))
    );
}

/// What cannot be put into a world is found before the level being played ends.
#[test]
fn a_level_with_one_id_twice_leaves_the_game_as_it_is() {
    let dir = project();
    let mut game = play(dir.path());
    let before = {
        let world = &game.scene_store.read_traced().world;
        (entity(world, "crate"), describe(world))
    };
    let level = std::fs::read_to_string(dir.path().join("test.level")).unwrap();
    // The components of `gone` and of `untouched`.
    let twice = level.replace(&format!("{:032x}", 10), &format!("{:032x}", 8));
    assert_ne!(twice, level);
    std::fs::write(dir.path().join("twice.level"), twice).unwrap();
    game.request_level("twice.level");
    let error = game.process_level_requests().unwrap_err();
    assert!(error.contains("untouched"), "{error}");
    assert_eq!(game.current_level(), Some("test.level"));
    let world = &game.scene_store.read_traced().world;
    assert_eq!((entity(world, "crate"), describe(world)), before);
}

const WHERE: &str = "PULSAR_TEST_SLOTS";
const SAYS: &str = "slot: ";

/// A save that says how often it was written, too large for one write.
fn numbered(number: u64) -> (SlotInfo, SaveData) {
    let info = SlotInfo {
        slot: "s".into(),
        saved_at: number,
        ..SlotInfo::default()
    };
    // Nothing that zstd makes small.
    let mut random = super::killed::Random(number + 1);
    let gone = (0..20_000).map(|_| format!("{number} {}", random.below(u64::MAX)));
    let data = SaveData {
        level: "a.level".into(),
        destroyed: gone.collect(),
        ..SaveData::default()
    };
    (info, data)
}

/// Not a test: the game the tests below kill or give no room.
#[test]
#[ignore = "started by the tests that need it"]
fn the_game_that_saves() {
    let Ok(place) = std::env::var(WHERE) else {
        return;
    };
    let store = SaveStore::at(place);
    let first = store.info("s").map_or(0, |info| info.saved_at) + 1;
    for number in first.. {
        let (info, data) = numbered(number);
        match store.write(&info, &data) {
            Ok(()) => println!("{SAYS}{number}"),
            Err(error) => {
                println!("{SAYS}failed {error}");
                return;
            }
        }
    }
}

fn saving_game(place: &std::path::Path, mut command: Command) -> std::process::Child {
    command
        .args(["save::tests::slots::the_game_that_saves", "--exact"])
        .args(["--ignored", "--nocapture"])
        .env(WHERE, place)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

#[test]
fn a_game_that_is_killed_as_it_saves_leaves_a_save_that_loads() {
    let dir = tempfile::tempdir().unwrap();
    let store = SaveStore::at(dir.path());
    let mut written = 0;
    for kill in 0..12 {
        let mut game = saving_game(dir.path(), Command::new(std::env::current_exe().unwrap()));
        let lines = BufReader::new(game.stdout.take().unwrap()).lines();
        let numbers = lines.map_while(Result::ok).filter_map(|line| {
            let (_, number) = line.split_once(SAYS)?;
            number.parse::<u64>().ok()
        });
        let (said, hears) = std::sync::mpsc::channel();
        let listener = std::thread::spawn(move || {
            numbers.fold(0, |_, number| {
                let _ = said.send(());
                number
            })
        });
        hears.recv_timeout(Duration::from_secs(60)).unwrap();
        // At another place of the write each time.
        std::thread::sleep(Duration::from_micros(kill * 1700));
        game.kill().unwrap();
        game.wait().unwrap();
        written = listener.join().unwrap().max(written);

        let (info, data) = store.read("s").unwrap();
        assert!(info.saved_at >= written, "{} {written}", info.saved_at);
        assert_eq!(data, numbered(info.saved_at).1);
    }
}

/// Runs what it is given with a limit on the size of a file.
#[cfg(unix)]
const LITTLE_ROOM: &str = r#"
    trap '' XFSZ
    ulimit -f 64
    if [ -n "$LIBRARIES" ]; then
        export DYLD_FALLBACK_LIBRARY_PATH="$LIBRARIES"
    fi
    exec "$0" "$@"
"#;

/// A disk without room for the new save: the shell's limit on the size of a
/// file stands for it.
#[cfg(unix)]
#[test]
fn a_full_disk_leaves_the_save_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = SaveStore::at(dir.path());
    let (info, data) = numbered(1);
    store.write(&info, &data).unwrap();
    // Twice: what the first failure left must not be lost to the second.
    for _ in 0..2 {
        let mut shell = Command::new("sh");
        shell.args(["-c", LITTLE_ROOM]);
        shell.arg(std::env::current_exe().unwrap());
        // A shell on macOS begins without this, and the game would not find
        // its libraries.
        let libraries = std::env::var_os("DYLD_FALLBACK_LIBRARY_PATH");
        shell.env("LIBRARIES", libraries.unwrap_or_default());
        let output = saving_game(dir.path(), shell).wait_with_output().unwrap();
        let output = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(output.contains(&format!("{SAYS}failed")), "{output}");
        assert_eq!(store.read("s").unwrap().1, data);
        assert_eq!(store.slots().len(), 1);
    }
    let files = std::fs::read_dir(dir.path()).unwrap();
    let whole = data_length(&store);
    for file in files {
        let length = file.unwrap().metadata().unwrap().len();
        assert_eq!(length, whole, "no half file is left");
    }
    let (info, data) = numbered(2);
    store.write(&info, &data).unwrap();
    assert_eq!(store.read("s").unwrap().1, data, "there is room again");
}

/// A folder that this player may not write to.
#[cfg(unix)]
#[test]
fn a_folder_that_refuses_the_save_keeps_the_one_before_it() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let store = SaveStore::at(dir.path());
    let (info, data) = numbered(1);
    store.write(&info, &data).unwrap();
    let allow = |mode| {
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode)).unwrap();
    };
    allow(0o555);
    if std::fs::write(dir.path().join("probe"), []).is_ok() {
        eprintln!("skipped: this user may write anywhere");
        return;
    }
    let (newer, later) = numbered(2);
    for _ in 0..2 {
        let error = store.write(&newer, &later).unwrap_err().to_string();
        assert!(
            error.to_lowercase().contains("permission denied"),
            "{error}"
        );
        assert_eq!(store.read("s").unwrap().1, data);
        assert_eq!(store.slots().len(), 1);
    }
    allow(0o755);
    store.write(&newer, &later).unwrap();
    assert_eq!(store.read("s").unwrap().1, later, "it may write again");
}

#[cfg(unix)]
fn data_length(store: &SaveStore) -> u64 {
    let of = |name: &str| std::fs::metadata(store.dir().join(name)).map(|it| it.len());
    of("s.save").or_else(|_| of("s.save.old")).unwrap()
}

/// Hears every `GameSaved` of `game`: its slot, and the coins the slot has then.
fn saves_heard(game: &mut TickLoop) -> (Arc<Mutex<Vec<(String, i64)>>>, impl Sized) {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let (log, store) = (Arc::clone(&heard), game.save_store().unwrap());
    let listens = game.events.bus().subscribe(move |e: &GameSaved| {
        assert_eq!(e.error, "", "{}", e.slot);
        let save = store.read(&e.slot).unwrap().1;
        let coins = &save.objects["chest"].components[0].fields["coins"];
        let coins = coins.as_i64().unwrap();
        log.lock().unwrap().push((e.slot.clone(), coins));
    });
    (heard, listens)
}

/// One autosave for each stretch of play, which a save of the game's own starts
/// over; none without a level, and none once it is stopped.
#[test]
fn the_game_saves_by_itself_as_often_as_it_is_told() {
    let dir = with_keeper();
    let mut game = play(dir.path());
    let (heard, _listens) = saves_heard(&mut game);
    let tick = Duration::from_millis(16);
    game.autosave("auto", tick * 4 - tick / 2);
    for number in 1..=14 {
        set_coins(&game, 100 + number);
        if number == 6 {
            game.save_game("hand");
        }
        game.tick_by(tick);
    }
    let said = |slot: &str, coins| (slot.to_owned(), coins);
    let expected = [
        said("auto", 104),
        said("hand", 106),
        said("auto", 110),
        said("auto", 114),
    ];
    assert_eq!(*heard.lock().unwrap(), expected);

    game.autosave("auto", Duration::ZERO);
    for _ in 0..10 {
        game.tick_by(tick);
    }
    assert_eq!(heard.lock().unwrap().len(), expected.len());
    drop(game);

    let mut game = new_game(dir.path());
    game.autosave("early", tick);
    for _ in 0..5 {
        game.tick_by(tick);
    }
    assert!(game.save_store().unwrap().info("early").is_err());
}

/// Autosaves and the player's own saves of the same slot, all written in the
/// background: they are done in the order they were asked, so what is in the slot
/// never gets older, and the last one stays.
#[test]
fn autosaves_and_saves_by_hand_are_done_in_the_order_asked() {
    let dir = with_keeper();
    let mut game = play(dir.path());
    game.set_blocking_level_loads(false);
    let (heard, _listens) = saves_heard(&mut game);
    game.autosave("s", Duration::from_nanos(1));
    let mut random = super::killed::Random(77);
    let (mut coins, mut by_hand) = (10, Vec::new());
    let started = std::time::Instant::now();
    while heard.lock().unwrap().len() < 60 {
        assert!(started.elapsed().as_secs() < 60, "the saves never came");
        coins += 1;
        set_coins(&game, coins);
        // Several in one tick, too.
        for _ in 0..random.below(12).saturating_sub(9) {
            game.save_game("s");
            by_hand.push(i64::from(coins));
        }
        game.tick_once();
        std::thread::sleep(Duration::from_micros(random.below(1500)));
    }
    game.autosave("s", Duration::ZERO);
    coins += 1;
    set_coins(&game, coins);
    game.save_game("s");
    game.tick_once();
    // The end of the session waits for the saves that are left.
    game.end_session();
    drop(game);

    let heard: Vec<i64> = heard
        .lock()
        .unwrap()
        .iter()
        .map(|(_, coins)| *coins)
        .collect();
    assert!(heard.is_sorted(), "{heard:?}");
    assert!(by_hand.len() > 5, "both kinds were there: {by_hand:?}");
    assert!(
        heard.len()
            > by_hand
                .iter()
                .filter(|it| **it <= heard[heard.len() - 1])
                .count()
    );
    assert_eq!(
        self::coins(&load(dir.path(), "s")),
        coins,
        "the last one stays"
    );
}

/// A report says what a save consists of, and what is missing in it.
#[test]
fn a_report_names_the_parts_of_a_save_and_what_is_not_in_it() {
    let dir = project();
    let mut game = play(dir.path());
    game.collect_script_problems(true);
    change_everything(&game);
    move_to(
        &game.scene_store.read_traced().world,
        "crate",
        [f64::NAN, 0.0, 0.0],
    );
    let data = save(&mut game, "s");
    let store = game.save_store().unwrap();
    let report = store.report("s").unwrap();

    assert_eq!(report.info, store.info("s").unwrap());
    let file = std::fs::metadata(store.dir().join("s.save")).unwrap().len();
    assert_eq!(report.file_bytes, file);
    let json = serde_json::to_vec(&data).unwrap().len() as u64;
    assert_eq!(report.data_bytes, json);
    assert_eq!(report.destroyed, data.destroyed.len());
    let of = |shares: &[crate::save::Share]| -> (usize, u64) {
        let bytes: Vec<u64> = shares.iter().map(|share| share.bytes).collect();
        assert!(bytes.is_sorted_by(|a, b| a >= b), "{shares:?}");
        let count = shares.iter().map(|share| share.count).sum();
        (count, bytes.iter().sum())
    };
    let records = data.objects.len() + data.scripts.len();
    let (families, regions) = (of(&report.families), of(&report.regions));
    assert_eq!(families, regions, "each record is in one of each");
    assert_eq!(families.0, records);
    assert!(families.1 <= json);
    let classes: Vec<&str> = report
        .components
        .iter()
        .map(|it| it.name.as_str())
        .collect();
    assert!(classes.contains(&"VaultComponent"), "{classes:?}");

    let missing = "object crate, its transform: it is not a number";
    assert_eq!(report.not_saved, [missing]);
    let problems = game.take_script_problems();
    let warned = problems.iter().filter(|it| it.message.contains(missing));
    assert_eq!(warned.count(), 1, "{problems:?}");
    let text = report.to_string();
    for part in ["test.level", "VaultComponent", missing] {
        assert!(text.contains(part), "{text}");
    }
    assert!(store.report("nothing").is_err());
}

/// The rest of a save is put back when a record of it does not fit, and the
/// game says which one.
#[test]
fn a_record_that_does_not_fit_is_named_and_the_rest_comes_back() {
    let dir = with_keeper();
    let mut game = play(dir.path());
    set_coins(&game, 5);
    move_to(
        &game.scene_store.read_traced().world,
        "chest",
        [7.0, 0.0, 0.0],
    );
    let mut data = save(&mut game, "s");
    let store = game.save_store().unwrap();
    let info = store.info("s").unwrap();
    drop(game);
    let chest = data.objects.get_mut("chest").unwrap();
    chest.components[0].fields["coins"] = json!("many");
    store.write(&info, &data).unwrap();

    let mut game = new_game(dir.path());
    game.collect_script_problems(true);
    game.load_game("s");
    game.process_level_requests().unwrap();
    game.tick_once();
    assert_eq!(coins(&game), 1, "as the level has it");
    {
        let world = &game.scene_store.read_traced().world;
        let place = world
            .get::<Transform>(entity(world, "chest"))
            .unwrap()
            .load();
        assert_eq!(place.position, [7.0, 0.0, 0.0]);
    }
    let problems = game.take_script_problems();
    let named = problems
        .iter()
        .filter(|it| it.message.contains("object chest, its VaultComponent"));
    assert_eq!(named.count(), 1, "{problems:?}");
}
