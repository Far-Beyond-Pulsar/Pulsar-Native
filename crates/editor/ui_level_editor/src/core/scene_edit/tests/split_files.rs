//! A level with one file per object, opened, edited and saved in the editor.

use std::path::{Path, PathBuf};

use engine_backend::scene::new_scene;
use pulsar_class::ClassRegistry;

use crate::scene_edit::level_io::{self, load_from_file, save_to_file, snapshot_level};
use crate::scene_edit::objects::{
    add_folder, add_object, duplicate_object, get_all_objects, get_load_range, get_object,
    remove_object, reparent_object, set_load_range, set_name, set_visible, update_object,
};
use crate::scene_edit::split_files::files_of;

/// What the editor's Save does.
fn save(world: &pulsar_scenedb::World, path: &Path) {
    let registry = ClassRegistry::default();
    let mut snapshot = snapshot_level(world, &registry, None, Default::default());
    snapshot.split = files_of(world);
    level_io::write_level(snapshot, path).unwrap();
}

fn object_files(level: &Path) -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    for part in std::fs::read_dir(level_files::objects_folder(level)).unwrap() {
        let part = part.unwrap().path();
        // The journal of a save.
        if !part.is_dir() {
            continue;
        }
        for file in std::fs::read_dir(part).unwrap() {
            let file = file.unwrap().path();
            let text = std::fs::read_to_string(&file).unwrap();
            files.push((file, text));
        }
    }
    files.sort();
    files
}

fn names(world: &pulsar_scenedb::World) -> Vec<String> {
    get_all_objects(world)
        .into_iter()
        .map(|it| it.name)
        .collect()
}

fn id_of(world: &pulsar_scenedb::World, name: &str) -> String {
    let mut all = get_all_objects(world).into_iter();
    all.find(|it| it.name == name).unwrap().id
}

/// A split level of `Town` with `Mill` and `Inn`, and `Lamp`.
fn town(folder: &Path) -> PathBuf {
    let mut scene = new_scene();
    let world = &mut scene.world;
    let town = add_folder(world, "Town", None);
    add_folder(world, "Mill", Some(town.clone()));
    add_folder(world, "Inn", Some(town));
    add_folder(world, "Lamp", None);
    let path = folder.join("town.level");
    save_to_file(world, &path).unwrap();
    level_files::split_into_regions(&path, "town.level", |_| level_files::Heads::default())
        .unwrap();
    path
}

#[test]
fn an_edit_writes_the_files_of_what_it_changed() {
    let folder = tempfile::tempdir().unwrap();
    let path = town(folder.path());
    let mut scene = new_scene();
    let world = &mut scene.world;
    load_from_file(world, &path).unwrap();
    assert_eq!(names(world), ["Town", "Mill", "Inn", "Lamp"]);

    // The first save fills in what the editor adds; from then on nothing.
    save(world, &path);
    let before = object_files(&path);
    save(world, &path);
    assert_eq!(object_files(&path), before);

    let (mill, inn, lamp) = (
        id_of(world, "Mill"),
        id_of(world, "Inn"),
        id_of(world, "Lamp"),
    );
    assert!(set_visible(world, &inn, false));
    assert!(remove_object(world, &lamp));
    let new = add_folder(world, "Well", None);
    assert!(level_files::is_unique_id(&new), "{new} is unique by itself");
    save(world, &path);
    let after = object_files(&path);
    let same = after.iter().filter(|file| before.contains(file)).count();
    assert_eq!((before.len(), after.len(), same), (4, 4, 2));

    // A rename of a folder does not touch what is in it.
    let town = id_of(world, "Town");
    assert!(set_name(world, &town, "City".into()));
    save(world, &path);
    let same = object_files(&path)
        .iter()
        .filter(|file| after.contains(file))
        .count();
    assert_eq!(same, 3);
    assert!(reparent_object(world, &mill, Some(new)).is_some());
    save(world, &path);

    let mut again = new_scene();
    let again = &mut again.world;
    load_from_file(again, &path).unwrap();
    assert_eq!(names(again), names(world));
    let copy = duplicate_object(again, &inn).unwrap();
    assert!(level_files::is_unique_id(&copy), "{copy}");
}

/// An object that a failed save wrote is taken back before the next one.
#[test]
fn a_save_after_a_failed_one_leaves_nothing_of_it() {
    let folder = tempfile::tempdir().unwrap();
    let path = town(folder.path());
    let mut scene = new_scene();
    let world = &mut scene.world;
    load_from_file(world, &path).unwrap();
    save(world, &path);
    let well = add_folder(world, "Well", None);
    let object = get_object(world, &well).unwrap();
    save(world, &path);
    let mut files = object_files(&path).into_iter();
    let (file, _) = files.find(|(_, text)| text.contains("\"Well\"")).unwrap();
    assert!(remove_object(world, &well));
    save(world, &path);
    assert!(!file.exists());

    // It comes back, and a folder is where its file was.
    add_object(world, object, None);
    std::fs::create_dir_all(file.join("in the way")).unwrap();
    let mut snapshot = snapshot_level(world, &ClassRegistry::default(), None, Default::default());
    snapshot.split = files_of(world);
    assert!(level_io::write_level(snapshot, &path).is_err());
    std::fs::remove_dir_all(&file).unwrap();

    assert!(remove_object(world, &well));
    save(world, &path);
    assert_eq!(object_files(&path).len(), 4);
}

/// Somebody pulls while the level is open, and saves an edit of the same object.
#[test]
fn a_save_says_what_it_left_out_and_what_to_do() {
    let folder = tempfile::tempdir().unwrap();
    let path = town(folder.path());
    let open = || {
        let mut scene = new_scene();
        load_from_file(&mut scene.world, &path).unwrap();
        scene
    };
    save(&open().world, &path);
    let (mut mine, mut theirs) = (open(), open());
    let inn = id_of(&mine.world, "Inn");
    let lamp = id_of(&mine.world, "Lamp");
    let mill = id_of(&mine.world, "Mill");
    for id in [&inn, &lamp] {
        assert!(set_visible(&mut theirs.world, id, false));
    }
    save(&theirs.world, &path);

    assert!(set_name(&mut mine.world, &inn, "Tavern".into()));
    assert!(remove_object(&mut mine.world, &lamp));
    assert!(set_name(&mut mine.world, &mill, "Windmill".into()));
    // Twice: the first one must not make the others' files its own.
    for _ in 0..2 {
        let mut snapshot = snapshot_level(
            &mine.world,
            &ClassRegistry::default(),
            None,
            Default::default(),
        );
        snapshot.split = files_of(&mine.world);
        let error = level_io::write_level(snapshot, &path).unwrap_err();
        for text in [
            "\"Tavern\", an object you deleted",
            "Save As",
            "open the level again",
        ] {
            assert!(error.contains(text), "{error}");
        }
    }
    assert_eq!(names(&open().world), ["Town", "Windmill", "Inn", "Lamp"]);

    let other = folder.path().join("other.level");
    save(&mine.world, &other);
    let mut kept = new_scene();
    load_from_file(&mut kept.world, &other).unwrap();
    assert_eq!(names(&kept.world), ["Town", "Windmill", "Tavern"]);
}

#[test]
fn a_load_range_is_kept_in_the_file_of_its_object() {
    let folder = tempfile::tempdir().unwrap();
    let path = town(folder.path());
    let mut scene = new_scene();
    let world = &mut scene.world;
    load_from_file(world, &path).unwrap();
    save(world, &path);
    let before = object_files(&path);

    let inn = id_of(world, "Inn");
    assert_eq!(get_load_range(world, &inn).unwrap(), "");
    let mut object = get_object(world, &inn).unwrap();
    assert!(set_load_range(&mut object, " 2000 "));
    assert!(!set_load_range(&mut object, "2000"), "it is the same");
    assert!(update_object(world, object));
    save(world, &path);
    let after = object_files(&path);
    let same = after.iter().filter(|file| before.contains(file)).count();
    assert_eq!((before.len(), after.len(), same), (4, 4, 3));
    let (index, _) = level_files::Index::open(&path, None).unwrap();
    let props = &index.get(&inn).unwrap().more["props"];
    assert_eq!(*props, serde_json::json!({ "load_range": 2000.0 }));

    // One file and back.
    level_files::convert_to_one_file(&path).unwrap();
    level_files::split_into_regions(&path, "town.level", |_| Default::default()).unwrap();
    let mut again = new_scene();
    let again = &mut again.world;
    load_from_file(again, &path).unwrap();
    let inn = id_of(again, "Inn");
    assert_eq!(get_load_range(again, &inn).unwrap(), "2000");
    let mill = id_of(again, "Mill");
    assert_eq!(get_load_range(again, &mill).unwrap(), "");

    for typed in ["", "-5", "0", "inf", "NaN", "far"] {
        let mut object = get_object(again, &inn).unwrap();
        assert!(set_load_range(&mut object, typed), "{typed:?} is no range");
        assert!(!object.props.contains_key("load_range"));
    }
}

#[test]
fn a_copy_is_one_file_and_save_as_is_split() {
    let folder = tempfile::tempdir().unwrap();
    let path = town(folder.path());
    let mut scene = new_scene();
    let world = &mut scene.world;
    load_from_file(world, &path).unwrap();
    let copy = folder.path().join("copy.level");
    save_to_file(world, &copy).unwrap();
    assert!(!level_files::objects_folder(&copy).exists());

    let other = folder.path().join("other.level");
    save(world, &other);
    let before = object_files(&path);
    let lamp = id_of(world, "Lamp");
    assert!(remove_object(world, &lamp));
    save(world, &other);
    assert_eq!(object_files(&other).len(), 3);
    assert_eq!(object_files(&path), before, "it is another level now");

    // Over a level that is there: nothing of that one is left.
    save(world, &path);
    assert_eq!(object_files(&path).len(), 3);

    // A level in one file opened after it is saved as one.
    load_from_file(world, &copy).unwrap();
    assert!(files_of(world).is_none());
}

#[test]
fn a_level_in_one_file_leaves_no_objects_of_the_one_it_replaces() {
    let folder = tempfile::tempdir().unwrap();
    let path = town(folder.path());
    save_to_file(&new_scene().world, &path).unwrap();
    assert!(!level_files::objects_folder(&path).exists());
}

/// Every file in the folder is an object of the level at its next open.
#[test]
fn a_level_is_not_split_into_a_folder_with_other_objects() {
    let folder = tempfile::tempdir().unwrap();
    let path = town(folder.path());
    let mut scene = new_scene();
    let world = &mut scene.world;
    load_from_file(world, &path).unwrap();
    let other = folder.path().join("other.level");
    let left = level_files::objects_folder(&other);
    std::fs::create_dir_all(left.join("00")).unwrap();
    std::fs::write(left.join("00/old.object"), "{}").unwrap();
    let mut snapshot = snapshot_level(world, &ClassRegistry::default(), None, Default::default());
    snapshot.split = files_of(world);
    let error = level_io::write_level(snapshot, &other).unwrap_err();
    assert!(error.contains("other.objects"), "{error}");
    assert!(!other.exists());

    std::fs::remove_file(left.join("00/old.object")).unwrap();
    save(world, &other);
    assert_eq!(object_files(&other).len(), 4);
}

/// The engine picks the sizes of its cells; only a split one streams at once.
#[test]
fn a_new_level_has_automatic_sizes_and_streams_only_when_split() {
    use engine_backend::scene::level_streaming::StreamingSettings;
    for split in [false, true] {
        let level = level_io::prepare_new_level_for_hydration(None, split).unwrap();
        let settings = serde_json::to_value(&level.world_settings).unwrap();
        for key in [
            StreamingSettings::CELL_SIZE_KEY,
            StreamingSettings::LOAD_RANGE_KEY,
        ] {
            assert_eq!(settings[key], StreamingSettings::AUTO);
        }
        assert_eq!(StreamingSettings::is_on(&settings), split);
    }
}

/// Two new levels from the same content are split from their first save on, and
/// share no object; without the setting a new level is one file.
#[test]
fn a_new_level_can_start_split() {
    let folder = tempfile::tempdir().unwrap();
    let mut scene = new_scene();
    let floor = add_folder(&mut scene.world, "Floor", None);
    let child = add_folder(&mut scene.world, "Box", Some(floor.clone()));
    let template = folder.path().join("template.level");
    save_to_file(&scene.world, &template).unwrap();
    let content = std::fs::read(&template).unwrap();
    let make = |name: &str, split: bool| {
        let path = folder.path().join(name);
        let content = Some(content.clone());
        let mut prepared = level_io::prepare_new_level_for_hydration(content, split).unwrap();
        assert_eq!(prepared.world_settings.is_split(), split);
        let mut scene = new_scene();
        let registry = ClassRegistry::default();
        level_io::hydrate(&mut scene.world, &mut prepared, &registry, &mut |_| {});
        assert_eq!(names(&scene.world), ["Floor", "Box"]);
        save(&scene.world, &path);
        let mut ids: Vec<_> = get_all_objects(&scene.world)
            .into_iter()
            .map(|it| it.id)
            .collect();
        ids.sort();
        (path, ids)
    };
    let (one, ids) = make("one.level", true);
    let (two, others) = make("two.level", true);
    assert_eq!(object_files(&one).len(), 2);
    assert_eq!(object_files(&two).len(), 2);
    assert!(ids.iter().all(|id| !others.contains(id)));
    let mut again = new_scene();
    load_from_file(&mut again.world, &one).unwrap();
    assert_eq!(names(&again.world), ["Floor", "Box"]);

    let (whole, ids) = make("whole.level", false);
    assert!(!level_files::objects_folder(&whole).exists());
    let mut expected = [floor, child];
    expected.sort();
    assert_eq!(ids, expected);
}

/// What streaming reads of an object is at the head of its file.
#[test]
fn a_head_says_that_an_object_is_always_loaded() {
    use engine_backend::scene::level_streaming::ALWAYS_LOADED_PROP;
    let folder = tempfile::tempdir().unwrap();
    let path = town(folder.path());
    let mut scene = new_scene();
    let world = &mut scene.world;
    load_from_file(world, &path).unwrap();
    let mut inn = get_object(world, &id_of(world, "Inn")).unwrap();
    let id = inn.id.clone();
    inn.props.insert(ALWAYS_LOADED_PROP.to_owned(), true.into());
    assert!(update_object(world, inn));
    save(world, &path);
    let (index, _) = level_files::Index::open(&path, None).unwrap();
    let props = &index.get(&id).unwrap().more["props"];
    assert_eq!(*props, serde_json::json!({ ALWAYS_LOADED_PROP: true }));
}

/// Two frames with one key are refused by name when the level opens, whichever
/// files they are in.
#[test]
fn two_frames_with_one_key_do_not_open() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("sky.level");
    // Two ids with one FNV-1a hash.
    let frames = [
        ("8yn0iYCKYHlIj4-BwPqk", "Earth", 0.0),
        ("GReLUrM4wMqfg9yzV3KQ", "Mars", 5000.0),
    ];
    let objects = frames.map(|(id, name, x)| {
        serde_json::json!({
            "id": id, "name": name, "object_type": "Folder", "parent": null,
            "transform": {"position": [x, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]},
            "visible": true, "locked": false, "children": [], "scene_path": "",
            "props": {"rigid_frame": true},
        })
    });
    let level = serde_json::json!({
        "version": "2.3", "objects": objects, "components": {}, "metadata": {},
    });
    std::fs::write(&path, level.to_string()).unwrap();
    for split in [false, true] {
        if split {
            // Not converted, which would give them other ids.
            let mut files = level_files::SplitLevel::default();
            let heads = level_files::Heads::default();
            files
                .save(&path, &level, &Default::default(), &heads)
                .unwrap();
            assert_eq!(object_files(&path).len(), 2);
        }
        let mut scene = new_scene();
        let error = load_from_file(&mut scene.world, &path).unwrap_err();
        let error = format!("{error:#}");
        assert!(error.contains("Earth") && error.contains("Mars"), "{error}");
    }
}

/// What the user is told when a level does not open: which file, and why.
#[test]
fn a_level_that_cannot_be_read_says_which_file_and_why() {
    let dir = tempfile::tempdir().unwrap();
    let gone = dir.path().join("gone.level");
    let not_json = dir.path().join("torn.level");
    std::fs::write(&not_json, "{").unwrap();
    let no_level = dir.path().join("odd.level");
    std::fs::write(&no_level, r#"{"version": "2.0", "objects": 1}"#).unwrap();

    let told = |path: &Path| {
        let error = load_from_file(&mut new_scene().world, path).unwrap_err();
        format!("{error:#}")
    };
    for (path, cause) in [
        (&gone, "os error"),
        (&not_json, "EOF while parsing"),
        (&no_level, "invalid type"),
    ] {
        let error = told(path);
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(error.contains(name) && error.contains(cause), "{error}");
    }
}
