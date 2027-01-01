//! What a component keeps that grows without end is saved apart from it: a cut
//! writes what is new of it, and all of it is there again.

use std::collections::BTreeMap;

use pulsar_world_store::StoreError;

use super::keep::{keep, serve, Shelf};
use super::left::enter;
use super::players::{begin, project, ticks};
use super::*;
use crate::logs::diary::{lines, write};
use crate::save::keep::{blocks, pack, unpack, Cut, Keeper};
use crate::save::store::SaveError;

/// So many lines are in one block.
const LINES: usize = pulsar_class::replication::MAX_PIECE / 8;

/// The crate has a diary with two lines that nobody is known to have written.
fn with_a_diary() -> Project {
    let dir = project();
    change_level(&dir, |level| {
        let diary = json!({ "class_name": "Diary", "enabled": true, "data": {
            "enabled": true, "pages": { "0": [[1, 900], [2, 901]] } } });
        level["components"]["crate"]
            .as_array_mut()
            .unwrap()
            .push(diary);
    });
    dir
}

fn change_level(dir: &Project, change: impl FnOnce(&mut serde_json::Value)) {
    let path = dir.path().join("test.level");
    let mut level = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    change(&mut level);
    std::fs::write(path, level.to_string()).unwrap();
}

type Values = BTreeMap<String, Vec<u8>>;

fn values(shelf: &Shelf) -> Values {
    shelf.books().values.clone()
}

fn blocks_of(values: &Values) -> Vec<String> {
    let blocks = values.keys().filter(|key| key.contains("/log/"));
    blocks.cloned().collect()
}

fn format_of(values: &Values) -> serde_json::Value {
    let session: serde_json::Value = unpack("session", &values["session"]).unwrap();
    session["format"].clone()
}

fn changed(before: &Values, after: &Values) -> Vec<String> {
    let new = after.iter().filter(|(key, v)| before.get(*key) != Some(v));
    new.map(|(key, _)| key.clone()).collect()
}

/// The crate's record in a store.
fn record_key(values: &Values) -> String {
    let mut keys = values.keys();
    keys.find(|key| key.ends_with("/object/crate"))
        .unwrap()
        .clone()
}

#[test]
fn a_cut_writes_one_block_however_long_the_log_is() {
    let dir = with_a_diary();
    let shelf = Shelf::default();
    let mut game = serve(dir.path(), &shelf);
    keep(&mut game);
    assert_eq!(format_of(&values(&shelf)), 2, "an older game reads it");
    write(&game, "crate", 7, 0..(LINES as u32 * 5 + 3));
    keep(&mut game);
    let before = values(&shelf);
    let blocks = blocks_of(&before);
    assert_eq!((blocks.len(), format_of(&before)), (6, 3.into()));

    for line in 0..3 {
        let before = values(&shelf);
        write(&game, "crate", 7, [line]);
        keep(&mut game);
        let after = values(&shelf);
        let record = record_key(&after);
        let open = blocks[5].clone();
        assert_eq!(changed(&before, &after), [open, record, "session".into()]);
        assert_eq!(blocks_of(&after), blocks);
    }

    // The same in another server, whose own lines have blocks of their own.
    let all = lines(&game, "crate");
    assert_eq!(all[..3], [900, 901, 0]);
    drop(game);
    let mut game = serve(dir.path(), &shelf);
    assert_eq!(lines(&game, "crate"), all);
    let before = values(&shelf);
    keep(&mut game);
    assert_eq!(changed(&before, &values(&shelf)), ["session"]);
    write(&game, "crate", 9, [5]);
    // One who wrote before may have written more elsewhere.
    write(&game, "crate", 7, [6]);
    keep(&mut game);
    assert_eq!(blocks_of(&values(&shelf)).len(), 8);
    let all = lines(&game, "crate");
    drop(game);
    assert_eq!(lines(&serve(dir.path(), &shelf), "crate"), all);
}

/// Every line is either in the record or in a block, and none in both.
#[test]
fn nothing_falls_between_the_record_and_the_blocks() {
    let dir = with_a_diary();
    let shelf = Shelf::default();
    let mut game = serve(dir.path(), &shelf);
    write(&game, "crate", 7, 0..10);
    // Not the level's: made in play, with lines of nobody too.
    write(&game, "lid", 0, [40, 41]);
    write(&game, "lid", 3, [42]);
    write(&game, "crate", 0, [902]);
    write(&game, "crate", 8, 10..12);
    keep(&mut game);
    let store = values(&shelf);
    let mut entries = Vec::new();
    for key in blocks_of(&store) {
        let bytes = crate::save::keep::plain_bytes(&key, &store[&key]);
        for piece in blocks::decode(&bytes).unwrap() {
            let words = piece.bytes.as_chunks::<4>().0;
            entries.extend(words.chunks(2).map(|line| u32::from_le_bytes(line[1])));
        }
    }
    entries.sort_unstable();
    let expected: Vec<u32> = (0..12).chain([42]).collect();
    assert_eq!(entries, expected);
    let inside = |object: &str| -> Vec<u64> {
        let key = record_key(&store).replace("/crate", &format!("/{object}"));
        let record: serde_json::Value = unpack(&key, &store[&key]).unwrap();
        let components = record["components"].as_array().unwrap();
        let diary = components.iter().find(|it| it["class"] == "Diary").unwrap();
        let pages = match object {
            "crate" => &diary["fields"]["pages"],
            _ => &diary["change"]["Added"]["pages"],
        };
        let pages = pages.as_object().unwrap();
        assert_eq!(pages.len(), 1, "nobody's");
        let lines = pages["0"].as_array().unwrap();
        lines.iter().map(|line| line[1].as_u64().unwrap()).collect()
    };
    assert_eq!(inside("crate"), [900, 901, 902]);
    assert_eq!(inside("lid"), [40, 41]);

    let all = ["crate", "lid"].map(|object| lines(&game, object));
    drop(game);
    let game = serve(dir.path(), &shelf);
    assert_eq!(["crate", "lid"].map(|object| lines(&game, object)), all);
}

/// `state` as games before the blocks wrote it: all lines with the diary.
fn as_before(state: &mut serde_json::Value, lines: std::ops::Range<u32>) {
    let components = state["components"].as_array_mut().unwrap();
    let diary = components.iter_mut().find(|it| it["class"] == "Diary");
    let diary = diary.unwrap().as_object_mut().unwrap();
    diary.remove("log");
    let page: Vec<_> = lines.map(|line| (line + 3, line)).collect();
    let pages = json!({ "0": [[1, 900], [2, 901]], "7": page });
    diary.insert("fields".into(), json!({ "pages": pages }));
}

#[test]
fn a_world_from_before_is_changed_in_one_cut() {
    const MANY: u32 = 20_000;
    let dir = with_a_diary();
    let shelf = Shelf::default();
    let mut game = serve(dir.path(), &shelf);
    write(&game, "crate", 7, 0..MANY);
    keep(&mut game);
    let all = lines(&game, "crate");
    drop(game);
    let now = values(&shelf);
    {
        let mut books = shelf.books();
        books.values.retain(|key, _| !key.contains("/log/"));
        let key = record_key(&now);
        let mut record = unpack(&key, &now[&key]).unwrap();
        as_before(&mut record, 0..MANY);
        books
            .values
            .insert(key, pack(serde_json::to_vec(&record).unwrap()));
        let mut session: serde_json::Value = unpack("session", &now["session"]).unwrap();
        session["format"] = 2.into();
        let session = pack(serde_json::to_vec(&session).unwrap());
        books.values.insert("session".into(), session);
    }
    let mut game = serve(dir.path(), &shelf);
    assert_eq!(lines(&game, "crate"), all);
    let commits = shelf.books().commits.len();
    // One that the store refuses leaves the world as it was.
    let old = values(&shelf);
    let refused = StoreError::Failed("full".into());
    shelf.books().fails.push(refused);
    game.save_game("now");
    super::keep::until(&mut game, |_| shelf.books().fails.is_empty());
    assert_eq!(values(&shelf), old);
    super::keep::until(&mut game, |_| shelf.books().commits.len() > commits);
    let after = values(&shelf);
    assert_eq!(blocks_of(&after), blocks_of(&now));
    assert_eq!(after[&record_key(&after)], now[&record_key(&now)]);
    assert_eq!(format_of(&after), 3);
    drop(game);
    assert_eq!(lines(&serve(dir.path(), &shelf), "crate"), all);
}

/// A world whose log is not what it was is left as it is, and the object is
/// named.
#[test]
fn a_damaged_log_stops_the_server_and_changes_nothing() {
    let dir = with_a_diary();
    let shelf = Shelf::default();
    let mut game = serve(dir.path(), &shelf);
    write(&game, "crate", 7, 0..(LINES as u32 + 5));
    keep(&mut game);
    drop(game);
    let whole = values(&shelf);
    let blocks = blocks_of(&whole);
    for block in &blocks {
        shelf.books().values.remove(block);
        let before = values(&shelf);
        let error = new_game(dir.path()).keep_world_in(
            Box::new(shelf.clone()),
            std::time::Duration::from_secs(3600),
        );
        let error = error.unwrap_err().to_string();
        assert!(error.contains("'crate'"), "{error}");
        assert_eq!(values(&shelf), before);
        shelf.books().values.clone_from(&whole);
    }

    // Every entry is there, and one says something else.
    let last = &blocks[1];
    let bytes = crate::save::keep::plain_bytes(last, &whole[last]);
    let mut pieces = blocks::decode(&bytes).unwrap();
    pieces[0].bytes[4] ^= 1;
    let other = pack(blocks::encode(&pieces).unwrap());
    shelf.books().values.insert(last.clone(), other);
    let open = |shelf: &Shelf| {
        let hour = std::time::Duration::from_secs(3600);
        let opened = new_game(dir.path()).keep_world_in(Box::new(shelf.clone()), hour);
        opened.map_err(|error| error.to_string())
    };
    let before = values(&shelf);
    let error = open(&shelf).unwrap_err();
    assert!(error.contains("'crate'"), "{error}");
    assert_eq!(values(&shelf), before);

    // The log is whole, and the rest of its component cannot be read.
    let key = record_key(&whole);
    let mut record: serde_json::Value = unpack(&key, &whole[&key]).unwrap();
    let components = record["components"].as_array_mut().unwrap();
    let diary = components.iter_mut().find(|it| it["class"] == "Diary");
    diary.unwrap()["fields"]["enabled"] = json!("perhaps");
    let mut other = whole.clone();
    other.insert(key, pack(serde_json::to_vec(&record).unwrap()));
    shelf.books().values = other;
    let before = values(&shelf);
    let mut game = serve(dir.path(), &shelf);
    let lost = game.world_lost().unwrap_or_default().to_owned();
    assert!(lost.contains("'crate'"), "{lost}");
    write(&game, "crate", 9, [1]);
    game.save_game("now");
    ticks(&mut game);
    game.end_session();
    assert_eq!(values(&shelf), before);
}

#[test]
fn the_blocks_go_with_their_object() {
    let dir = with_a_diary();
    let shelf = Shelf::default();
    let mut game = serve(dir.path(), &shelf);
    write(&game, "crate", 7, 0..10);
    write(&game, "lid", 7, 0..10);
    keep(&mut game);
    assert_eq!(blocks_of(&values(&shelf)).len(), 2);
    let despawn = |game: &TickLoop, id: &str| {
        let world = &mut game.scene_store.write().world;
        let object = entity(world, id);
        world.despawn_tree(object);
    };
    despawn(&game, "lid");
    keep(&mut game);
    assert_eq!(blocks_of(&values(&shelf)).len(), 1);
    despawn(&game, "crate");
    keep(&mut game);
    let store = values(&shelf);
    assert_eq!((blocks_of(&store).len(), format_of(&store)), (0, 2.into()));
}

fn version_of(game: &TickLoop, slot: &str) -> u32 {
    let file = game.save_store().unwrap().dir().join(slot);
    let bytes = std::fs::read(file.with_extension("save")).unwrap();
    u32::from_le_bytes(bytes[8..12].try_into().unwrap())
}

/// A saved game is one file with the blocks in it. Loading an earlier one
/// takes away what was written after it.
#[test]
fn a_saved_game_has_its_logs() {
    let dir = with_a_diary();
    let mut game = new_game(dir.path());
    begin(&mut game, None);
    save(&mut game, "none");
    assert_eq!(version_of(&game, "none"), 2, "an older game reads it");
    write(&game, "crate", 7, 0..200_000);
    let first = save(&mut game, "first");
    assert_eq!(version_of(&game, "first"), 3);
    let report = game.save_store().unwrap().report("first").unwrap();
    assert!(report.data_bytes > 200_000 * 8, "{report}");
    assert_eq!(report.components[0].name, "Diary", "{report}");
    assert!(report.components[0].bytes > 200_000 * 8, "{report}");
    let at_first = lines(&game, "crate");
    write(&game, "crate", 7, [1]);
    write(&game, "crate", 8, [2]);
    save(&mut game, "second");
    let at_second = lines(&game, "crate");
    for (slot, expected) in [("second", &at_second), ("first", &at_first)] {
        begin(&mut game, Some(slot));
        assert_eq!(lines(&game, "crate"), *expected, "{slot}");
        drop(std::mem::replace(&mut game, new_game(dir.path())));
        begin(&mut game, Some(slot));
        assert_eq!(lines(&game, "crate"), *expected, "{slot} in another run");
    }

    // As games before the blocks wrote it.
    let store = game.save_store().unwrap();
    let mut old = serde_json::to_value(&first).unwrap();
    as_before(&mut old["objects"]["crate"], 0..200_000);
    let old: SaveData = serde_json::from_value(old).unwrap();
    let mut info = store.info("first").unwrap();
    info.slot = "old".into();
    store.write(&info, &old).unwrap();
    assert_eq!(version_of(&game, "old"), 2);
    begin(&mut game, Some("old"));
    assert_eq!(lines(&game, "crate"), at_first);
    let new = save(&mut game, "new");
    assert_eq!(new.objects["crate"], first.objects["crate"]);

    // Every way of cutting it is noticed.
    let file = store.dir().join("first.save");
    let good = std::fs::read(&file).unwrap();
    for length in [good.len() - 1, good.len() / 2, 50] {
        std::fs::write(&file, &good[..length]).unwrap();
        assert!(matches!(store.read("first"), Err(SaveError::Damaged(_))));
    }
}

/// It is refused as any damaged save is: the game that runs goes on, the object
/// is named and the file stays as it is.
#[test]
fn a_saved_game_whose_log_is_another_is_not_loaded() {
    let dir = with_a_diary();
    let mut game = new_game(dir.path());
    begin(&mut game, None);
    write(&game, "crate", 7, 0..10);
    let mut data = save(&mut game, "good");
    let store = game.save_store().unwrap();
    // The entries were not written after this.
    let state = data.objects.get_mut("crate").unwrap();
    let diary = state.components.iter_mut().find(|it| it.log.is_some());
    diary.unwrap().fields["pages"]["0"][0][1] = 999.into();
    let mut info = store.info("good").unwrap();
    info.slot = "bad".into();
    store.write(&info, &data).unwrap();
    let file = store.dir().join("bad.save");
    let bytes = std::fs::read(&file).unwrap();

    write(&game, "crate", 7, [77]);
    let playing = lines(&game, "crate");
    let errors = Arc::new(std::sync::Mutex::new(Vec::new()));
    let heard = Arc::clone(&errors);
    let _loaded = game.events.bus().subscribe(move |e: &GameLoaded| {
        heard.lock().unwrap().push(e.error.clone());
    });
    game.load_game("bad");
    let _ = game.process_level_requests();
    ticks(&mut game);
    let errors = errors.lock().unwrap().clone();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("'crate'"), "{errors:?}");
    assert_eq!(lines(&game, "crate"), playing, "the game goes on");
    assert_eq!(std::fs::read(&file).unwrap(), bytes);

    // With a good one before it, that one is loaded, as for any damaged file.
    std::fs::copy(
        store.dir().join("good.save"),
        store.dir().join("bad.save.old"),
    )
    .unwrap();
    begin(&mut game, Some("bad"));
    assert_eq!(lines(&game, "crate").len(), 12);
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
}

/// Another field of the component cannot be read: the lines are there all the
/// same.
#[test]
fn a_log_does_not_go_with_a_field_that_cannot_be_read() {
    let dir = with_a_diary();
    let mut game = new_game(dir.path());
    begin(&mut game, None);
    write(&game, "crate", 7, 0..10);
    write(&game, "lid", 7, 0..10);
    let data = save(&mut game, "good");
    let all = lines(&game, "crate");
    let store = game.save_store().unwrap();
    let write_as = |slot: &str, data: &SaveData| {
        let mut info = store.info("good").unwrap();
        info.slot = slot.into();
        store.write(&info, data).unwrap();
    };
    let diary_of = |data: &mut SaveData, object: &str| {
        let state = data.objects.get_mut(object).unwrap();
        let at = state.components.iter().position(|it| it.log.is_some());
        (object.to_owned(), at.unwrap())
    };
    let mut odd = data.clone();
    let (object, at) = diary_of(&mut odd, "crate");
    let state = &mut odd.objects.get_mut(&object).unwrap().components[at];
    state.fields.insert("enabled".into(), json!("perhaps"));
    write_as("odd", &odd);
    let mut game = new_game(dir.path());
    begin(&mut game, Some("odd"));
    assert_eq!(lines(&game, "crate"), all);

    // Made in play: there is nothing to put them in, so nothing is loaded.
    let mut odd = data;
    let (object, at) = diary_of(&mut odd, "lid");
    let state = &mut odd.objects.get_mut(&object).unwrap().components[at];
    let Some(ComponentChange::Added(added)) = &mut state.change else {
        panic!("{state:?}");
    };
    added["enabled"] = json!("perhaps");
    write_as("none", &odd);
    let error = store.read("none").unwrap_err();
    assert!(matches!(error, SaveError::Damaged(_)), "{error}");
    assert!(error.to_string().contains("'lid'"), "{error}");
}

/// A newer version of the game has other lines in its level: the save has those
/// its entries were written after.
#[test]
fn a_newer_level_does_not_change_a_saved_log() {
    let dir = with_a_diary();
    let mut game = new_game(dir.path());
    begin(&mut game, None);
    write(&game, "crate", 7, 0..10);
    save(&mut game, "before");
    let all = lines(&game, "crate");
    change_level(&dir, |level| {
        level["components"]["crate"][1]["data"]["pages"]["0"] = json!([[1, 5], [9, 6]]);
    });
    let mut game = new_game(dir.path());
    begin(&mut game, Some("before"));
    assert_eq!(lines(&game, "crate"), all);
}

/// A level that was left has its lines, also through a saved game.
#[test]
fn the_logs_of_levels_left_are_kept() {
    let dir = with_a_diary();
    super::left::write_other_level(dir.path());
    let mut game = new_game(dir.path());
    begin(&mut game, None);
    write(&game, "crate", 7, 0..10_000);
    let all = lines(&game, "crate");
    enter(&mut game, "other.level");
    save(&mut game, "away");
    enter(&mut game, "test.level");
    assert_eq!(lines(&game, "crate"), all);
    let mut game = new_game(dir.path());
    begin(&mut game, Some("away"));
    save(&mut game, "again");
    let mut game = new_game(dir.path());
    begin(&mut game, Some("again"));
    enter(&mut game, "test.level");
    assert_eq!(lines(&game, "crate"), all);
}

/// Of a level that has entries of its own, only a log that went on is saved.
#[test]
fn a_log_that_is_the_levels_is_not_saved() {
    let dir = with_a_diary();
    change_level(&dir, |level| {
        let diary = level["components"]["crate"].as_array_mut().unwrap();
        diary[1]["data"]["pages"]["4"] = json!([[3, 30], [4, 31]]);
    });
    let mut game = new_game(dir.path());
    begin(&mut game, None);
    write(&game, "crate", 7, []);
    let same = save(&mut game, "same");
    assert!(!same.objects.contains_key("crate"), "{same:?}");
    write(&game, "crate", 7, [50]);
    save(&mut game, "more");
    let mut game = new_game(dir.path());
    begin(&mut game, Some("more"));
    assert_eq!(lines(&game, "crate"), [900, 901, 30, 31, 50]);
}

/// A log that cannot be written leaves its object out, not a world that
/// cannot be loaded.
#[test]
fn a_log_that_is_not_written_does_not_damage_the_world() {
    let dir = with_a_diary();
    super::left::write_other_level(dir.path());
    let shelf = Shelf::default();
    let (mut keeper, _) = Keeper::open(Box::new(shelf.clone())).unwrap();
    // It counts entries that it does not have.
    let left: SaveData = serde_json::from_value(json!({
        "level": "other.level",
        "objects": {
            "crate": { "components": [{ "class": "Diary", "log": { "heads": [[7, 3]], "digest": 1 } }] },
            "lid": { "visible": false },
        },
    }))
    .unwrap();
    let info = crate::save::store::SlotInfo {
        level: "test.level".into(),
        ..Default::default()
    };
    keeper
        .cut(Cut {
            content: pulsar_content::ContentRoot::project(dir.path()),
            source: None,
            info,
            news: Default::default(),
            left: vec![Arc::new(left)],
            travelled: Vec::new(),
            moves: None,
        })
        .unwrap();
    let (_, kept) = Keeper::open(Box::new(shelf)).unwrap();
    let (_, world) = kept.unwrap();
    let objects: Vec<&String> = world.left[0].objects.keys().collect();
    assert_eq!(objects, ["lid"]);
}
