//! A level with one file per object, opened, edited and saved in the editor.

use std::path::{Path, PathBuf};

use engine_backend::scene::new_scene;
use pulsar_class::ClassRegistry;

use crate::scene_edit::level_io::{self, load_from_file, save_to_file, snapshot_level};
use crate::scene_edit::objects::{
    add_folder, duplicate_object, get_all_objects, remove_object, reparent_object, set_name,
    set_visible,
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
    let scene = new_scene();
    let world = &mut scene.write().world;
    let town = add_folder(world, "Town", None);
    add_folder(world, "Mill", Some(town.clone()));
    add_folder(world, "Inn", Some(town));
    add_folder(world, "Lamp", None);
    let path = folder.join("town.level");
    save_to_file(world, &path).unwrap();
    level_files::split_into_regions(&path, "town.level", &|_, _| {}).unwrap();
    path
}

#[test]
fn an_edit_writes_the_files_of_what_it_changed() {
    let folder = tempfile::tempdir().unwrap();
    let path = town(folder.path());
    let scene = new_scene();
    let world = &mut scene.write().world;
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
    assert!(reparent_object(world, &mill, Some(new)));
    save(world, &path);

    let again = new_scene();
    let again = &mut again.write().world;
    load_from_file(again, &path).unwrap();
    assert_eq!(names(again), names(world));
    let copy = duplicate_object(again, &inn).unwrap();
    assert!(level_files::is_unique_id(&copy), "{copy}");
}

#[test]
fn a_copy_is_one_file_and_save_as_is_split() {
    let folder = tempfile::tempdir().unwrap();
    let path = town(folder.path());
    let scene = new_scene();
    let world = &mut scene.write().world;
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
