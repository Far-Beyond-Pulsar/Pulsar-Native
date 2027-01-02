//! When a square is out of date.

use std::collections::{BTreeSet, HashMap};

use glam::{DMat4, DVec3};
use pulsar_scene::format::SceneObject;
use pulsar_scene_model::ComponentInstance;
use pulsar_scenedb::stream::{ChunkId, FrameKey};
use serde_json::{json, Value};

use super::super::{content_of, Builder, SquareKey, SquareObject, SquareSettings, Squares};
use super::{parent_of, LEVEL};

fn object(id: &str, x: f64, mesh: &str) -> SquareObject {
    let at = DVec3::new(x, 1.0, 2.0);
    let settings = SquareSettings::default();
    let square = settings.leaf_of(LEVEL, Default::default(), at.to_array());
    SquareObject {
        square: square.unwrap(),
        at: DMat4::from_translation(at),
        content: json!({ "id": id, "size": 2.5 }),
        assets: vec![mesh.to_owned()],
    }
}

/// Four squares of size 0 in two larger ones, two objects in the first.
fn level() -> Vec<SquareObject> {
    vec![
        object("a", 100.0, "a.mesh"),
        object("b", 200.0, "b.mesh"),
        object("c", 700.0, "b.mesh"),
        object("d", 1100.0, "a.mesh"),
        object("e", 1600.0, "c.mesh"),
    ]
}

fn builder() -> Builder {
    Builder {
        version: 1,
        quality: json!({ "error": 1.0 }),
    }
}

fn hash(path: &str) -> Option<u128> {
    Some(path.len() as u128 + u128::from(path.as_bytes()[0]))
}

type Keys = HashMap<ChunkId, SquareKey>;

fn squares_of(objects: &[SquareObject]) -> Squares {
    let settings = SquareSettings::default();
    Squares::new(settings, objects.iter().map(|it| it.square))
}

fn keys(objects: &[SquareObject]) -> Keys {
    squares_of(objects).keys(objects, &builder(), &hash)
}

/// The squares whose key differs.
fn changed(before: &Keys, after: &Keys) -> BTreeSet<ChunkId> {
    let differs = |id: &&ChunkId| before.get(*id) != after.get(*id);
    before
        .keys()
        .chain(after.keys())
        .filter(differs)
        .copied()
        .collect()
}

/// The square of `object` and all above it.
fn chain(keys: &Keys, object: &SquareObject) -> BTreeSet<ChunkId> {
    let mut square = object.square;
    let mut chain = BTreeSet::new();
    while keys.contains_key(&square) {
        chain.insert(square);
        square = parent_of(square);
    }
    chain
}

#[test]
fn the_order_things_are_given_in_does_not_count() {
    let mut objects = level();
    objects[0].assets = vec!["a.mesh".into(), "z.material".into()];
    objects[0].content = serde_json::from_str(r#"{"id":"a","x":1,"y":{"m":2,"n":3}}"#).unwrap();
    let before = keys(&objects);
    objects[0].assets = vec!["z.material".into(), "a.mesh".into(), "a.mesh".into()];
    objects[0].content = serde_json::from_str(r#"{"y":{"n":3,"m":2},"x":1,"id":"a"}"#).unwrap();
    objects.reverse();
    objects.swap(1, 3);
    assert_eq!(keys(&objects), before);
}

#[test]
fn a_number_is_the_same_however_it_was_written() {
    let with = |text: &str| {
        let mut objects = level();
        objects[0].content = serde_json::from_str(text).unwrap();
        keys(&objects)
    };
    assert_eq!(with("[2, 0, 1.5]"), with("[2.0, -0.0, 15e-1]"));
    assert_ne!(with("[2]"), with("[2.5]"));
    assert_ne!(with("[\"2\"]"), with("[2]"));
}

#[test]
fn a_changed_object_changes_its_square_and_those_above_it_only() {
    let objects = level();
    let before = keys(&objects);
    let edits: [fn(&mut SquareObject); 3] = [
        |it| it.content["size"] = json!(3),
        |it| it.at *= DMat4::from_rotation_y(0.5),
        |it| it.at.w_axis.x += 1.0,
    ];
    for edit in edits {
        let mut edited = objects.clone();
        edit(&mut edited[2]);
        assert_eq!(
            changed(&before, &keys(&edited)),
            chain(&before, &objects[2])
        );
    }
    let mut removed = objects.clone();
    removed.remove(1);
    assert_eq!(
        changed(&before, &keys(&removed)),
        chain(&before, &objects[1])
    );
}

#[test]
fn an_object_of_a_larger_square_changes_that_one_and_those_above_it() {
    let mut objects = level();
    objects[3].square = parent_of(objects[3].square);
    let before = keys(&objects);
    let mut edited = objects.clone();
    edited[3].at.w_axis.x += 1.0;
    let changed = changed(&before, &keys(&edited));
    assert_eq!(changed, chain(&before, &objects[3]));
    assert!(changed.iter().all(|square| square.size > 0));
}

#[test]
fn a_changed_asset_changes_the_squares_that_use_it() {
    let objects = level();
    let squares = squares_of(&objects);
    let before = squares.keys(&objects, &builder(), &hash);
    for new in [Some(1), None] {
        let after = squares.keys(&objects, &builder(), &|path| {
            if path == "b.mesh" {
                new
            } else {
                hash(path)
            }
        });
        let mut uses = chain(&before, &objects[1]);
        uses.extend(chain(&before, &objects[2]));
        assert_eq!(changed(&before, &after), uses);
    }
}

#[test]
fn a_new_builder_or_quality_changes_every_square() {
    let objects = level();
    let squares = squares_of(&objects);
    let before = keys(&objects);
    let newer = Builder {
        version: 2,
        ..builder()
    };
    let finer = Builder {
        quality: json!({ "error": 0.5 }),
        ..builder()
    };
    for builder in [newer, finer] {
        let after = squares.keys(&objects, &builder, &hash);
        assert_eq!(changed(&before, &after).len(), squares.len());
    }
}

#[test]
fn where_a_square_is_does_not_count_but_where_things_are_in_it_does() {
    let at = |x: f64| {
        let objects = [object("a", x, "a.mesh")];
        let leaf = objects[0].square;
        keys(&objects)[&leaf]
    };
    assert_eq!(at(100.0), at(100.0 + 512.0 * 40.0));
    assert_eq!(at(100.0), at(100.0 - 512.0 * 40.0));
    assert_ne!(at(100.0), at(101.0));
    // The same below, in another eighth of the square above.
    let above = |x: f64| {
        let objects = [object("a", x, "a.mesh")];
        let leaf = objects[0].square;
        keys(&objects)[&parent_of(leaf)]
    };
    assert_ne!(above(100.0), above(612.0));
}

#[test]
fn a_zero_is_the_same_with_either_sign() {
    let with = |zero: f64| {
        let mut objects = level();
        objects[0].at.x_axis.y = zero;
        keys(&objects)
    };
    assert_eq!(with(0.0), with(-0.0));
}

#[test]
fn a_moving_frame_keeps_its_keys_apart_from_the_level() {
    let mut objects = level();
    let level_keys = keys(&objects);
    for it in &mut objects {
        it.square.frame = FrameKey(9);
    }
    let planet_keys = keys(&objects);
    assert!(planet_keys.keys().all(|it| it.frame == FrameKey(9)));
    // The same content in a space of its own is the same stand-in.
    for (square, key) in &level_keys {
        let there = ChunkId {
            frame: FrameKey(9),
            ..*square
        };
        assert_eq!(planet_keys[&there], *key);
    }
}

#[test]
fn what_only_the_editor_uses_is_not_part_of_an_object() {
    let component = ComponentInstance {
        class_name: "MeshComponent".into(),
        enabled: true,
        data: json!({ "mesh_asset": "a.mesh" }),
    };
    let object = SceneObject {
        id: "a".into(),
        ..Default::default()
    };
    let content = content_of(&object, std::slice::from_ref(&component));
    let mut edited = object.clone();
    edited.name = "Other".into();
    edited.locked = true;
    edited.children = json!(["b"]);
    edited.scene_path = Some("x".into());
    edited.transform.position = [5.0, 0.0, 0.0];
    edited.parent = Some("p".into());
    edited.component_instances = Some(json!([{ "stale": true }]));
    edited
        .props
        .insert("__component_instances".into(), Value::Null);
    assert_eq!(
        content_of(&edited, std::slice::from_ref(&component)),
        content
    );
    let off = ComponentInstance {
        enabled: false,
        ..component
    };
    assert_ne!(content_of(&object, &[off]), content);
}

/// Keys are stored on disk: a key that changes makes every square out of date.
#[test]
fn a_key_is_the_one_already_stored() {
    let objects = [object("a", 100.0, "a.mesh")];
    assert_eq!(
        keys(&objects)[&objects[0].square],
        SquareKey(0x835a_7816_8160_3c1f_78b8_3072_9e19_40e0)
    );
}
