//! One object's file.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use engine_fs::virtual_fs;
use rayon::prelude::*;
use serde::de::{Deserializer as _, Error as _, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::Problem;

/// What an object is, without what is in its components: the head of its file.
/// It is written from the object at every save, and the object is the truth
/// while it is loaded.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Descriptor {
    /// Unique in all levels when [`crate::is_unique_id`] says so.
    pub id: String,
    /// What the person calls it; others may have the same.
    #[serde(default)]
    pub name: String,
    /// The id of the object it is under; `None` at the top of the level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Its place among its siblings ([`crate::order`]).
    #[serde(default)]
    pub order: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub transform: Value,
    /// As the level has it: an editor shows it for an object that is not
    /// loaded.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub object_type: Value,
    /// The classes of its components, in their order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub classes: Vec<String>,
    /// What its data names by a unique id: other objects, and assets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    /// It is a topmost object that is in no region, with all under it: the sun,
    /// a sky, music. Whoever writes the file says it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub placeless: bool,
    /// What the engine adds, by key ([`crate::Heads::more`]). It is as of the last
    /// time this file was written.
    #[serde(flatten)]
    pub more: Map<String, Value>,
}

/// An object as its file has it.
pub(crate) struct Object {
    pub descriptor: Descriptor,
    /// The object of a level in one file, but for what the descriptor has and
    /// what follows from other objects.
    pub object: Map<String, Value>,
    /// `None`: the level has no list for it.
    pub components: Option<Value>,
}

/// Follow from the other objects, so they are in no file.
pub(crate) const DERIVED: [&str; 2] = ["children", "scene_path"];
const HEAD: &str = "descriptor";
/// Bytes of a file that are read for its head at first. Meant to hold the head of
/// most objects; a longer one costs a second read. A guess.
const HEAD_LENGTH: usize = 4096;

/// Where in the objects folder the file of `id` is.
pub(crate) fn file_of(id: &str) -> String {
    let hash = id.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    // The low bits of this hash alone are poor for ids that differ at the end.
    let folder = (hash ^ hash >> 16) & 0xff;
    let mut name = String::with_capacity(id.len());
    for byte in id.bytes() {
        // One name on disks that do not tell capitals apart.
        if byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_".contains(&byte) {
            name.push(char::from(byte));
        } else {
            let _ = write!(name, "%{byte:02X}");
        }
    }
    format!("{folder:02x}/{name}.object")
}

/// Every object file under `folder`, sorted. What killed saves left half written
/// among them is deleted.
pub(crate) fn object_files(folder: &Path) -> Result<Vec<PathBuf>> {
    if !virtual_fs::exists(folder)? {
        return Ok(Vec::new());
    }
    let parts = virtual_fs::list_dir(folder)?;
    crate::journal::clear_left_behind(folder, &parts);
    let parts = parts.into_par_iter().filter(|part| part.is_dir);
    let parts = parts.map(|part| files_in(&folder.join(part.name)));
    let parts: Vec<Vec<PathBuf>> = parts.collect::<Result<_>>()?;
    let mut files: Vec<PathBuf> = parts.into_iter().flatten().collect();
    files.sort_unstable();
    Ok(files)
}

/// The object files of `part`, one of the folders in the objects folder. What
/// killed saves left half written there is deleted.
pub(crate) fn files_in(part: &Path) -> Result<Vec<PathBuf>> {
    let files = virtual_fs::list_dir(part)?;
    crate::journal::clear_left_behind(part, &files);
    let files = files.into_iter();
    let files = files.filter(|file| !file.is_dir && file.name.ends_with(".object"));
    Ok(files.map(|file| part.join(file.name)).collect())
}

/// The objects whose parent is not there, or that are under themselves, and
/// the parent they name. Of a ring only the one with the lowest id.
pub(crate) fn lost_parents(
    parents: &BTreeMap<&str, Option<&str>>,
) -> Vec<(String, String, Problem)> {
    let mut lost = Vec::new();
    let mut fine: HashSet<&str> = HashSet::with_capacity(parents.len());
    for start in parents.keys() {
        let mut way: Vec<&str> = Vec::new();
        let mut on_way: HashSet<&str> = HashSet::new();
        let mut next = *start;
        while !fine.contains(next) {
            if !on_way.insert(next) {
                let ring = way.iter().skip_while(|id| **id != next).min();
                if let Some((id, parent)) = ring.and_then(|id| Some((*id, parents[id]?))) {
                    let (id, parent) = (id.to_owned(), parent.to_owned());
                    let problem = Problem::UnderItself {
                        id: id.clone(),
                        parent: parent.clone(),
                    };
                    lost.push((id, parent, problem));
                }
                break;
            }
            way.push(next);
            match parents[next] {
                Some(parent) if parents.contains_key(parent) => next = parent,
                Some(parent) => {
                    let (id, parent) = (next.to_owned(), parent.to_owned());
                    let problem = Problem::NoParent {
                        id: id.clone(),
                        parent: parent.clone(),
                    };
                    lost.push((id, parent, problem));
                    break;
                }
                None => break,
            }
        }
        fine.extend(way);
    }
    lost
}

impl Object {
    /// The object `value` of a level in one file.
    pub fn new(value: &Map<String, Value>, components: Option<&Value>, order: String) -> Self {
        let mut object = value.clone();
        for key in DERIVED {
            object.remove(key);
        }
        let mut text = |key: &str| match object.remove(key) {
            Some(Value::String(text)) => Some(text),
            _ => None,
        };
        let (id, name, parent) = (text("id"), text("name"), text("parent"));
        let transform = object.remove("transform").unwrap_or_default();
        let object_type = object.remove("object_type").unwrap_or_default();
        let mut names = BTreeSet::new();
        let data = object.values().chain(components);
        data.for_each(|value| add_names(value, &mut names));
        let id = id.unwrap_or_default();
        names.remove(&id);
        let listed = components.or_else(|| object.get("component_instances"));
        let classes = listed.and_then(Value::as_array).into_iter().flatten();
        let classes = classes.filter_map(|component| component.get("class_name")?.as_str());
        Self {
            descriptor: Descriptor {
                classes: classes.map(str::to_owned).collect(),
                id,
                name: name.unwrap_or_default(),
                parent,
                order,
                transform,
                object_type,
                names: names.into_iter().collect(),
                placeless: false,
                more: Map::new(),
            },
            object,
            components: components.cloned(),
        }
    }

    pub fn text(&self) -> Result<Vec<u8>> {
        // The head first; all else is sorted.
        #[derive(Serialize)]
        struct File {
            descriptor: Value,
            #[serde(skip_serializing_if = "Option::is_none")]
            components: Option<Value>,
            object: Value,
        }
        let file = File {
            descriptor: crate::sorted(&serde_json::to_value(&self.descriptor)?),
            components: self.components.as_ref().map(crate::sorted),
            object: crate::sorted(&Value::Object(self.object.clone())),
        };
        let mut text = serde_json::to_vec_pretty(&file)?;
        text.push(b'\n');
        Ok(text)
    }

    pub fn from_text(bytes: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        struct File {
            descriptor: Descriptor,
            #[serde(default)]
            components: Option<Value>,
            #[serde(default)]
            object: Map<String, Value>,
        }
        let file: File = serde_json::from_slice(bytes)?;
        anyhow::ensure!(!file.descriptor.id.is_empty(), "the object has no id");
        Ok(Self {
            descriptor: file.descriptor,
            object: file.object,
            components: file.components,
        })
    }
}

/// The descriptor of the object in `file`; what follows it is not parsed.
pub(crate) fn read_head(file: &Path) -> Result<Descriptor> {
    let start = virtual_fs::read_file_prefix(file, HEAD_LENGTH)?;
    let head = match head_of(&start) {
        Ok(head) => head,
        Err(error) if start.len() < HEAD_LENGTH => return Err(error),
        Err(_) => head_of(&virtual_fs::read_file(file)?)?,
    };
    anyhow::ensure!(!head.id.is_empty(), "the object has no id");
    Ok(head)
}

fn head_of(bytes: &[u8]) -> Result<Descriptor> {
    struct Head<'a>(&'a mut Option<Descriptor>);
    impl<'de> Visitor<'de> for Head<'_> {
        type Value = ();

        fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
            out.write_str("an object's file")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
            while let Some(key) = map.next_key::<String>()? {
                if key == HEAD {
                    *self.0 = Some(map.next_value()?);
                    // The parser has no other way to stop here.
                    return Err(A::Error::custom("read"));
                }
                map.next_value::<IgnoredAny>()?;
            }
            Ok(())
        }
    }
    let mut head = None;
    let read = serde_json::Deserializer::from_slice(bytes).deserialize_map(Head(&mut head));
    match (head, read) {
        (Some(head), _) => Ok(head),
        (None, Err(error)) => Err(error.into()),
        (None, Ok(())) => None.context("the file does not say which object it is"),
    }
}

/// Add every unique id that `value` holds as a text of its own.
fn add_names(value: &Value, names: &mut BTreeSet<String>) {
    match value {
        Value::String(text) if is_unique_id(text) => {
            names.insert(text.clone());
        }
        Value::Array(list) => list.iter().for_each(|value| add_names(value, names)),
        Value::Object(map) => map.values().for_each(|value| add_names(value, names)),
        _ => {}
    }
}

/// Whether it is written as [`new_id`](crate::convert::new_id) writes them.
pub fn is_unique_id(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(place, byte)| match place {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte),
        })
}
