//! When a square is out of date: a key of everything its stand-in is made of.
//!
//! The same content gives the same key on every machine and in any order. Where
//! a square is in the level is not in it: objects are placed from the square's
//! own corner. The keys of the squares below a square are part of its own.

use std::collections::HashMap;

use glam::{DMat4, DVec3};
use pulsar_content::pak::content_hash;
use pulsar_scene::format::SceneObject;
use pulsar_scene_model::ComponentInstance;
use pulsar_scenedb::stream::ChunkId;
use serde_json::{json, Value};

use super::{SquareSettings, Squares};

/// What is made of a square's content.
pub struct Builder {
    /// Raised when the output changes for the same input.
    pub version: u32,
    /// The quality settings the builder reads, all of them.
    pub quality: Value,
}

/// One object that a stand-in is made of.
#[derive(Clone, Debug)]
pub struct SquareObject {
    /// The square it is in, of its own size ([`SquareSettings::square_of`]).
    pub square: ChunkId,
    /// From its axes to those of the square's frame.
    pub at: DMat4,
    /// What it is, apart from its place ([`content_of`]).
    pub content: Value,
    /// The asset files it names, as paths in the project.
    pub assets: Vec<String>,
}

/// The bytes of the objects of each square, sorted, with their places in the list.
type Contents = HashMap<ChunkId, Vec<(Vec<u8>, usize)>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SquareKey(pub u128);

/// What `object` with `components` is, for [`SquareObject::content`]: all that a
/// level saves of it for the game, but where it is and what it is called. What
/// only the editor uses is never written of a [`SceneObject`].
pub fn content_of(object: &SceneObject, components: &[ComponentInstance]) -> Value {
    let mut content = json!(object);
    if let Value::Object(fields) = &mut content {
        for unseen in [
            "name",
            "transform",
            "position",
            "rotation",
            "scale",
            "parent",
        ] {
            fields.remove(unseen);
        }
        // `components` is what counts, wherever the level kept them.
        fields.remove("component_instances");
        if let Some(Value::Object(props)) = fields.get_mut("props") {
            props.remove("__component_instances");
        }
        fields.insert("components".into(), json!(components));
    }
    content
}

impl Squares {
    /// The key of every square, for the `objects` the level has now. `asset`
    /// gives the hash of an asset file's content, `None` for one that is not
    /// there.
    pub fn keys(
        &self,
        objects: &[SquareObject],
        builder: &Builder,
        asset: &dyn Fn(&str) -> Option<u128>,
    ) -> HashMap<ChunkId, SquareKey> {
        self.keys_in_order(objects, builder, asset).0
    }

    /// [`Self::keys`], and the order of the objects of each square in its key, by
    /// their places in `objects`: the same wherever the square is and however the
    /// level lists them. Only objects that are the same may change places.
    pub(super) fn keys_in_order(
        &self,
        objects: &[SquareObject],
        builder: &Builder,
        asset: &dyn Fn(&str) -> Option<u128>,
    ) -> (HashMap<ChunkId, SquareKey>, HashMap<ChunkId, Vec<usize>>) {
        let mut contents: Contents = HashMap::new();
        for (at, object) in objects.iter().enumerate() {
            let bytes = object_bytes(object, &self.settings, asset);
            let of = contents.entry(object.square).or_default();
            of.push((bytes, at));
        }
        for objects in contents.values_mut() {
            objects.sort_unstable();
        }
        let mut head = builder.version.to_le_bytes().to_vec();
        write_value(&mut head, &builder.quality);
        // How large they are, and from where they are seen: how fine they are made.
        head.extend(self.settings.side.to_le_bytes());
        head.extend(self.settings.from.to_le_bytes());
        let mut keys = HashMap::with_capacity(self.len());
        for &top in self.tops() {
            self.key_of(top, &head, &contents, &mut keys);
        }
        let place = |(_, at): &(Vec<u8>, usize)| *at;
        let order = contents.iter();
        let order = order.map(|(square, objects)| (*square, objects.iter().map(place).collect()));
        (keys, order.collect())
    }

    fn key_of(
        &self,
        square: ChunkId,
        head: &[u8],
        contents: &Contents,
        keys: &mut HashMap<ChunkId, SquareKey>,
    ) -> SquareKey {
        let mut bytes = head.to_vec();
        bytes.extend(square.size.to_le_bytes());
        let objects = contents.get(&square).map_or(&[][..], Vec::as_slice);
        bytes.extend((objects.len() as u64).to_le_bytes());
        for (object, _) in objects {
            write_bytes(&mut bytes, object);
        }
        for &child in self.children(square) {
            // Which eighth of this square it is.
            bytes.extend(child.place.map(|it| (it & 1) as u8));
            let key = self.key_of(child, head, contents, keys);
            bytes.extend(key.0.to_le_bytes());
        }
        let key = SquareKey(content_hash(&bytes));
        keys.insert(square, key);
        key
    }
}

fn object_bytes(
    object: &SquareObject,
    settings: &SquareSettings,
    asset: &dyn Fn(&str) -> Option<u128>,
) -> Vec<u8> {
    let mut bytes = Vec::new();
    write_value(&mut bytes, &object.content);
    let corner = DVec3::from_array(settings.cube(object.square).min);
    let mut at = object.at;
    at.w_axis -= corner.extend(0.0);
    // In single precision, as a stand-in is built: what rounding leaves over of
    // a placement does not count. Adding 0 makes -0 the same as 0.
    for number in at.to_cols_array() {
        bytes.extend((number as f32 + 0.0).to_le_bytes());
    }
    let mut assets: Vec<&str> = object.assets.iter().map(String::as_str).collect();
    assets.sort_unstable();
    assets.dedup();
    for path in assets {
        write_bytes(&mut bytes, path.as_bytes());
        match asset(path) {
            Some(hash) => write_bytes(&mut bytes, &hash.to_le_bytes()),
            None => write_bytes(&mut bytes, &[]),
        }
    }
    bytes
}

/// With its length, so that two things in a row are never read as one.
fn write_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend((bytes.len() as u64).to_le_bytes());
    out.extend_from_slice(bytes);
}

/// `value` in one form: the fields of objects in order, and a number the same
/// however it was written.
fn write_value(out: &mut Vec<u8>, value: &Value) {
    match value {
        Value::Null => out.push(b'n'),
        Value::Bool(it) => out.extend([b'b', u8::from(*it)]),
        Value::Number(it) => write_number(out, it),
        Value::String(it) => {
            out.push(b's');
            write_bytes(out, it.as_bytes());
        }
        Value::Array(items) => {
            out.push(b'a');
            out.extend((items.len() as u64).to_le_bytes());
            items.iter().for_each(|item| write_value(out, item));
        }
        Value::Object(fields) => {
            let mut names: Vec<&String> = fields.keys().collect();
            names.sort_unstable();
            out.push(b'o');
            out.extend((names.len() as u64).to_le_bytes());
            for name in names {
                write_bytes(out, name.as_bytes());
                write_value(out, &fields[name]);
            }
        }
    }
}

/// A whole number is written as one, also when a float holds it: `2` and `2.0`
/// are the same.
fn write_number(out: &mut Vec<u8>, number: &serde_json::Number) {
    let float = number.as_f64().unwrap_or_default();
    let whole = number
        .as_i64()
        .map(i128::from)
        .or_else(|| number.as_u64().map(i128::from))
        .or_else(|| (float.fract() == 0.0 && float.abs() < 1e18).then_some(float as i128));
    match whole {
        Some(whole) => {
            out.push(b'i');
            out.extend(whole.to_le_bytes());
        }
        None => {
            out.push(b'f');
            out.extend(float.to_le_bytes());
        }
    }
}
