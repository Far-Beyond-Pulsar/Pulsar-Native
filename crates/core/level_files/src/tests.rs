use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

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
    let converted = split_into_regions(&level, "town.level", |_| HashSet::new()).unwrap();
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
        .save(&project.level, level, &deleted, &|_, _| {})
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
    let again = split_into_regions(&project.level, "town.level", |_| HashSet::new()).unwrap();
    assert!(again.ids.is_empty(), "the ids are unique now");
    assert_eq!(files(project.folder.path()), split);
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
    let failed = split.save(&project.level, &level, &HashSet::new(), &|_, _| {});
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
    let failed = split.save(&project.level, &level, &HashSet::new(), &|_, _| {});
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
        let failed = split.save(&project.level, level, &deleted, &|_, _| {});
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
        drop(split_into_regions(&path, "large.level", |_| HashSet::new()).unwrap())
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
            .save(&path, &level, &HashSet::new(), &|_, _| {})
            .unwrap();
        assert_eq!(saved.written, 1);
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
        split.save(&path, &level, &nothing, &|_, _| {}).unwrap();

        let regions = regions_of(&level, &HashSet::new());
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
            split.save(&path, &level, &nothing, &|_, _| {}).unwrap();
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
    let far = Region::of([5000.0, 0.0, 0.0]);
    let open = |closed: &BTreeSet<Region>| {
        let read = read_in_part(&project.level, closed, Some(&cache));
        read.unwrap().unwrap()
    };

    // With nothing closed it is the level.
    let all = open(&BTreeSet::new());
    assert_eq!(all.level, whole);
    let regions = regions_of(&whole, &HashSet::new());
    assert_eq!(all.regions, regions);
    assert!(all.closed.is_empty());

    let closed = BTreeSet::from([far]);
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
    let none = read_in_part(&project.level, &BTreeSet::new(), Some(&cache));
    assert!(none.unwrap().is_none());
    std::fs::write(&file, text).unwrap();
    let some = split.read_some(&project.level, &BTreeSet::from([lamp]));
    assert_eq!(names(&some.unwrap().level), ["Lamp"]);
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

/// What is said to have no place is open with every region closed, and so is
/// what is under it.
#[test]
fn what_has_no_place_is_in_no_region() {
    let project = split_town();
    let Read { level, split, .. } = read(&project.level).unwrap();
    let town = id_of(&level, "Town");
    let placeless = HashSet::from([town.clone()]);
    let regions = regions_of(&level, &placeless);
    assert_eq!(
        regions.keys().collect::<Vec<_>>(),
        [&id_of(&level, "Lamp")],
        "only what stands alone is in one"
    );
    let describe = |_: &Value, head: &mut Descriptor| head.placeless = head.id == town;
    let mut split = split.unwrap();
    let saved = split.save(&project.level, &level, &HashSet::new(), &describe);
    assert_eq!(saved.unwrap().written, 1);

    let closed = regions.values().copied().collect();
    let part = read_in_part(&project.level, &closed, None)
        .unwrap()
        .unwrap();
    assert_eq!(names(&part.level), ["Town", "Mill", "Inn"]);
    assert_eq!(part.regions, regions);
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
    let refused = split.save(&project.level, &level, &HashSet::new(), &|_, _| {});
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
    let closed = regions_of(&level, &HashSet::new()).into_values().collect();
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
