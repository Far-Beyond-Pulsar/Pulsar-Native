//! Levels across editor versions: the copy kept before a class older editors cannot read is
//! first saved into a level, and components of classes this build does not register, which a
//! level loads with and saves as they were.

use std::path::{Path, PathBuf};

use engine_backend::scene::{new_scene, ObjectType, SceneWorldExt};
use installed_plugins as _;
use serde_json::{json, Value};

use super::super::{components, level_io, objects, split_files, SceneObjectData};

fn object(name: &str) -> SceneObjectData {
    SceneObjectData {
        id: String::new(),
        name: name.to_string(),
        object_type: ObjectType::Empty,
        transform: Default::default(),
        visible: true,
        locked: false,
        parent: None,
        children: Vec::new(),
        scene_path: String::new(),
        props: Default::default(),
        component_instances: None,
    }
}

fn backup_of(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap().to_os_string();
    name.push(".bak");
    path.with_file_name(name)
}

#[test]
fn the_first_save_that_adds_a_foliage_volume_keeps_one_copy_of_the_level() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("forest.level");
    let backup = backup_of(&path);
    let mut scene = new_scene();
    let world = &mut scene.world;
    // An object that merely carries the class's name is no reason to copy.
    let id = objects::add_object(world, object("FoliageVolume"), None);
    components::add_component_value(world, &id, "LightComponent", None);
    level_io::save_to_file(world, &path).unwrap();
    level_io::save_to_file(world, &path).unwrap();
    assert!(!backup.exists(), "nothing an older editor cannot read");

    let before = std::fs::read(&path).unwrap();
    assert!(components::add_component_value(world, &id, "FoliageVolume", None).is_some());
    level_io::save_to_file(world, &path).unwrap();
    assert_eq!(
        std::fs::read(&backup).unwrap(),
        before,
        "the level as it was"
    );

    level_io::save_to_file(world, &path).unwrap();
    assert_eq!(
        std::fs::read(&backup).unwrap(),
        before,
        "one copy, the first"
    );
    std::fs::remove_file(&backup).unwrap();
    level_io::save_to_file(world, &path).unwrap();
    assert!(!backup.exists(), "the file already needs the newer editor");

    // A new file has nothing to keep.
    let fresh = dir.path().join("fresh.level");
    level_io::save_to_file(world, &fresh).unwrap();
    assert!(!backup_of(&fresh).exists());
}

/// Its header has no objects, so a copy of it would keep nothing.
#[test]
fn a_split_level_is_not_copied_before_a_newer_class_comes_in() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("forest.level");
    let mut scene = new_scene();
    let world = &mut scene.world;
    objects::add_object(world, object("Trees"), None);
    level_io::save_to_file(world, &path).unwrap();
    level_files::split_into_regions(&path, "forest.level", |_| Default::default()).unwrap();
    level_io::load_from_file(world, &path).unwrap();
    let id = objects::get_all_objects(world)[0].id.clone();
    assert!(components::add_component_value(world, &id, "FoliageVolume", None).is_some());
    let registry = Default::default();
    let mut snapshot = level_io::snapshot_level(world, &registry, None, Default::default());
    snapshot.split = split_files::files_of(world);
    level_io::write_level(snapshot, &path).unwrap();
    assert!(!backup_of(&path).exists());
}

#[test]
fn a_level_with_an_unknown_component_loads_and_saves_it_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.level");
    let mut scene = new_scene();
    let world = &mut scene.world;
    let id = objects::add_object(world, object("Stored foliage"), None);
    components::add_component_value(world, &id, "LightComponent", None);
    level_io::save_to_file(world, &path).unwrap();

    let data = json!({ "file": "a.foliage", "virtual_geometry": true, "nested": { "x": [1, 2] } });
    let mut level: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    level["components"][id.as_str()]
        .as_array_mut()
        .unwrap()
        .push(json!({ "class_name": "StoredFoliageComponent", "enabled": false, "data": data.clone() }));
    std::fs::write(&path, level.to_string()).unwrap();

    level_io::load_from_file(world, &path).expect("an unknown component does not fail a load");
    assert_eq!(
        components::unresolved_payload(world, &id, 1),
        Some(data.clone())
    );
    level_io::save_to_file(world, &path).unwrap();
    assert!(!backup_of(&path).exists());

    let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let record = &saved["components"][id.as_str()][1];
    assert_eq!(record["class_name"], "StoredFoliageComponent");
    assert_eq!(record["enabled"], false);
    let mut kept = record["data"].clone();
    kept.as_object_mut()
        .unwrap()
        .retain(|key, _| !key.starts_with("__"));
    assert_eq!(kept, data);
    assert!(world.entity_for(&id).is_some());
}
