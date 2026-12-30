//! Levels in one file that a merge, a hand or another program changed: nothing in them is lost.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_backend::scene::SceneWorldExt as _;
use installed_plugins as _;
use parking_lot::RwLock;
use serde_json::{json, Value};

use super::super::{components, level_io, objects};
use crate::state::LevelEditorState;
use crate::ui::save::save_now;

fn object(id: &str, parent: Option<&str>) -> Value {
    json!({
        "id": id, "name": format!("The {id}"), "object_type": "Empty", "parent": parent,
        "transform": {"position": [1.0, 2.0, 3.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]},
        "visible": true, "locked": false, "props": {}, "children": [], "scene_path": "",
    })
}

fn light(intensity: f32) -> Value {
    json!([{"class_name": "LightComponent", "enabled": true, "data": {"intensity": intensity}}])
}

fn write(path: &Path, objects: &[Value], components: Value) {
    let level = json!({"version": "2.3", "objects": objects, "components": components});
    std::fs::write(path, level.to_string()).unwrap();
}

/// An editor with the level at `path` open.
fn open(path: &Path) -> Arc<RwLock<LevelEditorState>> {
    let mut state = LevelEditorState::new();
    level_io::load_from_file(&mut state.scene.world_mut(), path).unwrap();
    state.scene.set_current_scene(Some(path.to_owned()), false);
    Arc::new(RwLock::new(state))
}

fn read(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn ids(level: &Value) -> Vec<&str> {
    let objects = level["objects"].as_array().unwrap().iter();
    objects.map(|it| it["id"].as_str().unwrap()).collect()
}

/// Of the light on the object `id`, as a save writes it.
fn intensity(level: &Value, id: &str) -> Option<f64> {
    level["components"][id][0]["data"]["intensity"]["intensity"].as_f64()
}

fn level(folder: &tempfile::TempDir) -> PathBuf {
    folder.path().join("town.level")
}

#[test]
fn an_object_that_is_listed_before_its_parent_is_kept() {
    let folder = tempfile::tempdir().unwrap();
    let path = level(&folder);
    let listed = [
        object("lamp", Some("house")),
        object("house", Some("town")),
        object("town", None),
    ];
    write(&path, &listed, json!({"lamp": light(7.0)}));
    let state = open(&path);
    {
        let state = state.read();
        let world = state.scene.world();
        let lamp = objects::get_object(&world, "lamp").expect("the lamp is there");
        assert_eq!(lamp.parent.as_deref(), Some("house"));
        assert_eq!(components::get_components(&world, "lamp").len(), 1);
    }
    save_now(&state, &path, None).unwrap();
    let saved = read(&path);
    assert_eq!(ids(&saved), ["town", "house", "lamp"]);
    assert_eq!(intensity(&saved, "lamp"), Some(7.0));
}

#[test]
fn an_object_whose_parent_is_gone_is_kept_at_the_top() {
    let folder = tempfile::tempdir().unwrap();
    let path = level(&folder);
    let listed = [object("lamp", Some("gone")), object("bulb", Some("lamp"))];
    write(&path, &listed, json!({"bulb": light(7.0)}));
    let state = open(&path);
    {
        let state = state.read();
        let world = state.scene.world();
        let lamp = world.entity_for("lamp").expect("the lamp is there");
        assert_eq!(world.parent_of(lamp), None);
        assert_eq!(
            world.parent_of(world.entity_for("bulb").unwrap()),
            Some(lamp)
        );
    }
    save_now(&state, &path, None).unwrap();
    assert_eq!(ids(&read(&path)), ["lamp", "bulb"]);
}

/// Two branches that each add an object can give both the same id.
#[test]
fn two_objects_with_one_id_are_both_kept() {
    let folder = tempfile::tempdir().unwrap();
    let path = level(&folder);
    let mut other = object("object_7", None);
    other["name"] = "Well".into();
    // Not one map: a merge leaves both entries in the text.
    let text = format!(
        r#"{{"version":"2.3","objects":[{},{other}],"components":{{"object_7":{},"object_7":{}}}}}"#,
        object("object_7", None),
        light(3.0),
        light(9.0),
    );
    std::fs::write(&path, text).unwrap();
    save_now(&open(&path), &path, None).unwrap();
    let saved = read(&path);
    let of = |name: &str| {
        let mut all = saved["objects"].as_array().unwrap().iter();
        let object = all.find(|it| it["name"] == name).expect(name);
        let id = object["id"].as_str().unwrap();
        intensity(&saved, id)
    };
    assert_eq!(of("The object_7"), Some(3.0));
    assert_eq!(of("Well"), Some(9.0));
}

#[test]
fn a_save_does_not_write_over_what_another_program_wrote() {
    let folder = tempfile::tempdir().unwrap();
    let path = level(&folder);
    write(&path, &[object("town", None)], json!({}));
    let state = open(&path);
    // Its own saves are no change from outside.
    for _ in 0..2 {
        save_now(&state, &path, None).unwrap();
    }
    write(
        &path,
        &[object("town", None), object("theirs", None)],
        json!({}),
    );
    let theirs = std::fs::read(&path).unwrap();
    for _ in 0..2 {
        assert!(save_now(&state, &path, None).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), theirs);
        assert!(state.read().scene.has_unsaved_changes);
    }
}

#[test]
fn a_level_nobody_changed_is_saved_as_the_same_text() {
    let folder = tempfile::tempdir().unwrap();
    let path = level(&folder);
    let mut listed: Vec<_> = (0..12)
        .map(|n| object(&format!("object_{n}"), None))
        .collect();
    for object in &mut listed {
        object["props"] = json!({"d": 1, "a": 2, "c": 3, "b": 4, "e": 5});
    }
    let lights: serde_json::Map<_, _> = (0..12)
        .map(|n| (format!("object_{n}"), light(n as f32)))
        .collect();
    write(&path, &listed, Value::Object(lights));
    let without_time = |path: &Path| {
        let text = std::fs::read_to_string(path).unwrap();
        let lines = text.lines().filter(|line| !line.contains("\"modified\""));
        lines.collect::<Vec<_>>().join("\n")
    };
    save_now(&open(&path), &path, None).unwrap();
    let first = without_time(&path);
    for _ in 0..3 {
        save_now(&open(&path), &path, None).unwrap();
        assert!(without_time(&path) == first, "the order changed");
    }
}
