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
        shell.args(["-c", "trap '' XFSZ; ulimit -f 64; exec \"$0\" \"$@\""]);
        shell.arg(std::env::current_exe().unwrap());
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
