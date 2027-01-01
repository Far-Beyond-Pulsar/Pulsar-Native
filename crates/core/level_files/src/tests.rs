use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use engine_fs::watchers::Touched;
use serde_json::{json, Value};

use super::journal::Changes;
use super::object::file_of;
use super::*;

fn object(id: &str, name: &str, parent: Option<&str>) -> Value {
    json!({
        "id": id, "name": name, "object_type": "Empty", "parent": parent,
        "transform": {"position": [1.0, 0.1, -3.5], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]},
        "visible": true, "locked": false, "props": {}, "children": [], "scene_path": "",
    })
}

/// A town with two houses, and a lamp that names one of them.
fn town() -> Value {
    json!({
        "version": "2.3",
        "objects": [
            object("object_1", "Town", None),
            object("object_3", "Mill", Some("object_1")),
            object("object_2", "Inn", Some("object_1")),
            object("object_4", "Lamp", None),
        ],
        "components": {
            "object_2": [{"class_name": "House", "enabled": true, "data": {"rooms": 4, "wide": 0.1}}],
            "object_4": [{"class_name": "Lamp", "enabled": true, "data": {"lights": ["object_2"], "label": "Inn"}}],
        },
        "metadata": {"created": "then", "modified": "now", "editor_version": "1"},
        "world_settings": {"level_streaming": true, "player_start": "object_4"},
        "editor": {"camera": {"yaw": 1.0}, "paint": {"brush": 2}},
    })
}

struct Project {
    folder: tempfile::TempDir,
    level: PathBuf,
}

fn split_town() -> Project {
    let folder = tempfile::tempdir().unwrap();
    let level = folder.path().join("town.level");
    std::fs::write(&level, town().to_string()).unwrap();
    let converted = split_into_regions(&level, "town.level", |_| Heads::default()).unwrap();
    assert_eq!((converted.objects, converted.ids.len()), (4, 4));
    Project { folder, level }
}

/// Every file under `folder` and what it holds.
fn files(folder: &Path) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            let text = std::fs::read_to_string(&path).unwrap();
            found.push((path, text));
        }
    }
    found.sort();
    found
}

fn names(level: &Value) -> Vec<&str> {
    let objects = level["objects"].as_array().unwrap().iter();
    objects.map(|it| it["name"].as_str().unwrap()).collect()
}

fn named<'a>(level: &'a Value, name: &str) -> &'a Value {
    let mut objects = level["objects"].as_array().unwrap().iter();
    objects.find(|it| it["name"] == name).unwrap()
}

fn id_of(level: &Value, name: &str) -> String {
    named(level, name)["id"].as_str().unwrap().to_owned()
}

fn change<'a>(level: &'a mut Value, name: &str) -> &'a mut Value {
    let mut objects = level["objects"].as_array_mut().unwrap().iter_mut();
    objects.find(|it| it["name"] == name).unwrap()
}

fn save(project: &Project, split: &mut SplitLevel, level: &Value, deleted: &[&str]) -> Saved {
    let deleted: HashSet<String> = deleted.iter().map(|id| (*id).to_owned()).collect();
    split
        .save(&project.level, level, &deleted, &Heads::default())
        .unwrap()
}

#[test]
fn a_split_level_is_the_same_level() {
    let project = split_town();
    assert_eq!(
        files(project.folder.path()).len(),
        5,
        "a header and 4 objects"
    );
    let read = read(&project.level).unwrap();
    assert!(read.problems.is_empty());
    let level = read.level;
    assert_eq!(names(&level), ["Town", "Mill", "Inn", "Lamp"]);
    let inn = id_of(&level, "Inn");
    assert_eq!(named(&level, "Inn")["scene_path"], "Town/Inn");
    assert_eq!(
        named(&level, "Town")["children"],
        json!([id_of(&level, "Mill"), inn])
    );
    assert_eq!(
        named(&level, "Mill")["transform"],
        town()["objects"][0]["transform"]
    );
    // What names an object names it still, and nothing else changed.
    let lamp = &level["components"][id_of(&level, "Lamp")][0]["data"];
    assert_eq!(*lamp, json!({"lights": [inn], "label": "Inn"}));
    assert_eq!(level["components"][&inn], town()["components"]["object_2"]);
    let settings = &level["world_settings"];
    assert_eq!(settings["player_start"], id_of(&level, "Lamp").as_str());
    assert_eq!(settings["split_into_regions"], true);
    // The camera is each user's own, and when it was saved is no content.
    assert_eq!(level["editor"], json!({"paint": {"brush": 2}}));
    assert_eq!(level["metadata"], json!({"created": "then"}));
    let text: Value = serde_json::from_str(&read_text(&project.level).unwrap()).unwrap();
    assert_eq!(text, level);
}

#[test]
fn there_and_back_changes_nothing() {
    let project = split_town();
    let before = read(&project.level).unwrap().level;
    let split = files(project.folder.path());
    assert_eq!(convert_to_one_file(&project.level).unwrap(), []);
    assert_eq!(files(project.folder.path()).len(), 1);
    let one = read(&project.level).unwrap();
    assert!(one.split.is_none());
    assert_eq!(one.level["objects"], before["objects"]);
    assert_eq!(one.level["components"], before["components"]);
    let again = split_into_regions(&project.level, "town.level", |_| Heads::default()).unwrap();
    assert!(again.ids.is_empty(), "the ids are unique now");
    assert_eq!(files(project.folder.path()), split);
}

/// What another window saves after the level was read would be lost.
#[test]
fn a_level_is_held_from_reading_it_to_writing_it_as_one_file() {
    let project = split_town();
    let file = lock::lock_file_of(&objects_folder(&project.level));
    let is_held = std::rc::Rc::new(std::cell::Cell::new(false));
    let seen = std::rc::Rc::clone(&is_held);
    AFTER_HEADER.set(Some(Box::new(move || {
        let taken = engine_fs::providers::try_lock_file(&file).unwrap();
        seen.set(taken.is_none());
    })));
    assert_eq!(convert_to_one_file(&project.level).unwrap(), []);
    assert!(is_held.get(), "another window could write it");
}

/// A package or a game would be without the objects, and nothing would say so.
#[test]
fn a_level_that_becomes_one_file_while_it_is_read_is_whole() {
    let becomes_one_file = |level: &Path| {
        let level = level.to_owned();
        AFTER_HEADER.set(Some(Box::new(move || {
            assert_eq!(convert_to_one_file(&level).unwrap(), []);
        })));
    };
    let project = split_town();
    becomes_one_file(&project.level);
    let read = read(&project.level).unwrap();
    assert!(read.split.is_none() && read.problems.is_empty());
    assert_eq!(names(&read.level), ["Town", "Mill", "Inn", "Lamp"]);

    let project = split_town();
    becomes_one_file(&project.level);
    let closed = ClosedRegions {
        size: RegionSize::DEFAULT,
        regions: BTreeSet::from([Region { x: 5, z: 5 }]),
    };
    let in_part = read_in_part(&project.level, &closed, None).unwrap();
    assert!(in_part.is_none(), "it has to be read whole");
}

/// The disk is full, or another program is in the way.
#[test]
fn a_split_that_failed_can_be_done_again() {
    let project = split_town();
    let level = read(&project.level).unwrap().level;
    assert_eq!(convert_to_one_file(&project.level).unwrap(), []);
    let before = std::fs::read(&project.level).unwrap();
    let folder = objects_folder(&project.level);
    // Not where a file is written: it is nothing of the split.
    let note = folder.join("note.txt");
    let in_the_way = folder.join(file_of(&id_of(&level, "Lamp")));
    std::fs::create_dir_all(in_the_way.join("folder")).unwrap();
    std::fs::write(&note, "keep").unwrap();

    let split = || split_into_regions(&project.level, "town.level", |_| Heads::default());
    assert!(split().is_err());
    assert_eq!(std::fs::read(&project.level).unwrap(), before);
    assert_eq!(files(&folder), [(note, "keep".to_owned())]);
    std::fs::remove_dir_all(&in_the_way).unwrap();
    split().unwrap();
    assert!(unfinished_saves(&project.level).is_empty());
    assert_eq!(names(&read(&project.level).unwrap().level).len(), 4);
}

/// The level in one file, as another window that has it open saves it.
fn town_with_tavern() -> Vec<u8> {
    let mut level = town();
    change(&mut level, "Inn")["name"] = "Tavern".into();
    text(&level).unwrap()
}

#[test]
fn a_split_does_not_lose_what_another_window_saves_meanwhile() {
    let folder = tempfile::tempdir().unwrap();
    let level = folder.path().join("town.level");
    std::fs::write(&level, town().to_string()).unwrap();
    let theirs = town_with_tavern();
    let split = split_into_regions(&level, "town.level", |_| {
        let saved = save_one_file(&level, &theirs, None).unwrap();
        assert!(matches!(saved, SavedOneFile::Saved(_)));
        Heads::default()
    });
    assert!(split.is_err());
    assert_eq!(std::fs::read(&level).unwrap(), theirs);
    assert!(object::object_files(&objects_folder(&level))
        .unwrap()
        .is_empty());
}

/// Both give the objects the same ids, so what the one takes back would be the
/// other's. `town.level2d` has its objects in the same folder.
#[test]
fn of_two_windows_that_split_at_once_one_does() {
    for other in ["town.level", "town.level2d"] {
        let folder = tempfile::tempdir().unwrap();
        let level = folder.path().join("town.level");
        let other = folder.path().join(other);
        std::fs::write(&level, town().to_string()).unwrap();
        std::fs::write(&other, town().to_string()).unwrap();
        let mut theirs = Vec::new();
        let split = split_into_regions(&level, "town.level", |_| {
            split_into_regions(&other, "town.level", |_| Heads::default()).unwrap();
            theirs = files(folder.path());
            Heads::default()
        });
        assert!(split.is_err());
        assert_eq!(files(folder.path()), theirs);
        assert_eq!(names(&read(&other).unwrap().level).len(), 4);
    }
}

#[test]
fn a_level_in_one_file_is_saved_only_while_it_is_one() {
    let project = split_town();
    let before = files(project.folder.path());
    let theirs = town_with_tavern();
    let split = save_one_file(&project.level, &theirs, None).unwrap();
    assert_eq!(split, SavedOneFile::Split);
    assert_eq!(files(project.folder.path()), before);

    // It replaces the level: what was split there is gone.
    write_one_file(&project.level, &theirs).unwrap();
    assert!(!objects_folder(&project.level).exists());
    std::fs::remove_file(&project.level).unwrap();
    let saved = save_one_file(&project.level, &theirs, None).unwrap();
    assert!(matches!(saved, SavedOneFile::Saved(_)));
    assert_eq!(std::fs::read(&project.level).unwrap(), theirs);
}

/// Another window ended after its split began to count, and before the header.
#[test]
fn a_save_as_one_file_finishes_a_split_that_was_left() {
    let project = split_town();
    let header = std::fs::read_to_string(&project.level).unwrap();
    std::fs::write(&project.level, town().to_string()).unwrap();
    let mut changes = Changes::default();
    changes.header = Some(header.clone());
    let folder = objects_folder(&project.level);
    changes.note(&project.level, &folder).unwrap();
    let saved = save_one_file(&project.level, &town_with_tavern(), None).unwrap();
    assert_eq!(saved, SavedOneFile::Split);
    assert_eq!(std::fs::read_to_string(&project.level).unwrap(), header);
}

/// Somebody may be splitting the level, which has no objects until that is done.
#[test]
fn a_level_in_one_file_waits_for_who_writes_it() {
    let replace: fn(&Path, &[u8]) -> Result<()> = |path, text| write_one_file(path, text).map(drop);
    let save: fn(&Path, &[u8]) -> Result<()> =
        |path, text| save_one_file(path, text, None).map(drop);
    for write in [replace, save] {
        let folder = tempfile::tempdir().unwrap();
        let level = folder.path().join("town.level");
        std::fs::write(&level, town().to_string()).unwrap();
        let theirs = town_with_tavern();
        let held = lock::hold(&objects_folder(&level)).unwrap();
        let (say, said) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            // Of the closure, so that a failure in it lets the writer go.
            let held = held;
            let (level, theirs) = (&level, &theirs);
            scope.spawn(move || say.send(write(level, theirs).is_ok()).unwrap());
            // Right code never says anything here, however slow it is.
            let early = said.recv_timeout(Duration::from_millis(300));
            assert!(early.is_err(), "it does not wait");
            drop(held);
            assert!(said.recv().unwrap());
        });
        assert_eq!(std::fs::read(&level).unwrap(), theirs);
    }
}

/// Another program has one of the objects' files open.
#[cfg(windows)]
#[test]
fn a_level_is_one_file_though_its_objects_cannot_be_deleted() {
    use std::os::windows::fs::OpenOptionsExt as _;
    let project = split_town();
    let level = read(&project.level).unwrap().level;
    let lamp = objects_folder(&project.level).join(file_of(&id_of(&level, "Lamp")));
    // Others may read it, not delete it.
    let read_only = 1;
    let mut open = std::fs::OpenOptions::new();
    let open = open.read(true).share_mode(read_only).open(&lamp).unwrap();
    assert_eq!(convert_to_one_file(&project.level).unwrap(), []);
    assert!(lamp.exists() && read(&project.level).unwrap().split.is_none());

    let split = || split_into_regions(&project.level, "town.level", |_| Heads::default());
    let error = split().unwrap_err().to_string();
    assert!(error.contains("town.objects"), "{error}");
    drop(open);
    // What else a save may leave in the folder is no object.
    let folder = objects_folder(&project.level);
    std::fs::remove_dir_all(&folder).unwrap();
    std::fs::create_dir_all(folder.join("00")).unwrap();
    std::fs::write(folder.join("save.journal.old"), "").unwrap();
    split().unwrap();
}

/// The header holds what plugins keep with a level, which has no limit.
#[test]
fn a_large_header_is_one_of_a_split_level() {
    let project = split_town();
    let mut header: Value =
        serde_json::from_slice(&std::fs::read(&project.level).unwrap()).unwrap();
    header["editor"]["paint"] = "x".repeat(3 << 20).into();
    std::fs::write(&project.level, header.to_string()).unwrap();
    let text: Value = serde_json::from_str(&read_text(&project.level).unwrap()).unwrap();
    assert_eq!(names(&text).len(), 4);
}

/// The person may still need what a save was to write that was not finished.
#[test]
fn what_an_unfinished_save_left_is_kept_beside_one_file() {
    let project = split_town();
    let folder = objects_folder(&project.level);
    let kept = folder.join("save.journal.old");
    std::fs::write(&kept, "Tavern").unwrap();
    assert_eq!(convert_to_one_file(&project.level).unwrap(), []);
    assert_eq!(unfinished_saves(&project.level), [kept]);
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
    // It is no object: the level may be split again.
    split_into_regions(&project.level, "town.level", |_| Heads::default()).unwrap();
    assert_eq!(names(&read(&project.level).unwrap().level).len(), 4);
}

#[test]
fn a_save_writes_only_what_changed() {
    let project = split_town();
    let Read {
        mut level, split, ..
    } = read(&project.level).unwrap();
    let mut split = split.unwrap();
    let before = files(project.folder.path());
    // The editor puts these in again.
    level["metadata"]["modified"] = "later".into();
    level["editor"]["camera"] = json!({"yaw": 2.0});
    assert_eq!(save(&project, &mut split, &level, &[]), Saved::default());
    assert_eq!(files(project.folder.path()), before);

    change(&mut level, "Inn")["visible"] = false.into();
    let saved = save(&project, &mut split, &level, &[]);
    assert_eq!((saved.written, saved.deleted), (1, 0));
    let after = files(project.folder.path());
    let differ = before.iter().zip(&after).filter(|(old, new)| old != new);
    let differ: Vec<_> = differ.map(|(_, (path, _))| path).collect();
    let file = file_of(&id_of(&level, "Inn"));
    assert_eq!(differ, [&objects_folder(&project.level).join(file)]);

    // First instead of last among its siblings: no sibling is written.
    let list = level["objects"].as_array_mut().unwrap();
    list.swap(1, 2);
    assert_eq!(save(&project, &mut split, &level, &[]).written, 1);
    let read = read(&project.level).unwrap();
    assert_eq!(names(&read.level), ["Town", "Inn", "Mill", "Lamp"]);
    let mut fresh = read.split.unwrap();
    assert_eq!(
        save(&project, &mut fresh, &read.level, &[]),
        Saved::default()
    );
}

#[test]
fn only_what_was_deleted_goes() {
    let project = split_town();
    let Read {
        mut level, split, ..
    } = read(&project.level).unwrap();
    let mut split = split.unwrap();
    let (mill, lamp) = (id_of(&level, "Mill"), id_of(&level, "Lamp"));
    let list = level["objects"].as_array_mut().unwrap();
    list.retain(|it| it["name"] != "Mill" && it["name"] != "Lamp");
    let saved = save(&project, &mut split, &level, &[&mill]);
    assert_eq!(saved.missing, [lamp]);
    assert_eq!((saved.written, saved.deleted), (0, 1));
    let left = read(&project.level).unwrap().level;
    assert_eq!(names(&left), ["Town", "Inn", "Lamp"]);
}

/// Two people change different objects of one level: neither changes a file
/// the other did, and both changes are in the result.
#[test]
fn two_branches_change_different_files() {
    let project = split_town();
    let base = files(project.folder.path());
    let branch = |edit: &dyn Fn(&mut Value)| {
        for (path, text) in &base {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let now = files(project.folder.path());
        for (path, _) in now.iter().filter(|file| !base.contains(file)) {
            std::fs::remove_file(path).unwrap();
        }
        let Read {
            mut level, split, ..
        } = read(&project.level).unwrap();
        edit(&mut level);
        save(&project, &mut split.unwrap(), &level, &[]);
        let after = files(project.folder.path()).into_iter();
        after
            .filter(|file| !base.contains(file))
            .collect::<Vec<_>>()
    };
    let add = |level: &mut Value, id: &str, name: &str| {
        let town = id_of(level, "Town");
        let list = level["objects"].as_array_mut().unwrap();
        list.push(object(id, name, Some(&town)));
    };
    let (well, barn) = (convert::new_id(), convert::new_id());
    let one = branch(&|level| {
        change(level, "Mill")["visible"] = false.into();
        add(level, &well, "Well");
    });
    let two = branch(&|level| {
        change(level, "Inn")["visible"] = false.into();
        add(level, &barn, "Barn");
    });
    assert_eq!((one.len(), two.len()), (2, 2));
    assert!(one
        .iter()
        .all(|(path, _)| two.iter().all(|(other, _)| other != path)));
    // The merge has the files of both.
    for (path, text) in &one {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let merged = read(&project.level).unwrap();
    assert!(merged.problems.is_empty());
    let mut all = names(&merged.level);
    all.sort_unstable();
    assert_eq!(all, ["Barn", "Inn", "Lamp", "Mill", "Town", "Well"]);
    for name in ["Mill", "Inn"] {
        assert_eq!(named(&merged.level, name)["visible"], false);
    }
}

#[test]
fn what_is_wrong_is_said_and_kept() {
    let project = split_town();
    let level = read(&project.level).unwrap().level;
    let folder = objects_folder(&project.level);
    let file = |name: &str| folder.join(file_of(&id_of(&level, name)));
    let town_text = std::fs::read_to_string(file("Town")).unwrap();
    std::fs::remove_file(file("Town")).unwrap();
    std::fs::write(file("Lamp"), "<<<<<<< ours").unwrap();
    std::fs::copy(file("Inn"), file("Inn").with_file_name("copy.object")).unwrap();

    let Read {
        level: broken,
        split,
        problems,
        ..
    } = read(&project.level).unwrap();
    assert_eq!(names(&broken), ["Mill", "Inn"]);
    let town = id_of(&level, "Town");
    let lost = |name: &str| Problem::NoParent {
        id: id_of(&level, name),
        parent: town.clone(),
    };
    assert!(problems.contains(&lost("Mill")) && problems.contains(&lost("Inn")));
    assert!(problems
        .iter()
        .any(|it| matches!(it, Problem::Unreadable { file: at, .. } if *at == file("Lamp"))));
    assert!(problems
        .iter()
        .any(|it| matches!(it, Problem::Duplicate { id, .. } if *id == id_of(&level, "Inn"))));
    assert_eq!(problems.len(), 4);
    assert!(
        !convert_to_one_file(&project.level).unwrap().is_empty(),
        "refused"
    );

    // A save does not make it worse, and the parent is found again.
    let mut split = split.unwrap();
    let mut broken = broken;
    change(&mut broken, "Inn")["locked"] = true.into();
    assert_eq!(save(&project, &mut split, &broken, &[]).written, 1);
    assert_eq!(
        std::fs::read_to_string(file("Lamp")).unwrap(),
        "<<<<<<< ours"
    );
    std::fs::write(file("Town"), town_text).unwrap();
    let level = read(&project.level).unwrap().level;
    assert_eq!(names(&level), ["Town", "Mill", "Inn"]);
    assert_eq!(named(&level, "Inn")["locked"], true);
}

/// Its parent is not there, and it gets another one before it goes to the top.
#[test]
fn an_object_that_gets_a_parent_forgets_the_one_it_lost() {
    let project = split_town();
    let level = read(&project.level).unwrap().level;
    let town = file_of(&id_of(&level, "Town"));
    std::fs::remove_file(objects_folder(&project.level).join(town)).unwrap();
    let Read {
        mut level, split, ..
    } = read(&project.level).unwrap();
    let mut split = split.unwrap();
    let mill = id_of(&level, "Mill");
    for parent in [Value::from(mill), Value::Null] {
        change(&mut level, "Inn")["parent"] = parent;
        assert_eq!(save(&project, &mut split, &level, &[]).written, 1);
    }
    let inn = id_of(&level, "Inn");
    let file = objects_folder(&project.level).join(file_of(&inn));
    let object: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    assert_eq!(object["parent"], Value::Null);
    let lost = |it: &Problem| matches!(it, Problem::NoParent { id, .. } if *id == inn);
    assert!(!read(&project.level).unwrap().problems.iter().any(lost));
}

/// Someone deleted the file of a closed object.
#[test]
fn an_object_that_is_gone_does_not_keep_the_others_out() {
    let project = split_town();
    let Read { level, split, .. } = read(&project.level).unwrap();
    let mut split = split.unwrap();
    let ids = BTreeSet::from(["Town", "Mill", "Lamp"].map(|name| id_of(&level, name)));
    let town = id_of(&level, "Town");
    let file = objects_folder(&project.level).join(file_of(&town));
    let text = std::fs::read(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    let some = split.read_some(&project.level, &ids).unwrap();
    assert_eq!(split.differ(&some.files), HashSet::from([town.clone()]));
    split.know(&some.files);
    let mut some_names = names(&some.level);
    some_names.sort_unstable();
    assert_eq!(some_names, ["Lamp", "Mill"]);
    // The file goes on naming the parent, which may come back.
    let before = files(project.folder.path());
    save(&project, &mut split, &some.level, &[]);
    assert_eq!(files(project.folder.path()), before);
    std::fs::write(&file, text).unwrap();
    let found = split.outside(&project.level, &Touched::All, &mut Stamps::default());
    let found = found.unwrap();
    assert!(found.deleted.is_empty() && !found.look_again);
    let changed: Vec<&Changed> = found.changed.iter().collect();
    assert_eq!(changed.len(), 1);
    let mill = id_of(&level, "Mill");
    assert!(split.follow(&changed, &[]).contains(&mill));
    assert_eq!(split.parent_of(&mill), Some(town.as_str()));
}

/// A copy of the level would lack what is closed, and count as saved.
#[test]
fn objects_that_are_all_gone_are_an_error() {
    for one_file in [true, false] {
        let project = split_town();
        let Read { level, split, .. } = read(&project.level).unwrap();
        let split = split.unwrap();
        let folder = objects_folder(&project.level);
        if one_file {
            // It stays when it has the journal of a save that was not finished.
            std::fs::write(folder.join("save.journal.old"), "Tavern").unwrap();
            assert_eq!(convert_to_one_file(&project.level).unwrap(), []);
        } else {
            std::fs::remove_dir_all(&folder).unwrap();
        }
        let ids = BTreeSet::from([id_of(&level, "Lamp")]);
        assert!(split.read_some(&project.level, &ids).is_err());
        let nothing = split.read_some(&project.level, &BTreeSet::new()).unwrap();
        assert!(names(&nothing.level).is_empty());
    }
}

/// Two branches put two objects under each other.
#[test]
fn a_ring_of_parents_is_opened() {
    let project = split_town();
    let Read {
        mut level, split, ..
    } = read(&project.level).unwrap();
    let (mill, inn) = (id_of(&level, "Mill"), id_of(&level, "Inn"));
    change(&mut level, "Mill")["parent"] = inn.clone().into();
    change(&mut level, "Inn")["parent"] = mill.clone().into();
    save(&project, &mut split.unwrap(), &level, &[]);
    let read = read(&project.level).unwrap();
    assert_eq!(names(&read.level).len(), 4);
    let first = mill.clone().min(inn.clone());
    let other = mill.max(inn);
    let ring = Problem::UnderItself {
        id: first,
        parent: other,
    };
    assert_eq!(read.problems, [ring]);
}

#[test]
fn an_interrupted_save_is_finished_or_never_was() {
    let project = split_town();
    let before = files(project.folder.path());
    let folder = objects_folder(&project.level);
    let level = read(&project.level).unwrap().level;
    let (inn, mill) = (
        file_of(&id_of(&level, "Inn")),
        file_of(&id_of(&level, "Mill")),
    );
    let text = std::fs::read_to_string(folder.join(&inn)).unwrap();
    let mut changes = Changes::default();
    changes
        .write
        .insert(inn.clone(), text.replace("\"Inn\"", "\"Tavern\""));
    changes.delete.push(mill);

    // Not whole: the save did not begin.
    changes.note(&project.level, &folder).unwrap();
    let journal = folder.join("save.journal");
    let whole = std::fs::read(&journal).unwrap();
    std::fs::write(&journal, &whole[..whole.len() - 9]).unwrap();
    assert_eq!(names(&read(&project.level).unwrap().level).len(), 4);
    assert_eq!(files(project.folder.path()), before);

    // Whole, and nothing done yet.
    std::fs::write(&journal, &whole).unwrap();
    let level = read(&project.level).unwrap().level;
    assert_eq!(names(&level), ["Town", "Tavern", "Lamp"]);
    let after = files(project.folder.path());
    // Whole, and all done but its end.
    std::fs::write(&journal, &whole).unwrap();
    read(&project.level).unwrap();
    assert_eq!(files(project.folder.path()), after);

    // One that would write elsewhere is not the level's.
    let mut changes = Changes::default();
    changes.write.insert("../town.level".into(), "gone".into());
    changes.note(&project.level, &folder).unwrap();
    assert_eq!(names(&read(&project.level).unwrap().level).len(), 3);
}

/// Every way the disk can be between the journal and its end: the files take their
/// places one after the other, and the rest lies beside them, whole or not, where
/// nobody takes it for a file of the level.
#[test]
fn a_save_that_stopped_anywhere_is_finished_whole() {
    let relative = |project: &Project| {
        let root = project.folder.path();
        let mut files = files(root);
        files.retain(|(file, _)| file.extension().is_none_or(|it| it != "tmp"));
        let files = files.into_iter();
        let files = files.map(|(file, text)| (file.strip_prefix(root).unwrap().to_owned(), text));
        files.collect::<Vec<_>>()
    };
    let begin = || {
        let (project, folder, mut changes) = town_and_rename();
        let level = read(&project.level).unwrap().level;
        changes.delete.push(file_of(&id_of(&level, "Mill")));
        let inn = changes.write.first_key_value().unwrap().1;
        let well = inn.replace(&id_of(&level, "Inn"), "well");
        let well = well.replace("Tavern", "Well");
        changes.write.insert(file_of("well"), well);
        let header = std::fs::read_to_string(&project.level).unwrap();
        let header = header.replace("\"level_streaming\": true", "\"level_streaming\": false");
        changes.header = Some(header);
        changes.note(&project.level, &folder).unwrap();
        (project, folder, changes)
    };
    let after = {
        let (project, folder, changes) = begin();
        changes.apply(&project.level, &folder).unwrap();
        let level = read(&project.level).unwrap().level;
        assert_eq!(level["world_settings"]["level_streaming"], false);
        let mut names = names(&level);
        names.sort_unstable();
        assert_eq!(names, ["Lamp", "Tavern", "Town", "Well"]);
        relative(&project)
    };
    // Two files, one that goes, and the header.
    for done in 0..=4 {
        let (project, folder, changes) = begin();
        for (number, (file, text)) in changes.write.iter().enumerate() {
            let file = folder.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            if number < done {
                std::fs::write(&file, text).unwrap();
            } else {
                let name = file.file_name().unwrap().to_str().unwrap();
                let staged = file.with_file_name(format!(".{name}.1.{number}.tmp"));
                std::fs::write(staged, &text[..text.len() / (number + 1)]).unwrap();
            }
        }
        if done > 2 {
            std::fs::remove_file(folder.join(&changes.delete[0])).unwrap();
        }
        if done > 3 {
            std::fs::write(&project.level, changes.header.as_ref().unwrap()).unwrap();
        }
        read(&project.level).unwrap();
        assert_eq!(relative(&project), after, "after {done}");
    }
}

/// The object in `text`, a file of one, on one line and with its head last: a tool
/// may write it so.
fn otherwise(text: &str) -> String {
    let object: Value = serde_json::from_str(text).unwrap();
    let mut other = format!("{{\"object\":{}", object["object"]);
    if let Some(components) = object.get("components") {
        other += &format!(",\"components\":{components}");
    }
    other + &format!(",\"descriptor\":{}}}", object["descriptor"])
}

#[test]
fn an_object_that_is_only_written_otherwise_is_no_change() {
    let project = split_town();
    for (file, text) in files(&objects_folder(&project.level)) {
        std::fs::write(file, otherwise(&text)).unwrap();
    }
    let before = files(project.folder.path());
    let Read {
        mut level, split, ..
    } = read(&project.level).unwrap();
    let mut split = split.unwrap();
    assert_eq!(save(&project, &mut split, &level, &[]), Saved::default());
    assert_eq!(files(project.folder.path()), before);

    // Nor is it another program's, after a save of something else.
    for name in ["Mill", "Inn", "Lamp"] {
        change(&mut level, name)["visible"] = false.into();
        let saved = save(&project, &mut split, &level, &[]);
        assert_eq!((saved.written, saved.conflicts.len()), (1, 0), "{name}");
    }
    assert_eq!(read(&project.level).unwrap().level, level);
}

/// A town, and a save that gives the inn another name and is not begun.
fn town_and_rename() -> (Project, PathBuf, Changes) {
    let project = split_town();
    let folder = objects_folder(&project.level);
    let inn = file_of(&id_of(&read(&project.level).unwrap().level, "Inn"));
    let text = std::fs::read_to_string(folder.join(&inn)).unwrap();
    let mut changes = Changes::default();
    let text = text.replace("\"Inn\"", "\"Tavern\"");
    changes.write.insert(inn, text);
    (project, folder, changes)
}

/// The journal of a save that is still written is nobody else's to finish, be the
/// writer in this process or in another window.
#[test]
fn a_reader_waits_for_a_save() {
    for other_window in [false, true] {
        let (project, folder, mut changes) = town_and_rename();
        let held = lock::hold(&folder).unwrap();
        let (mut here, mut there) = (Some(held), None);
        if other_window {
            here = None;
            // A test in another process may have the same lock file for a moment.
            while there.is_none() {
                let file = lock::lock_file_of(&folder);
                there = engine_fs::providers::try_lock_file(&file).unwrap();
            }
        }
        changes.note(&project.level, &folder).unwrap();
        let level = &project.level;
        let (say, said) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            // Of the closure, so that a failure in it lets the reader go.
            let held = (here, there);
            scope.spawn(move || say.send(read(level).unwrap().level).unwrap());
            // Right code never says anything here, however slow it is.
            let early = said.recv_timeout(std::time::Duration::from_millis(300));
            assert!(early.is_err(), "it does not wait");
            assert!(folder.join("save.journal").exists());
            changes.apply(level, &folder).unwrap();
            drop(held);
            let level = said.recv().unwrap();
            assert_eq!(names(&level), ["Town", "Mill", "Tavern", "Lamp"]);
        });
    }
}

/// Two windows may write the way to one level differently.
#[test]
fn a_level_has_one_lock_however_its_path_is_written() {
    let project = split_town();
    let folder = objects_folder(&project.level);
    let lock = lock::lock_file_of(&folder);
    let around = folder.join("..").join("town.objects");
    assert_eq!(lock::lock_file_of(&around), lock);
    #[cfg(windows)]
    {
        let capitals = folder.to_string_lossy().to_uppercase();
        assert_eq!(lock::lock_file_of(Path::new(&capitals)), lock);
    }
}

/// Another window ended in its save, and this one saves without reading first.
#[test]
fn a_save_finishes_the_one_that_was_left() {
    let (project, folder, mut changes) = town_and_rename();
    let Read {
        mut level, split, ..
    } = read(&project.level).unwrap();
    changes.note(&project.level, &folder).unwrap();
    change(&mut level, "Mill")["name"] = "Windmill".into();
    save(&project, &mut split.unwrap(), &level, &[]);
    let level = read(&project.level).unwrap().level;
    assert_eq!(names(&level), ["Town", "Windmill", "Tavern", "Lamp"]);
}

/// Its journal says what the other window wrote, and is nowhere else.
#[test]
fn a_left_save_that_cannot_be_finished_is_not_written_over() {
    let (project, folder, mut changes) = town_and_rename();
    let Read {
        mut level, split, ..
    } = read(&project.level).unwrap();
    let mut split = split.unwrap();
    let inn = id_of(&level, "Inn");
    let text = changes.write[&file_of(&inn)].replace(&inn, "well");
    changes.write.insert(file_of("well"), text);
    // A folder is where the file of the well should be.
    let well = folder.join(file_of("well"));
    std::fs::create_dir_all(well.join("in the way")).unwrap();
    changes.note(&project.level, &folder).unwrap();
    let journal = folder.join("save.journal");
    let left = std::fs::read(&journal).unwrap();

    change(&mut level, "Mill")["name"] = "Windmill".into();
    let failed = split.save(&project.level, &level, &HashSet::new(), &Heads::default());
    assert!(failed.is_err());
    assert_eq!(std::fs::read(&journal).unwrap(), left);

    std::fs::remove_dir_all(&well).unwrap();
    save(&project, &mut split, &level, &[]);
    let level = read(&project.level).unwrap().level;
    let mut names = names(&level);
    names.sort_unstable();
    assert_eq!(names, ["Lamp", "Tavern", "Tavern", "Town", "Windmill"]);
}

/// Another branch is checked out after a save was interrupted.
#[test]
fn a_journal_leaves_files_that_are_others_by_now() {
    let (project, folder, mut changes) = town_and_rename();
    changes.note(&project.level, &folder).unwrap();
    let (inn, text) = changes.write.first_key_value().unwrap();
    std::fs::write(folder.join(inn), text.replace("Tavern", "Hotel")).unwrap();
    let level = read(&project.level).unwrap().level;
    assert_eq!(names(&level), ["Town", "Mill", "Hotel", "Lamp"]);
    assert!(!folder.join("save.journal").exists());
    let kept = std::fs::read_to_string(folder.join("save.journal.old")).unwrap();
    assert!(kept.contains("Tavern"));
}

/// The journal is the only copy of what the interrupted save was to write. The
/// level can still be read, and saved once the journal has a place.
#[test]
fn a_journal_that_cannot_be_put_aside_is_not_written_over() {
    let (project, folder, mut changes) = town_and_rename();
    changes.note(&project.level, &folder).unwrap();
    let (inn, text) = changes.write.first_key_value().unwrap();
    std::fs::write(folder.join(inn), text.replace("Tavern", "Hotel")).unwrap();
    // Every place is taken, and the last one by a folder, which no file replaces.
    std::fs::write(folder.join("save.journal.old"), "").unwrap();
    for number in 2..=7 {
        std::fs::write(folder.join(format!("save.journal.old{number}")), "").unwrap();
    }
    let last = folder.join("save.journal.old8");
    std::fs::create_dir_all(last.join("in the way")).unwrap();
    let journal = folder.join("save.journal");
    let left = std::fs::read(&journal).unwrap();

    let Read {
        mut level, split, ..
    } = read(&project.level).unwrap();
    assert_eq!(names(&level), ["Town", "Mill", "Hotel", "Lamp"]);
    let mut split = split.unwrap();
    change(&mut level, "Mill")["name"] = "Windmill".into();
    let failed = split.save(&project.level, &level, &HashSet::new(), &Heads::default());
    assert!(failed.is_err());
    assert_eq!(std::fs::read(&journal).unwrap(), left);

    std::fs::remove_dir_all(&last).unwrap();
    save(&project, &mut split, &level, &[]);
    assert_eq!(std::fs::read(&last).unwrap(), left);
    let level = read(&project.level).unwrap().level;
    assert_eq!(names(&level), ["Town", "Windmill", "Hotel", "Lamp"]);
}

/// Version control wrote the files with the line ends of the machine.
#[test]
fn other_line_ends_are_no_change() {
    let (project, folder, mut changes) = town_and_rename();
    changes.note(&project.level, &folder).unwrap();
    let is_text = |file: &Path| file.extension().is_some_and(|it| it != "journal");
    for (file, text) in files(project.folder.path()) {
        if is_text(&file) {
            std::fs::write(file, text.replace('\n', "\r\n")).unwrap();
        }
    }
    // The save that was interrupted still fits.
    let Read { level, split, .. } = read(&project.level).unwrap();
    assert_eq!(names(&level), ["Town", "Mill", "Tavern", "Lamp"]);
    assert!(unfinished_saves(&project.level).is_empty());

    let saved = save(&project, &mut split.unwrap(), &level, &[]);
    assert_eq!(saved, Saved::default());
}

#[test]
fn every_save_that_is_not_finished_is_kept() {
    let (project, folder, mut changes) = town_and_rename();
    let (inn, text) = changes.write.pop_first().unwrap();
    assert!(unfinished_saves(&project.level).is_empty());
    // One more than there is room for.
    for number in 1..=9 {
        let name = format!("\"Tavern {number}\"");
        let text = text.replace("\"Tavern\"", &name);
        changes.write.insert(inn.clone(), text.clone());
        changes.note(&project.level, &folder).unwrap();
        let other = text.replace(&name, "\"Hotel\"") + &" ".repeat(number);
        std::fs::write(folder.join(&inn), other).unwrap();
        read(&project.level).unwrap();
    }
    let kept = unfinished_saves(&project.level);
    let kept = kept.iter().map(|it| std::fs::read_to_string(it).unwrap());
    let kept: Vec<String> = kept.collect();
    assert_eq!(kept.len(), 8);
    for (text, number) in kept.iter().zip([1, 2, 3, 4, 5, 6, 7, 9]) {
        assert!(text.contains(&format!("Tavern {number}")), "{number}");
    }
}

/// The level was to be split, stayed one file, and was saved as that.
#[test]
fn a_journal_of_a_split_leaves_a_level_that_was_saved_since() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("town.level");
    std::fs::write(&path, town().to_string()).unwrap();
    let objects = objects_folder(&path);
    let mut changes = Changes::default();
    changes.header = Some(json!({"version": SPLIT_VERSION}).to_string());
    changes.write.insert(file_of("a"), "{}".into());
    changes.note(&path, &objects).unwrap();
    let mut newer = town();
    change(&mut newer, "Inn")["name"] = "Tavern".into();
    std::fs::write(&path, newer.to_string()).unwrap();
    let read = read(&path).unwrap();
    assert!(read.split.is_none());
    assert_eq!(read.level, newer);
}

/// It does not say what it replaces, so it only counts when nothing is left to do.
#[test]
fn a_journal_of_an_earlier_version_is_not_followed_blindly() {
    let (project, folder, changes) = town_and_rename();
    let journal = folder.join("save.journal");
    let kept = folder.join("save.journal.old");
    let text = serde_json::to_string(&changes).unwrap();
    assert!(!text.contains("before"), "as that version wrote it");
    let hash = hash_of(text.as_bytes());
    let hash: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    let text = format!("{text}\n{hash}");

    std::fs::write(&journal, &text).unwrap();
    let level = read(&project.level).unwrap().level;
    assert_eq!(names(&level), ["Town", "Mill", "Inn", "Lamp"]);
    assert!(!journal.exists() && kept.exists());

    std::fs::remove_file(&kept).unwrap();
    for (file, text) in &changes.write {
        std::fs::write(folder.join(file), text).unwrap();
    }
    std::fs::write(&journal, &text).unwrap();
    let level = read(&project.level).unwrap().level;
    assert_eq!(names(&level), ["Town", "Mill", "Tavern", "Lamp"]);
    assert!(!journal.exists() && !kept.exists());
}

/// The person takes back what a save that failed half way had written.
#[test]
fn a_save_after_a_failed_one_writes_its_files_again() {
    let project = split_town();
    let Read { level, split, .. } = read(&project.level).unwrap();
    let mut split = split.unwrap();
    let lamp = id_of(&level, "Lamp");
    let mut changed = level.clone();
    change(&mut changed, "Inn")["name"] = "Tavern".into();
    changed["world_settings"]["level_streaming"] = false.into();
    let objects = changed["objects"].as_array_mut().unwrap();
    objects.retain(|it| it["name"] != "Lamp");
    objects.push(object("well", "Well", None));

    // A folder is where the file of the well should be.
    let folder = objects_folder(&project.level);
    let file = |id: &str| folder.join(file_of(id));
    std::fs::create_dir_all(file("well").join("in the way")).unwrap();
    let deleted = HashSet::from([lamp.clone()]);
    let journal = folder.join("save.journal");
    let mut fail = |level: &Value| {
        let failed = split.save(&project.level, level, &deleted, &Heads::default());
        assert!(failed.is_err());
        let text = std::fs::read_to_string(&journal).unwrap();
        std::fs::remove_file(&journal).unwrap();
        serde_json::from_str::<Changes>(text.lines().next().unwrap()).unwrap()
    };
    // How far a save gets is chance. The first one wrote the inn, the second one
    // the others.
    let inn = file_of(&id_of(&level, "Inn"));
    let tavern = fail(&changed).write[&inn].clone();
    std::fs::write(folder.join(&inn), &tavern).unwrap();
    change(&mut changed, "Tavern")["name"] = "Hotel".into();
    let changes = fail(&changed);
    std::fs::remove_dir_all(file("well")).unwrap();
    for (file, text) in &changes.write {
        std::fs::write(folder.join(file), text).unwrap();
    }
    std::fs::write(folder.join(&inn), &tavern).unwrap();
    std::fs::remove_file(file(&lamp)).unwrap();

    // None of that is another program's change.
    let found = split.outside(&project.level, &Touched::All, &mut Stamps::default());
    let found = found.unwrap();
    assert!(found.changed.is_empty() && found.deleted.is_empty());
    assert!(!found.header && !found.look_again);
    let saved = save(&project, &mut split, &level, &["well"]);
    assert!(saved.conflicts.is_empty() && !saved.header_conflict);
    assert_eq!(read(&project.level).unwrap().level, level);
}

/// A save of `level` and a new object, the well, that fails before it changes a
/// file. The result is what is in its way.
fn fail_to_save(project: &Project, split: &mut SplitLevel, level: &Value) -> PathBuf {
    let mut level = level.clone();
    let objects = level["objects"].as_array_mut().unwrap();
    objects.push(object("well", "Well", None));
    let well = objects_folder(&project.level).join(file_of("well"));
    // A file is where the folder of the well should be.
    let in_the_way = well.parent().unwrap().to_owned();
    std::fs::write(&in_the_way, "").unwrap();
    let failed = split.save(&project.level, &level, &HashSet::new(), &Heads::default());
    assert!(failed.is_err());
    in_the_way
}

/// The person takes all of it back, so that nothing is left to write. A save that
/// says it is done must not be undone when the first one is finished.
#[test]
fn a_failed_save_that_was_taken_back_is_not_finished_later() {
    let project = split_town();
    let Read { level, split, .. } = read(&project.level).unwrap();
    let mut split = split.unwrap();
    let mut changed = level.clone();
    change(&mut changed, "Inn")["name"] = "Tavern".into();
    let in_the_way = fail_to_save(&project, &mut split, &changed);
    let journal = objects_folder(&project.level).join("save.journal");
    let left = std::fs::read(&journal).unwrap();

    let refused = split.save(&project.level, &level, &HashSet::new(), &Heads::default());
    assert!(refused.is_err());
    assert_eq!(std::fs::read(&journal).unwrap(), left);

    std::fs::remove_file(in_the_way).unwrap();
    let saved = save(&project, &mut split, &level, &["well"]);
    assert!(saved.conflicts.is_empty() && !journal.exists());
    assert_eq!(read(&project.level).unwrap().level, level);
}

/// Another program made the same change to an object as the person, so the save that
/// failed had left that file out, and it is no longer as it was read.
#[test]
fn a_file_that_a_failed_save_left_out_is_written_again() {
    let project = split_town();
    let Read { level, split, .. } = read(&project.level).unwrap();
    let mut split = split.unwrap();
    let mut changed = level.clone();
    change(&mut changed, "Inn")["name"] = "Tavern".into();
    let folder = objects_folder(&project.level);
    let file = file_of(&id_of(&level, "Inn"));
    let inn = folder.join(&file);
    let text = std::fs::read_to_string(&inn).unwrap();
    let theirs = otherwise(&text.replace("\"Inn\"", "\"Tavern\""));
    std::fs::write(&inn, &theirs).unwrap();

    let in_the_way = fail_to_save(&project, &mut split, &changed);
    // Neither as one to write nor with what it held.
    let journal = std::fs::read_to_string(folder.join("save.journal")).unwrap();
    assert!(journal.contains(&file_of("well")) && !journal.contains(&file));
    assert_eq!(std::fs::read_to_string(&inn).unwrap(), theirs);
    std::fs::remove_file(in_the_way).unwrap();

    let saved = save(&project, &mut split, &level, &["well"]);
    assert!(saved.conflicts.is_empty());
    assert_eq!(read(&project.level).unwrap().level, level);
}

#[test]
fn what_a_killed_save_left_half_written_goes_when_the_level_opens() {
    let project = split_town();
    let before = files(project.folder.path());
    let objects = objects_folder(&project.level);
    let lamp = file_of(&id_of(&read(&project.level).unwrap().level, "Lamp"));
    let (part, name) = lamp.split_once('/').unwrap();
    let old = objects.join(part).join(format!(".{name}.36240.71.tmp"));
    let journal = objects.join(".save.journal.36240.3.tmp");
    let new = objects.join(part).join(format!(".{name}.36241.72.tmp"));
    // Not of a save.
    let note = objects.join(part).join("notes.tmp");
    let of_another = objects.join(part).join(format!(".{name}.part.tmp"));
    let leave = || {
        for (file, minutes) in [
            (&old, 20),
            (&journal, 20),
            (&new, 0),
            (&note, 20),
            (&of_another, 20),
        ] {
            std::fs::write(file, "{").unwrap();
            let written = SystemTime::now() - Duration::from_secs(minutes * 60);
            let file = std::fs::File::options().write(true).open(file).unwrap();
            file.set_modified(written).unwrap();
        }
    };
    let open_whole = || drop(read(&project.level).unwrap());
    let open_index = || drop(Index::open(&project.level, None).unwrap());
    for open in [&open_whole as &dyn Fn(), &open_index] {
        leave();
        open();
        assert!(!old.exists() && !journal.exists());
        assert!(new.exists(), "a save may still be writing it");
        assert!(note.exists() && of_another.exists());
    }
    for file in [&new, &note, &of_another] {
        std::fs::remove_file(file).unwrap();
    }
    assert_eq!(files(project.folder.path()), before);
}

#[test]
fn a_split_that_was_interrupted_leaves_the_level() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("town.level");
    std::fs::write(&path, town().to_string()).unwrap();
    let objects = objects_folder(&path);
    std::fs::create_dir_all(&objects).unwrap();
    std::fs::write(objects.join("save.journal"), "{\"wri").unwrap();
    let read = read(&path).unwrap();
    assert!(read.split.is_none());
    assert_eq!(read.level, town());
}

#[test]
fn the_index_knows_every_object_from_the_heads() {
    let project = split_town();
    let cache = project.folder.path().join("cache/index.json");
    let level = read(&project.level).unwrap().level;
    let (town, inn, lamp) = (
        id_of(&level, "Town"),
        id_of(&level, "Inn"),
        id_of(&level, "Lamp"),
    );
    let (mut index, problems) = Index::open(&project.level, Some(&cache)).unwrap();
    assert!(problems.is_empty());
    assert_eq!(index.len(), 4);
    let under: Vec<&str> = index
        .children(Some(&town))
        .iter()
        .map(|it| it.name.as_str())
        .collect();
    assert_eq!(under, ["Mill", "Inn"]);
    let naming: Vec<&str> = index.who_names(&inn).map(|it| it.id.as_str()).collect();
    assert_eq!(naming, [lamp.as_str()]);
    assert_eq!(index.get(&inn).unwrap().classes, ["House"]);

    // A sync changes one file, adds one and takes one away.
    let folder = objects_folder(&project.level);
    let file = |id: &str| folder.join(file_of(id));
    let text = std::fs::read_to_string(file(&inn)).unwrap();
    std::fs::write(file(&inn), text.replace("\"Inn\"", "\"Tavern\"")).unwrap();
    let new = convert::new_id();
    std::fs::create_dir_all(file(&new).parent().unwrap()).unwrap();
    std::fs::write(file(&new), text.replace(&inn, &new)).unwrap();
    std::fs::remove_file(file(&lamp)).unwrap();
    for id in [&inn, &new, &lamp] {
        assert!(index.refresh(&file(id)).unwrap());
        assert!(!index.refresh(&file(id)).unwrap(), "nothing new");
    }
    assert!(!index.refresh(&project.level).unwrap());
    let all = |index: &Index| index.iter().cloned().collect::<Vec<_>>();
    assert_eq!(index.get(&inn).unwrap().name, "Tavern");
    assert!(index.get(&new).is_some() && index.get(&lamp).is_none());
    // As one that is opened now, with the old cache and without.
    let (cached, _) = Index::open(&project.level, Some(&cache)).unwrap();
    let (fresh, _) = Index::open(&project.level, None).unwrap();
    assert_eq!(all(&index), all(&fresh));
    assert_eq!(all(&cached), all(&fresh));
}

/// The cache is what makes the next open fast: the heads are not read again.
#[test]
fn the_index_takes_what_did_not_change_from_its_cache() {
    let project = split_town();
    let cache = project.folder.path().join("cache/index.json");
    let (index, _) = Index::open(&project.level, Some(&cache)).unwrap();
    let inn = index.iter().find(|it| it.name == "Inn").unwrap().id.clone();
    let text = std::fs::read_to_string(&cache).unwrap();
    std::fs::write(&cache, text.replace("\"Inn\"", "\"Of the cache\"")).unwrap();
    let (index, _) = Index::open(&project.level, Some(&cache)).unwrap();
    assert_eq!(index.get(&inn).unwrap().name, "Of the cache");

    // Its file is another one now, so it is read, and the cache made anew.
    let file = objects_folder(&project.level).join(file_of(&inn));
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("\"Inn\"", "\"Tavern\"")).unwrap();
    let (index, _) = Index::open(&project.level, Some(&cache)).unwrap();
    assert_eq!(index.get(&inn).unwrap().name, "Tavern");
    let text = std::fs::read_to_string(&cache).unwrap();
    assert!(text.contains("\"Tavern\"") && !text.contains("\"Of the cache\""));
}

#[test]
fn the_index_follows_what_is_not_saved() {
    let project = split_town();
    let (mut index, _) = Index::open(&project.level, None).unwrap();
    let mut inn = index.iter().find(|it| it.name == "Inn").unwrap().clone();
    let id = inn.id.clone();
    inn.name = "Tavern".into();
    index.set(inn);
    assert_eq!(index.get(&id).unwrap().name, "Tavern");
    assert_eq!(index.remove(&id).unwrap().name, "Tavern");
    assert!(index.get(&id).is_none() && index.remove(&id).is_none());
    assert_eq!(index.len(), 3);
}

#[test]
fn a_new_level_is_made_split_before_it_has_a_file() {
    let (mut level, mut other) = (town(), town());
    let converted = make_new_split(&mut level).unwrap();
    assert_eq!((converted.objects, converted.ids.len()), (4, 4));
    assert_eq!(level["world_settings"]["split_into_regions"], true);
    let inn = id_of(&level, "Inn");
    assert_eq!(converted.ids["object_2"], inn);
    let lamp = id_of(&level, "Lamp");
    assert_eq!(
        level["components"][&lamp][0]["data"]["lights"],
        json!([inn])
    );
    // No other level has the same ids, and a second time changes nothing.
    make_new_split(&mut other).unwrap();
    assert_ne!(id_of(&other, "Inn"), inn);
    let before = level.clone();
    assert!(make_new_split(&mut level).unwrap().ids.is_empty());
    assert_eq!(level, before);

    let mut bare = json!({ "objects": [] });
    assert_eq!(make_new_split(&mut bare).unwrap().objects, 0);
    assert_eq!(
        bare["world_settings"],
        json!({ "split_into_regions": true })
    );
    let nameless = make_new_split(&mut json!({ "objects": [{ "name": "Inn" }] }));
    assert!(nameless.is_err());
}

/// What was changed here and by another program is only in question where the
/// two differ.
#[test]
fn what_is_not_saved_is_in_conflict_where_another_program_did_otherwise() {
    let project = split_town();
    let Read {
        mut level, split, ..
    } = read(&project.level).unwrap();
    let split = split.unwrap();
    let unsaved = |level: &Value, deleted: &[&String]| {
        let deleted = deleted.iter().map(|id| (*id).clone()).collect();
        let places = Default::default();
        split
            .unsaved(level, &deleted, &places, &Heads::default())
            .unwrap()
    };
    let [town, mill, inn, lamp] = ["Town", "Mill", "Inn", "Lamp"].map(|name| id_of(&level, name));
    let file = |id: &str| objects_folder(&project.level).join(file_of(id));
    let hide = |id: &str| {
        let text = std::fs::read_to_string(file(id)).unwrap();
        let hidden = text.replace("\"visible\": true", "\"visible\": false");
        assert_ne!(text, hidden);
        std::fs::write(file(id), hidden).unwrap();
    };
    hide(&town);
    hide(&mill);
    hide(&inn);
    std::fs::remove_file(file(&lamp)).unwrap();
    let mut stamps = Stamps::default();
    let mut look = || split.outside(&project.level, &Touched::All, &mut stamps);
    assert!(look().unwrap().look_again);
    let theirs = look().unwrap();
    assert_eq!((theirs.changed.len(), theirs.deleted.len()), (3, 1));

    assert!(theirs.conflicts(&unsaved(&level, &[])).is_empty());
    // The town is hidden here too, the mill locked and the inn deleted.
    change(&mut level, "Town")["visible"] = false.into();
    change(&mut level, "Mill")["locked"] = true.into();
    let mine = unsaved(&level, &[&inn, &lamp]);
    let differ = HashSet::from([mill, inn]);
    assert_eq!(theirs.conflicts(&mine), differ);
    // The lamp, deleted there, is another one here.
    change(&mut level, "Lamp")["locked"] = true.into();
    assert!(theirs.conflicts(&unsaved(&level, &[])).contains(&lamp));
}

/// The head is read without the rest, however long either is.
#[test]
fn a_head_is_read_without_the_rest() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("a.object");
    for (name, tail) in [
        ("short".to_owned(), 0),
        ("long ".repeat(4000), 0),
        ("x".to_owned(), 100_000),
    ] {
        let text = format!(
            "{{\"descriptor\": {{\"id\": \"a\", \"name\": \"{name}\"}}, \"components\": [{}",
            "1,".repeat(tail)
        );
        std::fs::write(&file, text).unwrap();
        assert_eq!(object::read_head(&file).unwrap().name, name);
    }
    std::fs::write(&file, "{\"object\": {}}").unwrap();
    assert!(object::read_head(&file).is_err());
}

/// What opening costs: `cargo test --release -p level_files -- --ignored
/// --nocapture`.
#[test]
#[ignore = "a measurement"]
fn what_a_large_level_costs() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("large.level");
    let count = 100_000;
    let objects: Vec<Value> = (0..count)
        .map(|n| object(&format!("object_{n}"), "Block", None))
        .collect();
    let data = json!([{"class_name": "StaticMeshComponent", "enabled": true, "data": {"mesh": "a.mesh", "slots": [1, 2, 3]}}]);
    let components: serde_json::Map<_, _> = (0..count)
        .map(|n| (format!("object_{n}"), data.clone()))
        .collect();
    let level = json!({"version": "2.3", "objects": objects, "components": components});
    std::fs::write(&path, level.to_string()).unwrap();
    let time = |what: &str, run: &mut dyn FnMut()| {
        let start = std::time::Instant::now();
        run();
        println!("{what}: {:.2} s", start.elapsed().as_secs_f64());
    };
    let cache = folder.path().join("index.json");
    time("split", &mut || {
        drop(split_into_regions(&path, "large.level", |_| Heads::default()).unwrap())
    });
    time("index, no cache", &mut || {
        drop(Index::open(&path, Some(&cache)).unwrap())
    });
    time("index, cached", &mut || {
        assert_eq!(Index::open(&path, Some(&cache)).unwrap().0.len(), count);
    });
    let mut opened = None;
    time("read", &mut || opened = Some(read(&path).unwrap()));
    let Read {
        mut level, split, ..
    } = opened.unwrap();
    let mut split = split.unwrap();
    level["objects"][7]["visible"] = false.into();
    time("save one change", &mut || {
        let saved = split
            .save(&path, &level, &HashSet::new(), &Heads::default())
            .unwrap();
        assert_eq!(saved.written, 1);
    });
}

/// What it costs to write every object of a level, and what it did when each file
/// was flushed on its own: `cargo test --release -p level_files -- --ignored
/// --nocapture what_a_save_of_every_object_costs`.
#[test]
#[ignore = "a measurement"]
fn what_a_save_of_every_object_costs() {
    use rayon::prelude::*;
    let count = 6000;
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("town.level");
    let objects: Vec<Value> = (0..count)
        .map(|n| object(&format!("object_{n}"), "Block", None))
        .collect();
    let level = json!({"version": "2.3", "objects": objects, "components": {}});
    std::fs::write(&path, level.to_string()).unwrap();
    let time = |what: &str, run: &mut dyn FnMut()| {
        let start = std::time::Instant::now();
        run();
        let took = start.elapsed().as_secs_f64();
        println!("{what}: {took:.2} s, {:.0} files/s", count as f64 / took);
    };
    time("split", &mut || {
        drop(split_into_regions(&path, "town.level", |_| Heads::default()).unwrap())
    });
    let level = read(&path).unwrap().level;
    let objects = objects_folder(&path);
    let texts = |name: &str| -> Vec<(PathBuf, String)> {
        let files = files(&objects).into_iter();
        let files = files.map(|(file, text)| (file, text.replace("Block", name)));
        files.collect()
    };

    let stones = texts("Stone");
    time("each file flushed on its own", &mut || {
        let files = stones.par_iter();
        let write = |(file, text): &(PathBuf, String)| {
            virtual_fs::write_file_atomically(file, text.as_bytes())
        };
        files.try_for_each(write).unwrap();
    });
    let mut split = read(&path).unwrap().split.unwrap();
    time("a save of every object", &mut || {
        let saved = split.save(&path, &level, &HashSet::new(), &Heads::default());
        assert_eq!(saved.unwrap().written, count);
    });

    let mut changes = Changes::default();
    for (file, text) in texts("Brick") {
        let file = file.strip_prefix(&objects).unwrap().to_string_lossy();
        changes.write.insert(file.replace('\\', "/"), text);
    }
    changes.note(&path, &objects).unwrap();
    time("a save finished from its journal", &mut || {
        assert_eq!(read(&path).unwrap().level["objects"][0]["name"], "Brick");
    });
}

/// `Town` in one region and `Lamp` in another, which are opened, changed and
/// closed in turn: the files are those of a level that is open as a whole.
#[test]
fn what_is_open_does_not_show_in_the_files() {
    let run = |parts: bool| {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("town.level");
        let mut level = town();
        // Ids as they are after a conversion, so that both runs have the same.
        let ids = [1, 2, 3, 4].map(|n| format!("0192f0c1-2b3c-7d4e-8f5a-6b7c8d9e0f0{n}"));
        let mut text = level.to_string();
        for (n, id) in ids.iter().enumerate() {
            text = text.replace(&format!("object_{}", n + 1), id);
        }
        level = serde_json::from_str(&text).unwrap();
        level["objects"][3]["transform"]["position"] = json!([600.0, 0.0, -1.0]);
        level["version"] = json!(SPLIT_VERSION);
        let mut split = SplitLevel::default();
        let nothing = HashSet::new();
        split
            .save(&path, &level, &nothing, &Heads::default())
            .unwrap();

        let regions = regions_of(&level, RegionSize::DEFAULT, &HashSet::new());
        assert_eq!(regions[&ids[1]], regions[&ids[0]], "with its parent");
        assert_eq!(regions[&ids[3]], Region { x: 1, z: -1 });
        let mut edit = |region: Region, name: &str| {
            let here = regions.iter().filter(|(_, of)| !parts || **of == region);
            let here = here.map(|(id, _)| id.clone()).collect();
            let read = split.read_some(&path, &here).unwrap();
            split.know(&read.files);
            let mut level = read.level;
            assert_eq!(level["objects"].as_array().unwrap().len(), here.len());
            let objects = level["objects"].as_array_mut().unwrap();
            let first = objects
                .iter_mut()
                .find(|it| regions[it["id"].as_str().unwrap()] == region);
            first.unwrap()["name"] = json!(name);
            objects.push(object(&format!("new-{name}"), name, None));
            // Next to the first one, and what is not open is after it.
            objects.insert(1, object(&format!("near-{name}"), name, Some(&ids[0])));
            if !here.contains(&ids[0]) {
                objects.remove(1);
            }
            split
                .save(&path, &level, &nothing, &Heads::default())
                .unwrap();
        };
        edit(regions[&ids[0]], "City");
        edit(regions[&ids[3]], "Light");
        let found = files(folder.path()).into_iter();
        let found = found.filter(|(file, _)| !file.to_string_lossy().contains("near-%4Cight"));
        let found =
            found.map(|(file, text)| (file.strip_prefix(folder.path()).unwrap().to_owned(), text));
        found.collect::<Vec<_>>()
    };
    assert_eq!(run(true), run(false));
}

#[test]
fn a_level_is_renamed_with_its_objects() {
    let project = split_town();
    let to = project.folder.path().join("city.level");
    let before = read(&project.level).unwrap().level;
    let taken = objects_folder(&to);
    std::fs::create_dir(&taken).unwrap();
    assert!(rename(&project.level, &to).is_err());
    assert_eq!(read(&project.level).unwrap().level, before, "nothing moved");
    std::fs::remove_dir(&taken).unwrap();
    rename(&project.level, &to).unwrap();
    assert_eq!(read(&to).unwrap().level, before);
    assert!(!project.level.exists() && !objects_folder(&project.level).exists());

    // Another file beside a level's objects is none of theirs.
    let other = project.folder.path().join("city.level2d");
    std::fs::write(&other, "{}").unwrap();
    assert_eq!(objects_beside(&other), None);
    assert_eq!(objects_beside(&to), Some(taken));
}

#[test]
fn a_closed_region_is_not_read_when_the_level_opens() {
    let project = split_town();
    let cache = project.folder.path().join("cache/heads.json");
    // Lamp stands alone; the others are under Town.
    let Read {
        mut level, split, ..
    } = read(&project.level).unwrap();
    change(&mut level, "Lamp")["transform"] = json!({"position": [5000.0, 0.0, 0.0]});
    change(&mut level, "Town")["transform"] = json!({"position": [1.0, 0.0, 1.0]});
    save(&project, &mut split.unwrap(), &level, &[]);
    let whole = read(&project.level).unwrap().level;
    let lamp = id_of(&whole, "Lamp");
    let size = RegionSize::DEFAULT;
    let far = size.region_at([5000.0, 0.0, 0.0]);
    let open = |closed: &ClosedRegions| {
        let read = read_in_part(&project.level, closed, Some(&cache));
        read.unwrap().unwrap()
    };

    // With nothing closed it is the level.
    let all = open(&ClosedRegions::none(size));
    assert_eq!(all.level, whole);
    let regions = regions_of(&whole, size, &HashSet::new());
    assert_eq!(all.regions, regions);
    assert!(all.closed.is_empty());

    let closed = ClosedRegions {
        size,
        regions: BTreeSet::from([far]),
    };
    let part = open(&closed);
    assert_eq!(names(&part.level), ["Town", "Mill", "Inn"]);
    assert_eq!(part.regions, regions);
    let objects = whole["objects"].as_array().unwrap().iter();
    let order: Vec<&str> = objects.map(|it| it["id"].as_str().unwrap()).collect();
    assert_eq!(part.order, order);
    assert_eq!(part.closed.len(), 1);
    assert_eq!(
        (&part.closed[0].id, &part.closed[0].name),
        (&lamp, &"Lamp".to_owned())
    );

    // A save leaves what was not read alone, and writes what was only if it
    // changed.
    let mut split = part.split;
    assert_eq!(split.unread(), BTreeSet::from([lamp.clone()]));
    let before = files(project.folder.path());
    let saved = save(&project, &mut split, &part.level, &[]);
    assert_eq!((saved.written, saved.deleted), (0, 0));
    assert_eq!(saved.missing, [lamp.clone()]);
    assert_eq!(files(project.folder.path()), before);

    // Only the head of its file is read: the rest can be anything.
    let file = objects_folder(&project.level).join(file_of(&lamp));
    let text = std::fs::read_to_string(&file).unwrap();
    let end = text.find("\n  }").unwrap() + 4;
    std::fs::write(&file, format!("{}, <<<<<<<", &text[..end])).unwrap();
    assert_eq!(names(&open(&closed).level), ["Town", "Mill", "Inn"]);
    // What is damaged and open is for `read`, which says so.
    let none = read_in_part(&project.level, &ClosedRegions::none(size), Some(&cache));
    assert!(none.unwrap().is_none());
    std::fs::write(&file, text).unwrap();
    let some = split
        .read_some(&project.level, &BTreeSet::from([lamp]))
        .unwrap();
    assert_eq!(names(&some.level), ["Lamp"]);
    assert_eq!(split.unread().len(), 1, "until that is known");
    split.know(&some.files);
    assert!(split.unread().is_empty());
}

/// What a level that shows this one reads when it opens a region of it.
#[test]
fn only_the_files_of_the_wanted_regions_are_read() {
    let project = split_town();
    let cache = project.folder.path().join("cache/heads.json");
    let Read {
        mut level, split, ..
    } = read(&project.level).unwrap();
    change(&mut level, "Lamp")["transform"] = json!({"position": [5000.0, 0.0, 0.0]});
    change(&mut level, "Town")["transform"] = json!({"position": [1.0, 0.0, 1.0]});
    save(&project, &mut split.unwrap(), &level, &[]);
    let whole = read(&project.level).unwrap().level;
    let size = RegionSize::DEFAULT;
    let far = BTreeSet::from([size.region_at([5000.0, 0.0, 0.0])]);

    // The files of the others can be anything behind their heads.
    let file = objects_folder(&project.level).join(file_of(&id_of(&whole, "Inn")));
    let text = std::fs::read_to_string(&file).unwrap();
    let end = text.find("\n  }").unwrap() + 4;
    std::fs::write(&file, format!("{}, <<<<<<<", &text[..end])).unwrap();

    let only = read_only(&project.level, size, &far, Some(&cache)).unwrap();
    assert_eq!(names(&only.unwrap().level), ["Lamp"]);
    let other = read_only(&project.level, RegionSize::LOWEST, &far, Some(&cache));
    assert!(other.unwrap().is_none(), "regions of another size");
}

/// A copy of the level or a game reads objects too, and the editor does not have
/// what they read.
#[test]
fn a_file_that_is_read_is_only_known_when_that_is_said() {
    let project = split_town();
    let Read {
        mut level, split, ..
    } = read(&project.level).unwrap();
    let mut split = split.unwrap();
    let inn = id_of(&level, "Inn");
    let only_inn = BTreeSet::from([inn.clone()]);
    let same = split.read_some(&project.level, &only_inn).unwrap();
    assert!(split.differ(&same.files).is_empty());

    let file = objects_folder(&project.level).join(file_of(&inn));
    let text = std::fs::read_to_string(&file).unwrap();
    let theirs = text.replace("\"Inn\"", "\"Tavern\"");
    std::fs::write(&file, &theirs).unwrap();
    let some = split.read_some(&project.level, &only_inn).unwrap();
    assert_eq!(names(&some.level), ["Tavern"]);
    change(&mut level, "Inn")["locked"] = true.into();
    let saved = save(&project, &mut split, &level, &[]);
    assert_eq!(saved.conflicts, [inn.clone()]);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), theirs);

    assert_eq!(split.differ(&some.files), HashSet::from([inn]));
    split.know(&some.files);
    assert!(split.differ(&some.files).is_empty());
    let saved = save(&project, &mut split, &level, &[]);
    assert_eq!((saved.written, saved.conflicts.len()), (1, 0));
}

/// Of objects that are deleted or changed here meanwhile nothing is taken over.
#[test]
fn what_is_left_out_of_the_read_files_is_not_known() {
    let project = split_town();
    let Read { level, split, .. } = read(&project.level).unwrap();
    let split = split.unwrap();
    let [town, mill, inn, lamp] = ["Town", "Mill", "Inn", "Lamp"].map(|name| id_of(&level, name));
    let file = |id: &str| objects_folder(&project.level).join(file_of(id));
    for id in [&mill, &inn] {
        let text = std::fs::read_to_string(file(id)).unwrap();
        std::fs::write(file(id), text.replace("true", "false")).unwrap();
    }
    for id in [&town, &lamp] {
        std::fs::remove_file(file(id)).unwrap();
    }
    let ids = [&town, &mill, &inn, &lamp].map(Clone::clone);
    let mut files = split
        .read_some(&project.level, &BTreeSet::from(ids.clone()))
        .unwrap()
        .files;
    assert_eq!(split.differ(&files), HashSet::from(ids));
    files.retain(|id| id == inn || id == lamp);
    assert_eq!(
        split.differ(&files),
        HashSet::from([inn.clone(), lamp.clone()])
    );
    let mut known = split;
    known.know(&files);
    assert_eq!(known.parent_of(&mill), Some(town.as_str()), "as before");
    assert_eq!(known.parent_of(&inn), None);
    assert!(known.has(&town) && !known.has(&lamp));
}

/// What is said to have no place is open with every region closed, and so is
/// what is under it.
#[test]
fn what_has_no_place_is_in_no_region() {
    let project = split_town();
    let Read { level, split, .. } = read(&project.level).unwrap();
    let town = id_of(&level, "Town");
    let placeless = HashSet::from([town.clone()]);
    let regions = regions_of(&level, RegionSize::DEFAULT, &placeless);
    assert_eq!(
        regions.keys().collect::<Vec<_>>(),
        [&id_of(&level, "Lamp")],
        "only what stands alone is in one"
    );
    let heads = Heads {
        placeless,
        ..Heads::default()
    };
    let mut split = split.unwrap();
    let saved = split.save(&project.level, &level, &HashSet::new(), &heads);
    assert_eq!(saved.unwrap().written, 1);

    let closed = ClosedRegions {
        size: RegionSize::DEFAULT,
        regions: regions.values().copied().collect(),
    };
    let part = read_in_part(&project.level, &closed, None)
        .unwrap()
        .unwrap();
    assert_eq!(names(&part.level), ["Town", "Mill", "Inn"]);
    assert_eq!(part.regions, regions);
}

#[test]
fn a_level_says_how_large_its_regions_are() {
    let of = |set: Value| {
        let level = json!({"world_settings": {(RegionSize::KEY): set}});
        RegionSize::of(&level).metres()
    };
    assert_eq!(of(json!(100.5)), 100.5);
    assert_eq!([of(json!(63.0)), of(json!(-5))], [64.0, 64.0]);
    assert_eq!([of(json!("large")), of(Value::Null)], [512.0, 512.0]);
    assert_eq!(RegionSize::of(&json!({})), RegionSize::DEFAULT);

    let project = split_town();
    let Read {
        mut level, split, ..
    } = read(&project.level).unwrap();
    level["world_settings"][RegionSize::KEY] = json!(100.0);
    change(&mut level, "Lamp")["transform"] = json!({"position": [250.0, 0.0, -1.0]});
    save(&project, &mut split.unwrap(), &level, &[]);
    let whole = read(&project.level).unwrap().level;
    let size = RegionSize::of(&whole);
    let regions = regions_of(&whole, size, &HashSet::new());
    let far = Region { x: 2, z: -1 };
    assert_eq!(regions[&id_of(&whole, "Lamp")], far);
    assert_eq!(regions[&id_of(&whole, "Mill")], Region { x: 0, z: -1 });
    assert_eq!(size.corner(far), [200.0, -100.0]);

    let mut closed = ClosedRegions {
        size,
        regions: BTreeSet::from([far]),
    };
    let part = read_in_part(&project.level, &closed, None)
        .unwrap()
        .unwrap();
    assert_eq!(names(&part.level), ["Town", "Mill", "Inn"]);
    assert_eq!(part.regions, regions);
    // The same numbers of another size are other ground.
    closed.size = RegionSize::DEFAULT;
    let none = read_in_part(&project.level, &closed, None);
    assert!(none.unwrap().is_none());
}

/// What a head adds may follow from other files. It is written with its object,
/// and nothing is written because of it.
#[test]
fn what_a_head_adds_is_written_with_its_object() {
    let project = split_town();
    let Read {
        mut level, split, ..
    } = read(&project.level).unwrap();
    let mut split = split.unwrap();
    let head_of = |name: &str| {
        let file = file_of(&id_of(&read(&project.level).unwrap().level, name));
        object::read_head(&objects_folder(&project.level).join(file)).unwrap()
    };
    let radius = |metres: f64| Heads {
        more: Box::new(move |object| {
            let more = json!({"reach": {"House": metres}, "of": object["name"]});
            more.as_object().unwrap().clone()
        }),
        ..Heads::default()
    };
    let nothing = HashSet::new();

    // The files are from before heads had this.
    let before = files(project.folder.path());
    let saved = split.save(&project.level, &level, &nothing, &radius(0.1));
    assert_eq!(saved.unwrap(), Saved::default());
    assert_eq!(files(project.folder.path()), before);

    change(&mut level, "Inn")["visible"] = false.into();
    let saved = split.save(&project.level, &level, &nothing, &radius(0.1));
    assert_eq!(saved.unwrap().written, 1);
    let more = json!({"reach": {"House": 0.1}, "of": "Inn"});
    assert_eq!(Value::Object(head_of("Inn").more), more);
    assert!(head_of("Mill").more.is_empty());

    // An asset changed, or the plugin that knows it is not there: in this
    // session, in the next one, and in one that has only read the heads.
    let after = files(project.folder.path());
    let mut again = read(&project.level).unwrap().split.unwrap();
    let mut in_part = read_in_part(
        &project.level,
        &ClosedRegions::none(RegionSize::DEFAULT),
        None,
    )
    .unwrap()
    .unwrap()
    .split;
    for split in [&mut split, &mut again, &mut in_part] {
        for heads in [radius(7.5), Heads::default()] {
            let saved = split.save(&project.level, &level, &nothing, &heads);
            assert_eq!(saved.unwrap(), Saved::default());
        }
    }
    assert_eq!(files(project.folder.path()), after);

    change(&mut level, "Inn")["visible"] = true.into();
    let saved = split.save(&project.level, &level, &nothing, &radius(7.5));
    assert_eq!(saved.unwrap().written, 1);
    assert_eq!(head_of("Inn").more["reach"], json!({"House": 7.5}));

    // Splitting writes it for all.
    convert_to_one_file(&project.level).unwrap();
    split_into_regions(&project.level, "town.level", |_| radius(2.0)).unwrap();
    assert_eq!(head_of("Mill").more["of"], "Mill");
    assert_eq!(stamp_of(b"a"), "ca978112ca1bbdca");
}

/// What another program changed since the level was read is not written over,
/// neither by an edit nor by a deletion, until somebody says so.
#[test]
fn a_save_leaves_what_another_program_changed() {
    let project = split_town();
    let Read {
        mut level, split, ..
    } = read(&project.level).unwrap();
    let mut split = split.unwrap();
    let (inn, lamp) = (id_of(&level, "Inn"), id_of(&level, "Lamp"));
    let file = |id: &str| objects_folder(&project.level).join(file_of(id));
    let replace = |file: &Path, old: &str, new: &str| {
        let text = std::fs::read_to_string(file).unwrap();
        assert!(text.contains(old));
        std::fs::write(file, text.replace(old, new)).unwrap();
    };
    let town = id_of(&level, "Town");
    replace(&file(&inn), "\"Inn\"", "\"Tavern\"");
    replace(&file(&lamp), "\"Lamp\"", "\"Lantern\"");
    let streaming = "\"level_streaming\": true";
    replace(&project.level, streaming, "\"level_streaming\": false");
    let theirs = files(project.folder.path());

    change(&mut level, "Inn")["visible"] = false.into();
    change(&mut level, "Mill")["visible"] = false.into();
    level["world_settings"]["gravity"] = 3.into();
    let list = level["objects"].as_array_mut().unwrap();
    list.retain(|it| it["name"] != "Lamp");
    let saved = save(&project, &mut split, &level, &[&lamp]);
    let mut both = vec![inn.clone(), lamp.clone()];
    both.sort_unstable();
    assert_eq!(saved.conflicts, both);
    assert!(saved.header_conflict);
    assert_eq!((saved.written, saved.deleted), (1, 0), "the mill");
    let now = files(project.folder.path());
    let differ = theirs.iter().zip(&now).filter(|(old, new)| old != new);
    assert_eq!(differ.count(), 1);
    // It is refused again, and not only the first time.
    assert_eq!(save(&project, &mut split, &level, &[&lamp]).conflicts, both);

    split.keep(&project.level, &both).unwrap();
    split.keep_header(&project.level).unwrap();
    let saved = save(&project, &mut split, &level, &[&lamp]);
    assert_eq!((saved.written, saved.deleted), (1, 1));
    assert!(saved.conflicts.is_empty() && !saved.header_conflict);
    let kept = read(&project.level).unwrap().level;
    assert_eq!(names(&kept), ["Town", "Mill", "Inn"]);
    assert_eq!(kept["world_settings"]["gravity"], 3);

    // The file of the town is deleted, and its houses stay under it here.
    std::fs::remove_file(file(&town)).unwrap();
    change(&mut level, "Town")["locked"] = true.into();
    let refused = save(&project, &mut split, &level, &[&lamp]);
    assert_eq!(refused.conflicts, [town.clone()]);
    split.keep(&project.level, &[town]).unwrap();
    assert_eq!(save(&project, &mut split, &level, &[&lamp]).written, 1);
    assert_eq!(names(&read(&project.level).unwrap().level), names(&level));

    // It is one file now: nothing is written beside it.
    convert_to_one_file(&project.level).unwrap();
    let one = files(project.folder.path());
    change(&mut level, "Inn")["visible"] = true.into();
    let refused = split.save(&project.level, &level, &HashSet::new(), &Heads::default());
    assert!(refused.is_err());
    assert_eq!(files(project.folder.path()), one);
}

/// Another window ended in its save of an object that is edited here too. That
/// save is finished first, so it must not be written over.
#[test]
fn a_save_that_was_left_is_another_programs_change() {
    let (project, folder, mut changes) = town_and_rename();
    let Read {
        mut level, split, ..
    } = read(&project.level).unwrap();
    changes.note(&project.level, &folder).unwrap();
    let inn = id_of(&level, "Inn");
    change(&mut level, "Inn")["name"] = "Hotel".into();
    let saved = save(&project, &mut split.unwrap(), &level, &[]);
    assert_eq!(saved.conflicts, [inn]);
    let level = read(&project.level).unwrap().level;
    assert_eq!(names(&level), ["Town", "Mill", "Tavern", "Lamp"]);
}

#[test]
fn only_what_another_program_wrote_is_a_change() {
    let project = split_town();
    let Read {
        mut level, split, ..
    } = read(&project.level).unwrap();
    let mut split = split.unwrap();
    let mut stamps = Stamps::default();
    let mut look = |split: &SplitLevel| {
        let mut look = || {
            let found = split.outside(&project.level, &Touched::All, &mut stamps);
            found.unwrap()
        };
        let first = look();
        if first.look_again {
            assert!(first.deleted.is_empty(), "one look is not enough");
            return look();
        }
        first
    };
    change(&mut level, "Mill")["visible"] = false.into();
    save(&project, &mut split, &level, &[]);
    for _ in 0..2 {
        let own = look(&split);
        assert!(own.changed.is_empty() && own.deleted.is_empty() && !own.header);
    }

    // Another program renames one, deletes one and leaves one half merged.
    let (town, inn, lamp) = (
        id_of(&level, "Town"),
        id_of(&level, "Inn"),
        id_of(&level, "Lamp"),
    );
    let folder = objects_folder(&project.level);
    let file = |id: &str| folder.join(file_of(id));
    let text = std::fs::read_to_string(file(&inn)).unwrap();
    std::fs::write(file(&inn), text.replace("\"Inn\"", "\"Tavern\"")).unwrap();
    std::fs::remove_file(file(&town)).unwrap();
    std::fs::write(file(&lamp), "<<<<<<< ours").unwrap();
    let found = look(&split);
    assert_eq!(found.changed.len(), 1);
    assert_eq!(found.changed[0].descriptor.name, "Tavern");
    assert_eq!(found.deleted, [town.clone()]);
    assert_eq!(found.unreadable.len(), 1);
    assert_eq!(found.unreadable[0].0, file(&lamp));

    // The town's houses have no parent then, and still say who it was.
    let changed: Vec<&Changed> = found.changed.iter().collect();
    let mut moved = split.follow(&changed, &found.deleted);
    moved.sort_unstable();
    let mut houses = vec![inn.clone(), id_of(&level, "Mill")];
    houses.sort_unstable();
    assert_eq!(moved, houses);
    assert_eq!(split.parent_of(&inn), None);
    let after = look(&split);
    assert!(after.changed.is_empty() && after.deleted.is_empty());

    // A save that another window left is finished first.
    let mut left = Changes::default();
    let text = text.replace("\"Inn\"", "\"Hotel\"");
    left.write.insert(file_of(&inn), text);
    left.note(&project.level, &folder).unwrap();
    let found = look(&split);
    assert_eq!(found.changed.len(), 1);
    assert_eq!(found.changed[0].descriptor.name, "Hotel");
}

/// The files of closed regions are not read to find that nothing changed.
#[test]
fn a_closed_object_is_no_change_until_its_file_is_written() {
    let project = split_town();
    let level = read(&project.level).unwrap().level;
    let size = RegionSize::DEFAULT;
    let regions = regions_of(&level, size, &HashSet::new());
    let regions = regions.into_values().collect();
    let closed = ClosedRegions { size, regions };
    let part = read_in_part(&project.level, &closed, None).unwrap();
    let split = part.unwrap().split;
    let look = || {
        let found = split.outside(&project.level, &Touched::All, &mut Stamps::default());
        found.unwrap().changed.len()
    };
    assert_eq!(look(), 0);
    let file = objects_folder(&project.level).join(file_of(&id_of(&level, "Lamp")));
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("\"Lamp\"", "\"Lantern\"")).unwrap();
    assert_eq!(look(), 1);
}

/// A save of the editor's own must not cost a look at every file.
#[test]
fn a_look_checks_what_was_touched_and_what_differed_before() {
    let project = split_town();
    let Read { level, split, .. } = read(&project.level).unwrap();
    let split = split.unwrap();
    let folder = objects_folder(&project.level);
    let file = |name: &str| folder.join(file_of(&id_of(&level, name)));
    let rename = |name: &str, new: &str| {
        let text = std::fs::read_to_string(file(name)).unwrap();
        let text = text.replace(&format!("\"{name}\""), &format!("\"{new}\""));
        std::fs::write(file(name), text).unwrap();
    };
    let mut stamps = Stamps::default();
    let mut look = |touched: &[&Path]| {
        let touched = Touched::These(touched.iter().map(|it| it.to_path_buf()).collect());
        let found = split.outside(&project.level, &touched, &mut stamps);
        let found = found.unwrap();
        let mut names: Vec<_> = found.changed.into_iter().collect();
        names.sort_unstable_by(|a, b| a.descriptor.name.cmp(&b.descriptor.name));
        let names: Vec<_> = names.into_iter().map(|it| it.descriptor.name).collect();
        (names, found.deleted, found.look_again)
    };
    rename("Inn", "Tavern");
    rename("Lamp", "Lantern");
    let nothing = (Vec::new(), Vec::new(), false);
    assert_eq!(look(&[]), nothing);
    // The system may name the way to it otherwise, or only its folder.
    let inn = file("Inn");
    let part = inn.parent().unwrap().file_name().unwrap();
    let named = Path::new("elsewhere")
        .join(part)
        .join(inn.file_name().unwrap());
    assert_eq!(look(&[&named]).0, ["Tavern"]);
    let lamp = file("Lamp");
    assert_eq!(look(&[lamp.parent().unwrap()]).0, ["Lantern", "Tavern"]);
    assert_eq!(look(&[]).0, ["Lantern", "Tavern"], "still to be told");

    // Missing once, a file is being replaced; missing twice, it is deleted.
    let mill = file("Mill");
    let text = std::fs::read(&mill).unwrap();
    std::fs::remove_file(&mill).unwrap();
    let missing = look(&[&mill]);
    assert_eq!((missing.1, missing.2), (Vec::new(), true));
    std::fs::write(&mill, text).unwrap();
    assert_eq!(look(&[]).1, Vec::<String>::new());
    std::fs::remove_file(&mill).unwrap();
    assert!(look(&[&mill]).2);
    assert_eq!(look(&[]).1, [id_of(&level, "Mill")]);
}

/// Two people paste the same object, and one of them deletes it again.
#[test]
fn an_object_added_on_both_sides_stays_as_the_other_one_has_it() {
    let project = split_town();
    let level = read(&project.level).unwrap().level;
    let mut mine = read(&project.level).unwrap().split.unwrap();
    let mut theirs = mine.clone();
    let with = |name: &str| {
        let mut level = level.clone();
        let objects = level["objects"].as_array_mut().unwrap();
        objects.push(object("well", name, None));
        level
    };
    save(&project, &mut theirs, &with("Fountain"), &[]);
    let there = read(&project.level).unwrap().level;
    let refused = save(&project, &mut mine, &with("Well"), &[]);
    assert_eq!(refused.conflicts, ["well"]);
    let saved = save(&project, &mut mine, &level, &["well"]);
    assert!(saved.conflicts.is_empty());
    assert_eq!(read(&project.level).unwrap().level, there);
    assert_eq!(names(&there).last(), Some(&"Fountain"));
}

/// Another process goes on with a level after a save that failed.
#[test]
fn what_is_known_of_the_files_can_be_handed_over() {
    let project = split_town();
    let mut split = read(&project.level).unwrap().split.unwrap();
    let may_be = [None, Some(None), Some(Some([7; 32]))];
    for (known, maybe) in split.objects.values_mut().zip(may_be) {
        known.maybe = maybe;
    }
    let text = serde_json::to_string(&split).unwrap();
    let read: SplitLevel = serde_json::from_str(&text).unwrap();
    assert_eq!(read.objects.len(), split.objects.len());
    for (id, known) in &split.objects {
        let read = &read.objects[id];
        assert_eq!((read.hash, read.maybe), (known.hash, known.maybe));
        assert_eq!(read.parent, known.parent);
    }
    assert_eq!(read.header, split.header);
}

/// The files of a level in one file, as its text and as [`read`] gives it.
fn one_file(text: &str) -> (tempfile::TempDir, PathBuf, Read) {
    let folder = tempfile::tempdir().unwrap();
    let level = folder.path().join("town.level");
    std::fs::write(&level, text).unwrap();
    let read = read(&level).unwrap();
    (folder, level, read)
}

#[test]
fn a_level_in_order_is_read_as_it_is() {
    let text = town().to_string();
    let (_folder, level, read) = one_file(&text);
    assert_eq!((read.level, read.problems), (town(), Vec::new()));
    assert_eq!(read_text(&level).unwrap(), text);
}

#[test]
fn parents_come_before_what_is_under_them() {
    let mut mixed = town();
    let town_first = mixed["objects"].as_array_mut().unwrap();
    town_first.insert(0, object("deep", "Cup", Some("object_2")));
    let first = town_first.remove(1);
    town_first.push(first);
    let (_folder, level, read) = one_file(&mixed.to_string());
    assert!(read.problems.is_empty());
    // What is under one parent keeps the file's order.
    let ordered = ["Lamp", "Town", "Mill", "Inn", "Cup"];
    assert_eq!(names(&read.level), ordered);
    // Loaders that take the text have the same.
    let text: Value = serde_json::from_str(&read_text(&level).unwrap()).unwrap();
    assert_eq!(text, read.level);
}

#[test]
fn an_object_without_its_parent_or_under_itself_is_at_the_top() {
    let mut torn = town();
    torn["objects"] = json!([
        object("a", "A", Some("b")),
        object("b", "B", Some("a")),
        object("c", "C", Some("gone")),
        object("d", "D", Some("c")),
    ]);
    let (_folder, _, read) = one_file(&torn.to_string());
    assert_eq!(names(&read.level), ["A", "B", "C", "D"]);
    let parents = ["A", "B", "C", "D"].map(|name| named(&read.level, name)["parent"].clone());
    assert_eq!(parents, [json!(null), json!("a"), json!(null), json!("c")]);
    let ring = Problem::UnderItself {
        id: "a".into(),
        parent: "b".into(),
    };
    let lost = Problem::NoParent {
        id: "c".into(),
        parent: "gone".into(),
    };
    assert_eq!(read.problems, [ring, lost]);
}

#[test]
fn objects_with_the_same_id_get_their_own() {
    let record = |light: u32| {
        json!([{"class_name": "Lamp", "enabled": true,
                "data": {"__instance_id": format!("{:032x}", 5), "light": light}}])
    };
    // As text: a JSON value has one entry for a key.
    let text = format!(
        r#"{{"version":"2.3","objects":[{},{},{}],"components":{{"x":{},"x":{}}}}}"#,
        object("x", "One", None),
        object("x", "Two", None),
        object("x", "One", None),
        record(1),
        record(2),
    );
    let (_folder, level, first) = one_file(&text);
    // The third has the components of the second, so it is no copy of the first.
    assert_eq!(names(&first.level), ["One", "Two", "One"]);
    let ids: HashSet<&str> = {
        let objects = first.level["objects"].as_array().unwrap().iter();
        objects.map(|it| it["id"].as_str().unwrap()).collect()
    };
    assert_eq!(ids.len(), 3);
    let of = |id: &str| &first.level["components"][id][0]["data"];
    assert_eq!(of("x")["light"], 1);
    let two = id_of(&first.level, "Two");
    assert_eq!(of(&two)["light"], 2);
    let instances: HashSet<_> = ids
        .iter()
        .map(|id| of(id)["__instance_id"].as_str())
        .collect();
    assert_eq!(instances.len(), 3);
    assert!(instances
        .iter()
        .all(|id| id.is_some_and(|id| id.len() == 32)));
    assert_eq!(first.problems.len(), 2);
    // A saved game or another machine names them the same.
    assert_eq!(read(&level).unwrap().level, first.level);
}

/// A merge can bring the same object in twice.
#[test]
fn an_exact_copy_is_left_out() {
    let mut doubled = town();
    let objects = doubled["objects"].as_array_mut().unwrap();
    objects.push(objects[3].clone());
    let (_folder, _, read) = one_file(&doubled.to_string());
    assert_eq!((read.level, read.problems), (town(), Vec::new()));
}

#[test]
fn a_level_that_was_mixed_up_is_split_whole() {
    let mut mixed = town();
    mixed["objects"].as_array_mut().unwrap().reverse();
    let (_folder, level, _) = one_file(&mixed.to_string());
    let done = split_into_regions(&level, "town.level", |_| Heads::default()).unwrap();
    assert_eq!(done.objects, 4);
    assert!(read(&level).unwrap().problems.is_empty());
}

#[test]
fn a_save_in_one_file_does_not_replace_another_programs() {
    let (_folder, level, read) = one_file(&town().to_string());
    let mine = town_with_tavern();
    let known = read.file.unwrap();
    // Version control may write other line ends.
    let text = serde_json::to_string_pretty(&town()).unwrap();
    std::fs::write(&level, &text).unwrap();
    let theirs = file_version(&level).unwrap().unwrap();
    let saved = save_one_file(&level, &mine, Some(&known)).unwrap();
    assert_eq!(saved, SavedOneFile::Changed(theirs.clone()));
    assert_eq!(std::fs::read_to_string(&level).unwrap(), text);

    std::fs::write(&level, text.replace('\n', "\r\n")).unwrap();
    let saved = save_one_file(&level, &mine, Some(&theirs)).unwrap();
    let now = file_version(&level).unwrap().unwrap();
    assert_eq!(saved, SavedOneFile::Saved(now.clone()));
    // Deleted: nothing of anybody's is lost.
    std::fs::remove_file(&level).unwrap();
    assert_eq!(file_version(&level).unwrap(), None);
    let saved = save_one_file(&level, &town().to_string().into_bytes(), Some(&now)).unwrap();
    assert!(matches!(saved, SavedOneFile::Saved(_)));
}

/// A split level that an earlier build wrote.
fn stored_town() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/fixtures/split_3_0")
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_folder(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

/// When this fails, levels that people have no longer open, or open without something. The files
/// stay as they are.
#[test]
fn a_split_level_of_an_earlier_build_is_read_whole_and_saved_unchanged() {
    // Reading takes a lock beside the level.
    let folder = tempfile::tempdir().unwrap();
    copy_folder(&stored_town(), folder.path());
    let before = files(folder.path());
    assert_eq!(before.len(), 5, "a header and 4 objects");
    let level = folder.path().join("town.level");
    let was = read(&level).unwrap();
    assert!(was.problems.is_empty(), "{:?}", was.problems);

    let town = town();
    assert_eq!(names(&was.level), ["Town", "Mill", "Inn", "Lamp"]);
    let id = |name| id_of(&was.level, name);
    for (name, parent) in [("Mill", "Town"), ("Inn", "Town")] {
        assert_eq!(named(&was.level, name)["parent"], id(parent).as_str());
    }
    for name in ["Town", "Mill", "Inn", "Lamp"] {
        for field in ["transform", "object_type", "visible", "locked", "props"] {
            assert_eq!(
                named(&was.level, name)[field],
                named(&town, name)[field],
                "{name} {field}"
            );
        }
    }
    assert_eq!(
        was.level["components"][id("Inn")],
        town["components"]["object_2"]
    );
    assert_eq!(
        was.level["components"][id("Lamp")][0]["data"],
        json!({"lights": [id("Inn")], "label": "Inn"})
    );
    let settings = &was.level["world_settings"];
    assert_eq!(settings["player_start"], id("Lamp").as_str());
    assert_eq!(settings["level_streaming"], true);

    // A save of the same level writes no file, so an update of the engine is no change to all
    // files of a project in version control.
    let project = Project { folder, level };
    let mut split = was.split.unwrap();
    let saved = save(&project, &mut split, &was.level, &[]);
    assert_eq!((saved.written, saved.deleted), (0, 0), "{saved:?}");
    assert_eq!(files(project.folder.path()), before);
}

#[test]
#[ignore = "writes into the repository; run it after changing SPLIT_VERSION, with a new folder"]
fn write_the_split_level() {
    if !stored_town().exists() {
        copy_folder(split_town().folder.path(), &stored_town());
    }
}

/// A level file damaged in any way is read or refused, never a crash, and a
/// level that is read can be written and read again as itself.
#[test]
fn a_damaged_level_file_never_crashes_the_reader() {
    let folder = tempfile::tempdir().unwrap();
    let level = folder.path().join("town.level");
    let whole = town_with_tavern();
    let mut state = fuzz_seed();
    for round in 0..1500 {
        std::fs::write(&level, damaged(&whole, &mut state)).unwrap();
        let Ok(first) = read(&level) else { continue };
        std::fs::write(&level, first.level.to_string()).unwrap();
        let second = read(&level).unwrap_or_else(|e| panic!("round {round}: {e}"));
        assert_eq!(sorted(&second.level), sorted(&first.level), "round {round}");
    }
}

/// `bytes` damaged in a way `state` chooses: cut short, a few bits flipped, or
/// a run of it overwritten.
fn damaged(bytes: &[u8], state: &mut u64) -> Vec<u8> {
    let mut next = |below: usize| {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        (*state % below.max(1) as u64) as usize
    };
    let mut bytes = bytes.to_vec();
    match next(3) {
        0 => bytes.truncate(next(bytes.len())),
        1 => {
            for _ in 0..=next(4) {
                let at = next(bytes.len());
                bytes[at] ^= 1 << next(8);
            }
        }
        _ => {
            let at = next(bytes.len());
            let end = (at + 1 + next(16)).min(bytes.len());
            let with = next(256) as u8;
            bytes[at..end].fill(with);
        }
    }
    bytes
}

/// The seed of the damage: `PULSAR_FUZZ_SEED`, printed so a failure can be run again.
fn fuzz_seed() -> u64 {
    let seed = std::env::var("PULSAR_FUZZ_SEED")
        .ok()
        .and_then(|seed| seed.parse().ok())
        .filter(|seed| *seed != 0)
        .unwrap_or(0x9e37_79b9_7f4a_7c15);
    println!("rerun with PULSAR_FUZZ_SEED={seed}");
    seed
}
