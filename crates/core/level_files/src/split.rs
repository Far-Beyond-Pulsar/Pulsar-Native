//! A level with a file for each object.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use engine_fs::virtual_fs;
use rayon::prelude::*;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Map, Value};

use crate::index::{stamp, Index};
use crate::journal::{self, Changes};
use crate::object::{file_of, lost_parents, object_files, Descriptor, Object};
use crate::outside::header_on_disk;
use crate::{hash_of, objects_folder, order, Heads, Problem, OBJECTS_VERSION, SPLIT_VERSION};

/// Belongs to who has the level open, or to one save; in no file of a split
/// level.
const NOT_SHARED: [(&str, &[&str]); 2] = [
    ("editor", &["camera"]),
    ("metadata", &["modified", "editor_version"]),
];

/// The files of a split level as they were read or written last: what a save
/// has to change. It can be written and read again, for another process that goes
/// on with the level as it is open here.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SplitLevel {
    /// The hash of the header; [`UNKNOWN`] for a level that has no files yet.
    pub(crate) header: [u8; 32],
    /// The one it may have since a save that failed.
    pub(crate) header_maybe: Option<[u8; 32]>,
    pub(crate) objects: HashMap<String, Known>,
    /// The size and time the files had when the level was opened, by object: a
    /// file that still has them holds what it held. Shared by the copies.
    #[serde(skip)]
    pub(crate) stamps: Arc<HashMap<String, (u64, u128)>>,
}

/// No text has this hash: the file was not read.
pub(crate) const UNKNOWN: [u8; 32] = [0; 32];
/// Nor this one: the object has no file.
pub(crate) const NO_FILE: [u8; 32] = [0xff; 32];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Known {
    /// Of what its file held when it was read or written last, or [`UNKNOWN`]
    /// or [`NO_FILE`].
    pub hash: [u8; 32],
    /// What its file may hold since a save that failed: the hash of what that
    /// was to write, or `Some(None)` when it was to delete the file.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "what_is_there"
    )]
    pub maybe: Option<Option<[u8; 32]>>,
    pub order: String,
    /// The object it is under in the level.
    pub parent: Option<String>,
    /// It says so, but there is no such object to be under.
    pub lost_parent: Option<String>,
    /// [`Descriptor::more`] as its file has it, as text: there is one for each
    /// object of the level.
    #[serde(default)]
    pub more: Box<str>,
}

/// [`Known::more`]; empty for nothing.
pub(crate) fn packed(more: &Map<String, Value>) -> Box<str> {
    if more.is_empty() {
        return Box::default();
    }
    // A map of JSON values cannot fail to serialize.
    let text = serde_json::to_string(more);
    text.unwrap_or_default().into()
}

fn unpacked(more: &str) -> Map<String, Value> {
    serde_json::from_str(more).unwrap_or_default()
}

/// `null` is `Some(None)` here: a `None` is not written at all.
fn what_is_there<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Option<[u8; 32]>>, D::Error> {
    Option::deserialize(from).map(Some)
}

/// An object as a save writes it: its id, what is known of its file then, and
/// the text.
type Text = (String, Known, Vec<u8>);
/// The header of a level and its objects, as they are written.
type Texts = (Vec<u8>, Vec<Text>);

/// What a save did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Saved {
    /// How many object files were written; the header is not counted.
    pub written: usize,
    /// How many object files were deleted.
    pub deleted: usize,
    /// Neither in the level nor said to be deleted: their files are as they
    /// were.
    pub missing: Vec<String>,
    /// Not written or deleted, because their files are not as this level knows
    /// them: another program changed them too. Sorted. The editor's stay unsaved
    /// until the level is read again or [`SplitLevel::keep`] is called.
    pub conflicts: Vec<String>,
    /// The same for the header ([`SplitLevel::keep_header`]), which is compared as
    /// a whole. A caller that keeps parts of the file's own header has one that
    /// equals neither side when others changed such a part and another one, and
    /// this is said although nothing changed here.
    pub header_conflict: bool,
}

impl SplitLevel {
    /// The level whose header `path` is `header`, as a level in one file.
    pub(crate) fn read(path: &Path, header: Value) -> Result<(Value, Self, Vec<Problem>)> {
        let folder = objects_folder(path);
        let files = object_files(&folder)?;
        let read = files.into_par_iter().map(|file| {
            // Before the content: a write in between is then a later one.
            let stamp = stamp(&file);
            let object = virtual_fs::read_file(&file).and_then(|bytes| {
                let object = Object::from_text(&bytes)?;
                Ok((object, hash_of(&bytes), stamp))
            });
            (file, object)
        });
        let read: Vec<_> = read.collect();

        let mut problems = Vec::new();
        let mut objects: BTreeMap<String, (Object, [u8; 32])> = BTreeMap::new();
        let mut stamps = HashMap::with_capacity(read.len());
        for (file, object) in read {
            match object {
                Ok((object, hash, stamp)) => {
                    let id = object.descriptor.id.clone();
                    // The one a save writes is where it belongs.
                    if file == folder.join(file_of(&id)) {
                        stamps.extend(stamp.map(|stamp| (id.clone(), stamp)));
                        objects.insert(id, (object, hash));
                    } else {
                        problems.push(Problem::Duplicate { file, id });
                    }
                }
                Err(error) => problems.push(Problem::Unreadable {
                    file,
                    error: format!("{error:#}"),
                }),
            }
        }
        // One that is only somewhere else was renamed by hand.
        for problem in &mut problems {
            if let Problem::Duplicate { file, id } = problem {
                if !objects.contains_key(id) {
                    *problem = Problem::Unreadable {
                        error: format!("the file of {id} is {}", file_of(id)),
                        file: std::mem::take(file),
                    };
                }
            }
        }

        let mut known = Self {
            header: hash_of(&header_text(&header)?),
            header_maybe: None,
            objects: HashMap::with_capacity(objects.len()),
            stamps: Arc::new(stamps),
        };
        for (id, (object, hash)) in &objects {
            known.objects.insert(
                id.clone(),
                Known {
                    hash: *hash,
                    maybe: None,
                    order: object.descriptor.order.clone(),
                    parent: object.descriptor.parent.clone(),
                    lost_parent: None,
                    more: packed(&object.descriptor.more),
                },
            );
        }
        let parents = objects
            .values()
            .map(|(object, _)| {
                (
                    object.descriptor.id.as_str(),
                    object.descriptor.parent.as_deref(),
                )
            })
            .collect();
        for (id, parent, problem) in lost_parents(&parents) {
            if let Some(known) = known.objects.get_mut(&id) {
                known.lost_parent = Some(parent);
                known.parent = None;
            }
            problems.push(problem);
        }
        let objects = objects.into_iter().map(|(id, (mut object, _))| {
            if known.objects[&id].lost_parent.is_some() {
                object.descriptor.parent = None;
            }
            object
        });
        let level = join(header, objects.collect());
        Ok((level, known, problems))
    }

    /// The level whose header is `header`, with what `index` knows of its
    /// objects. What their files hold is not known until they are read
    /// ([`Self::was_read`]). `None` when an object has no parent where it says
    /// it has.
    pub(crate) fn of_index(header: &Value, index: &Index) -> Result<Option<Self>> {
        let parents = index.iter();
        let parents = parents.map(|it| (it.id.as_str(), it.parent.as_deref()));
        if !lost_parents(&parents.collect()).is_empty() {
            return Ok(None);
        }
        let objects = index.iter().map(|it| {
            let known = Known {
                hash: UNKNOWN,
                maybe: None,
                order: it.order.clone(),
                parent: it.parent.clone(),
                lost_parent: None,
                more: packed(&it.more),
            };
            (it.id.clone(), known)
        });
        Ok(Some(Self {
            header: hash_of(&header_text(header)?),
            header_maybe: None,
            objects: objects.collect(),
            stamps: Arc::new(index.stamps().collect()),
        }))
    }

    /// Every object the level had when it was read or saved last.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.objects.keys().map(String::as_str)
    }

    pub(crate) fn has(&self, id: &str) -> bool {
        self.objects.contains_key(id)
    }

    /// The object `id` is at the top of the level now, as its parent is not
    /// there. Its file goes on naming that one.
    pub(crate) fn lost_its_parent(&mut self, id: &str) {
        let known = self.objects.get_mut(id);
        if let Some(known) = known.filter(|known| known.parent.is_some()) {
            known.lost_parent = known.parent.take();
        }
    }

    /// The file of an object holds this now. One that names another parent than
    /// is known is left for [`Self::outside`], which tells the caller.
    pub(crate) fn was_read(&mut self, descriptor: &Descriptor, hash: [u8; 32]) {
        let known = self.objects.get_mut(&descriptor.id);
        let is_under = |it: &Known| {
            it.parent == descriptor.parent
                || it.lost_parent.is_some() && it.lost_parent == descriptor.parent
        };
        if let Some(known) = known.filter(|it| is_under(it)) {
            known.hash = hash;
            known.maybe = None;
            known.order.clone_from(&descriptor.order);
            known.more = packed(&descriptor.more);
        }
    }

    /// Write `level` (as a level in one file, parsed from its text) to `path`:
    /// only the files that differ from what they held. An object that is not in
    /// `level` is only deleted when `deleted` has it. `heads` adds to what an
    /// object's file says at its head.
    ///
    /// What another program changed since it was read is not written over
    /// ([`Saved::conflicts`]), but for what it changes while this runs. It is an
    /// error when `path` is not the header of a split level any more. A level
    /// that has no files yet replaces whatever is there.
    ///
    /// It waits while others write the level: not for one of rayon's threads.
    ///
    /// Interrupted at any point, the next [`crate::read`] finds the level as it
    /// was or as it is now. After an error it is the same, and the next save
    /// writes again what this one was to change; an object that only this one
    /// had is among the level's then, so `deleted` has to say if it is gone.
    pub fn save(
        &mut self,
        path: &Path,
        level: &Value,
        deleted: &HashSet<String>,
        heads: &Heads<'_>,
    ) -> Result<Saved> {
        self.save_in_order(path, level, deleted, &HashMap::new(), heads)
    }

    /// [`Self::save`], with where each object is among its siblings: those in
    /// `level` and those that are not. Siblings that all have a place are in
    /// that order; others as well as their files tell.
    pub fn save_in_order(
        &mut self,
        path: &Path,
        level: &Value,
        deleted: &HashSet<String>,
        places: &HashMap<String, u64>,
        heads: &Heads<'_>,
    ) -> Result<Saved> {
        let folder = objects_folder(path);
        // Before the lock: others wait for less.
        let texts = self.texts(level, deleted, places, heads)?;
        let _held = journal::begin(path, &folder)?;
        self.write(path, &folder, texts, deleted)
    }

    /// [`Self::save_in_order`] of what [`Self::texts`] gave, for who holds the lock
    /// from [`journal::begin`].
    pub(crate) fn write(
        &mut self,
        path: &Path,
        folder: &Path,
        (header, texts): Texts,
        deleted: &HashSet<String>,
    ) -> Result<Saved> {
        let header_hash = hash_of(&header);
        let on_disk = self.has_files().then(|| header_on_disk(path));
        let on_disk = on_disk.transpose()?;
        let mut changes = Changes::default();
        let mut saved = Saved::default();
        let mut next = Self {
            header: header_hash,
            header_maybe: None,
            objects: HashMap::with_capacity(texts.len()),
            stamps: Arc::clone(&self.stamps),
        };
        if header_hash != self.header || self.header_maybe.is_some() {
            let fits = [Some(self.header), self.header_maybe, Some(header_hash)];
            if on_disk.is_some() && !fits.contains(&on_disk) {
                saved.header_conflict = true;
                next.header = self.header;
                next.header_maybe = self.header_maybe;
            } else {
                changes.header = Some(text_of(header)?);
            }
        }
        for (id, mut known, text) in texts {
            let before = self.objects.get(&id);
            // Who put it under another object is done with the one it lost.
            if known.parent.is_none() {
                known.lost_parent = before.and_then(|before| before.lost_parent.clone());
            }
            if before.is_none_or(|before| before.maybe.is_some() || before.hash != known.hash) {
                changes.write.insert(file_of(&id), text_of(text)?);
            }
            if next.objects.insert(id.clone(), known).is_some() {
                anyhow::bail!("two objects have the id {id}");
            }
        }
        for (id, known) in &self.objects {
            if next.objects.contains_key(id) {
                continue;
            }
            if deleted.contains(id) {
                changes.delete.push(file_of(id));
            } else {
                saved.missing.push(id.clone());
                next.objects.insert(id.clone(), known.clone());
            }
        }
        let same = changes.look(path, folder)?;
        changes.leave_out(&same.iter().map(|id| file_of(id)).collect());
        for id in same {
            if let Some(known) = next.objects.get(&id) {
                // This is so even if the save fails.
                self.objects.insert(id, known.clone());
            }
        }
        if self.has_files() {
            saved.conflicts = self.conflicts(&changes, &next);
            let files = saved.conflicts.iter().map(|id| file_of(id));
            changes.leave_out(&files.collect());
            for id in &saved.conflicts {
                match self.objects.get(id) {
                    Some(known) => next.objects.insert(id.clone(), known.clone()),
                    None => next.objects.remove(id),
                };
            }
        }
        saved.missing.sort_unstable();
        if let Err(error) = changes.carry_out(path, folder) {
            self.forget(&changes, on_disk, next);
            return Err(error);
        }
        saved.written = changes.write.len();
        saved.deleted = changes.delete.len();
        *self = next;
        Ok(saved)
    }

    fn has_files(&self) -> bool {
        self.header != UNKNOWN
    }

    /// The header and the objects of `level`, as [`Self::save_in_order`] writes
    /// them.
    pub(crate) fn texts(
        &self,
        level: &Value,
        deleted: &HashSet<String>,
        places: &HashMap<String, u64>,
        heads: &Heads<'_>,
    ) -> Result<Texts> {
        let (header, objects) = self.split(level, deleted, places)?;
        let texts = objects.into_par_iter().map(|(mut object, value)| {
            let before = self.objects.get(&object.descriptor.id);
            object.descriptor.placeless = heads.placeless.contains(&object.descriptor.id);
            // It is the same object if it is with what its file says already.
            object.descriptor.more = before.map_or_else(Map::new, |it| unpacked(&it.more));
            let mut text = object.text()?;
            let mut hash = hash_of(&text);
            if before.is_none_or(|before| before.hash != hash) {
                object.descriptor.more = (heads.more)(value);
                text = object.text()?;
                hash = hash_of(&text);
            }
            let known = Known {
                hash,
                maybe: None,
                more: packed(&object.descriptor.more),
                order: std::mem::take(&mut object.descriptor.order),
                parent: text_at(value, "parent").map(str::to_owned),
                lost_parent: None,
            };
            Ok((object.descriptor.id, known, text))
        });
        Ok((header_text(&header)?, texts.collect::<Result<_>>()?))
    }

    /// `level` as a header and objects, each with the value it is made of. The
    /// places of new ones are found among all siblings, those that are not in
    /// `level` too: which parts of a level are open does not change its files.
    fn split<'a>(
        &self,
        level: &'a Value,
        deleted: &HashSet<String>,
        order_of: &HashMap<String, u64>,
    ) -> Result<(Value, Vec<(Object, &'a Value)>)> {
        let mut header = level.as_object().context("a level is an object")?.clone();
        // Sections of the objects.
        header.remove("objects");
        header.remove("components");
        header.insert("version".into(), SPLIT_VERSION.into());
        let list = level.get("objects").and_then(Value::as_array);
        let list = list.map_or(&[][..], Vec::as_slice);
        let text = text_at;
        let ids: HashSet<&str> = list.iter().filter_map(|value| text(value, "id")).collect();
        let mut missing: HashMap<Option<&str>, Vec<(&str, &str)>> = HashMap::new();
        for (id, known) in &self.objects {
            if !ids.contains(id.as_str()) && !deleted.contains(id) {
                let siblings = missing.entry(known.parent.as_deref()).or_default();
                siblings.push((&known.order, id));
            }
        }

        let mut siblings: BTreeMap<Option<&str>, Vec<usize>> = BTreeMap::new();
        for (place, value) in list.iter().enumerate() {
            text(value, "id").context("an object has no id")?;
            let parent = text(value, "parent");
            siblings.entry(parent).or_default().push(place);
        }
        let mut orders = vec![String::new(); list.len()];
        for (parent, places) in &siblings {
            let of = |place: &usize| {
                let id = text(&list[*place], "id").unwrap_or_default();
                // A key says nothing among other siblings.
                let known = self.objects.get(id);
                let known = known.filter(|known| known.parent.as_deref() == *parent);
                (id, known.map(|known| known.order.as_str()))
            };
            let here: Vec<_> = places.iter().map(of).collect();
            let missing = missing.remove(parent).unwrap_or_default();
            let mut all = with_missing(&here, missing);
            let place = |sibling: &(Option<usize>, Sibling)| order_of.get(sibling.1 .0);
            if all.iter().all(|sibling| place(sibling).is_some()) {
                all.sort_by_key(place);
            }
            let siblings: Vec<_> = all.iter().map(|(_, sibling)| *sibling).collect();
            // The missing ones have no number, and their files are not written.
            let keys = order::assign(&siblings, |place| all[place].0.is_none());
            for ((place, _), key) in all.iter().zip(keys) {
                if let Some(place) = place {
                    orders[places[*place]] = key;
                }
            }
        }
        let mut objects = Vec::with_capacity(list.len());
        for (value, order) in list.iter().zip(orders) {
            let map = value.as_object().context("an object is no object")?;
            let id = text(value, "id").unwrap_or_default();
            let components = level.get("components").and_then(|all| all.get(id));
            let mut object = Object::new(map, components, order);
            // Its parent may come back: another branch has it, or its file
            // could not be read.
            let lost = self.objects.get(id).and_then(|it| it.lost_parent.as_ref());
            if let (None, Some(lost)) = (&object.descriptor.parent, lost) {
                if !ids.contains(lost.as_str()) {
                    object.descriptor.parent = Some(lost.clone());
                }
            }
            objects.push((object, value));
        }
        Ok((Value::Object(header), objects))
    }
}

fn text_at<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// An id and its key, if it has one.
type Sibling<'a> = (&'a str, Option<&'a str>);

/// The siblings `here` in their order, each with its number, and among them the
/// `missing` ones (key, id) where their keys put them. What is new at the end
/// of `here` stays at the end.
fn with_missing<'a>(
    here: &[Sibling<'a>],
    mut missing: Vec<(&'a str, &'a str)>,
) -> Vec<(Option<usize>, Sibling<'a>)> {
    missing.sort_unstable();
    let old = here.iter().rposition(|(_, key)| key.is_some());
    let end = old.map_or(0, |last| last + 1);
    let mut missing = missing.into_iter().peekable();
    let mut all = Vec::with_capacity(here.len() + missing.len());
    for (number, sibling) in here.iter().enumerate() {
        let before = |(key, id): &(&str, &str)| match sibling {
            (own, Some(own_key)) => (*key, *id) < (*own_key, *own),
            _ => number >= end,
        };
        while let Some((key, id)) = missing.next_if(before) {
            all.push((None, (id, Some(key))));
        }
        all.push((Some(number), *sibling));
    }
    all.extend(missing.map(|(key, id)| (None, (id, Some(key)))));
    all
}

/// The header without what is not shared.
pub(crate) fn header_text(header: &Value) -> Result<Vec<u8>> {
    let mut header = header.clone();
    for (section, keys) in NOT_SHARED {
        if let Some(section) = header.get_mut(section).and_then(Value::as_object_mut) {
            for key in keys {
                section.remove(*key);
            }
        }
        let empty = |section: &Value| section.as_object().is_some_and(Map::is_empty);
        if header.get(section).is_some_and(empty) {
            if let Some(header) = header.as_object_mut() {
                header.remove(section);
            }
        }
    }
    crate::text(&header)
}

fn text_of(bytes: Vec<u8>) -> Result<String> {
    Ok(String::from_utf8(bytes)?)
}

/// The longest `scene_path` that is built from the names above an object.
const MAX_SCENE_PATH: usize = 1024;

/// A level in one file. Every parent is there, and before its children.
pub(crate) fn join(header: Value, objects: Vec<Object>) -> Value {
    let mut children: HashMap<Option<String>, Vec<usize>> = HashMap::new();
    for (place, object) in objects.iter().enumerate() {
        let parent = object.descriptor.parent.clone();
        children.entry(parent).or_default().push(place);
    }
    let of = |place: usize| &objects[place].descriptor;
    for places in children.values_mut() {
        places.sort_by_key(|place| (&of(*place).order, &of(*place).id));
    }
    let under = |parent: Option<&String>| {
        let places = children.get(&parent.cloned());
        places.map_or(&[][..], Vec::as_slice)
    };
    let mut list = Vec::with_capacity(objects.len());
    let mut components = Map::new();
    // What comes next, and the names above it.
    let mut next: Vec<(usize, String)> = Vec::new();
    next.extend(
        under(None)
            .iter()
            .rev()
            .map(|place| (*place, String::new())),
    );
    while let Some((place, above)) = next.pop() {
        let Object {
            descriptor,
            object,
            components: own,
        } = &objects[place];
        let mut object = object.clone();
        // Every object below repeats the names above it, so a path has a length
        // limit: past it the path starts over, and files cannot ask for memory
        // that grows with names times depth.
        let scene_path = match above.len() + descriptor.name.len() <= MAX_SCENE_PATH {
            true => format!("{above}{}", descriptor.name),
            false => descriptor.name.clone(),
        };
        let below = under(Some(&descriptor.id));
        let ids: Vec<&str> = below.iter().map(|place| of(*place).id.as_str()).collect();
        object.insert("id".into(), descriptor.id.clone().into());
        object.insert("name".into(), descriptor.name.clone().into());
        object.insert("parent".into(), json!(descriptor.parent));
        if !descriptor.transform.is_null() {
            object.insert("transform".into(), descriptor.transform.clone());
        }
        if !descriptor.object_type.is_null() {
            object.insert("object_type".into(), descriptor.object_type.clone());
        }
        object.insert("children".into(), json!(ids));
        object.insert("scene_path".into(), scene_path.clone().into());
        list.push(Value::Object(object));
        if let Some(own) = own {
            components.insert(descriptor.id.clone(), own.clone());
        }
        let below = below.iter().rev();
        let passed_down = match scene_path.len() < MAX_SCENE_PATH {
            true => format!("{scene_path}/"),
            false => String::new(),
        };
        next.extend(below.map(|place| (*place, passed_down.clone())));
    }
    let mut level = match header {
        Value::Object(header) => header,
        _ => Map::new(),
    };
    level.insert("version".into(), OBJECTS_VERSION.into());
    level.insert("objects".into(), list.into());
    level.insert("components".into(), components.into());
    Value::Object(level)
}

#[cfg(test)]
mod scene_path_tests {
    use super::*;

    #[test]
    fn a_very_deep_chain_has_paths_of_a_bounded_length() {
        let objects = (0..10_000)
            .map(|at| Object {
                descriptor: crate::Descriptor {
                    id: at.to_string(),
                    name: "crate".into(),
                    parent: (at > 0).then(|| (at - 1).to_string()),
                    ..Default::default()
                },
                object: Map::new(),
                components: None,
            })
            .collect();
        let level = join(Value::Null, objects);
        let objects = level["objects"].as_array().expect("a list");
        assert_eq!(objects.len(), 10_000);
        assert_eq!(objects[1]["scene_path"], "crate/crate");
        let longest = objects.iter().filter_map(|o| o["scene_path"].as_str());
        assert!(longest.map(str::len).max() <= Some(MAX_SCENE_PATH));
    }
}
