//! Data of the wrong type, sent to the live world as another editor would send
//! it: an edit that is refused changes nothing, and one that is taken can be
//! taken back.

use std::sync::Arc;

use collab::{Actor, DocumentAdapter, Limits, Origin, ParticipantId, Reader, Role, Writer};
use engine_backend::scene::{new_scene, ObjectType};
use engine_collaboration::{Edit, SceneAdapter, SceneBackend, SceneOp, Tags};
use installed_plugins::lights_plugin::lights_component::LightComponent;
use parking_lot::RwLock;
use serde_json::{json, Value};

use super::super::collab::LiveScene;
use super::super::{components, objects, SceneObjectData};

const AUTHOR: Actor = Actor {
    id: ParticipantId(1),
    role: Role::Admin,
};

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

/// A root with a light on it, and a child with another.
fn level() -> (SceneAdapter<LiveScene>, String, String) {
    let scene = LiveScene::new(Arc::new(RwLock::new(new_scene())));
    let (root, child) = scene.with_world_mut(|w| {
        let root = objects::add_object(w, object("root"), None);
        let child = objects::add_object(w, object("child"), Some(root.clone()));
        for id in [&root, &child] {
            let light = serde_json::to_value(LightComponent::default()).unwrap();
            components::add_component(w, id, "LightComponent".into(), light).expect("added");
        }
        (root, child)
    });
    (SceneAdapter::new(scene, Tags::all_shared()), root, child)
}

fn all(adapter: &SceneAdapter<LiveScene>) -> Vec<(String, Value)> {
    let backend = adapter.backend();
    let mut ids = backend.ids();
    ids.sort();
    ids.into_iter()
        .map(|id| {
            let node = backend.read(&id).unwrap_or(Value::Null);
            (id, node)
        })
        .collect()
}

/// Every place in a node, as the path of a `Set`.
fn places(value: &Value, at: &str, out: &mut Vec<String>) {
    let children: Vec<(String, &Value)> = match value {
        Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), v)).collect(),
        Value::Array(list) => list
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v))
            .collect(),
        _ => Vec::new(),
    };
    for (key, child) in children {
        let path = if at.is_empty() {
            key
        } else {
            format!("{at}/{key}")
        };
        out.push(path.clone());
        places(child, &path, out);
    }
}

fn wrong() -> Vec<Value> {
    vec![
        Value::Null,
        json!(true),
        json!(-7),
        json!(1.0e300),
        json!("words"),
        json!([]),
        json!([1, "two"]),
        json!({}),
        json!({ "x": "y" }),
    ]
}

/// Apply `edit`: what is refused changes nothing, what is taken comes back.
/// The names what went wrong, if anything did.
fn check(adapter: &mut SceneAdapter<LiveScene>, edit: Edit, broken: &mut Vec<String>) {
    let before = all(adapter);
    let said = format!("{edit:?}");
    match adapter.apply(&SceneOp(vec![edit]), AUTHOR, Origin::Authority) {
        Ok(undo) => {
            // A number that is not finite reads back as null.
            for (id, node) in all(adapter) {
                if node["transform"].to_string().contains("null") {
                    broken.push(format!("{id} took a transform that is none: {said}"));
                }
            }
            adapter.revert(undo);
            if all(adapter) != before {
                broken.push(format!("taken and not taken back: {said}"));
            }
        }
        Err(_) => {
            if all(adapter) != before {
                broken.push(format!("refused and changed the world: {said}"));
            }
        }
    }
}

#[test]
fn wrong_data_neither_half_happens_nor_stays() {
    let (mut adapter, root, child) = level();
    let node = adapter.backend().read(&child).expect("there");
    let mut paths = Vec::new();
    places(&node, "", &mut paths);
    let mut broken = Vec::new();

    for path in &paths {
        for value in wrong() {
            let edit = Edit::Set {
                id: child.clone(),
                path: path.clone(),
                value: value.to_string(),
            };
            check(&mut adapter, edit, &mut broken);
            let edit = Edit::Unset {
                id: child.clone(),
                path: path.clone(),
            };
            check(&mut adapter, edit, &mut broken);
            if broken.len() > 20 {
                break;
            }
        }
    }

    // The same as whole new objects and new components.
    let taken = node["components"][0].clone();
    let instance = taken["data"].clone();
    let root_component = adapter.backend().read(&root).expect("there")["components"][0].clone();
    for path in &paths {
        for value in wrong() {
            let mut new = node.clone();
            new["id"] = json!("another");
            let pointer = format!("/{path}");
            let Some(place) = new.pointer_mut(&pointer) else {
                continue;
            };
            *place = value;
            let edit = Edit::Create {
                id: "another".into(),
                node: new.to_string(),
            };
            check(&mut adapter, edit, &mut broken);
        }
    }
    for data in wrong().into_iter().chain([instance]) {
        for class in ["LightComponent", "NoSuchComponent"] {
            let component = json!({
                "class_name": class,
                "enabled": true,
                "data": data.clone(),
            });
            for id in ["aa11", "not hex", ""] {
                let mut component = component.clone();
                if let Some(map) = component["data"].as_object_mut() {
                    map.insert("__instance_id".into(), json!(id));
                }
                let edit = Edit::AddComponent {
                    id: child.clone(),
                    after: None,
                    component: component.to_string(),
                };
                check(&mut adapter, edit, &mut broken);
            }
        }
    }
    // A component under the id of one on another object.
    check(
        &mut adapter,
        Edit::AddComponent {
            id: child.clone(),
            after: None,
            component: root_component.to_string(),
        },
        &mut broken,
    );
    let mut twin = node.clone();
    twin["id"] = json!("twin");
    check(
        &mut adapter,
        Edit::Create {
            id: "twin".into(),
            node: twin.to_string(),
        },
        &mut broken,
    );
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}

#[test]
fn a_snapshot_that_cannot_be_written_leaves_the_world() {
    let (mut adapter, root, _) = level();
    let before = all(&adapter);
    for (path, value) in [
        ("/name", json!(5)),
        ("/transform", json!("there")),
        ("/components/0/data", json!("junk")),
    ] {
        let mut writer = Writer::new();
        writer.u32(1);
        writer.str(&root);
        let mut node = before.iter().find(|(id, _)| *id == root).unwrap().1.clone();
        *node.pointer_mut(path).expect("there") = value;
        writer.bytes(node.to_string().as_bytes());
        writer.u32(0);
        let bytes = writer.finish();
        if adapter
            .restore_from(&mut Reader::new(&bytes, Limits::default()))
            .is_err()
        {
            assert_eq!(all(&adapter), before, "after {path}");
        } else {
            // It was taken: put the level back for the next one.
            (adapter, _, _) = level();
            return;
        }
    }
}
