//! A level with a file for each object.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use engine_fs::virtual_fs;
use rayon::prelude::*;
use serde_json::{json, Map, Value};

use crate::index::Index;
use crate::journal::Changes;
use crate::object::{file_of, Descriptor, Object};
use crate::{hash_of, objects_folder, order, Problem, OBJECTS_VERSION, SPLIT_VERSION};

/// Belongs to who has the level open, or to one save; in no file of a split
/// level.
const NOT_SHARED: [(&str, &[&str]); 2] = [
    ("editor", &["camera"]),
    ("metadata", &["modified", "editor_version"]),
];

/// The files of a split level as they were read or written last: what a save
/// has to change.
#[derive(Clone, Debug, Default)]
pub struct SplitLevel {
    header: [u8; 32],
    objects: HashMap<String, Known>,
}

#[derive(Clone, Debug)]
struct Known {
    hash: [u8; 32],
    order: String,
    /// The object it is under in the level.
    parent: Option<String>,
    /// It says so, but there is no such object to be under.
    lost_parent: Option<String>,
}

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
}

impl SplitLevel {
    /// The level whose header `path` is `header`, as a level in one file.
    pub(crate) fn read(path: &Path, header: Value) -> Result<(Value, Self, Vec<Problem>)> {
        let folder = objects_folder(path);
        let files = object_files(&folder)?;
        let read = files.into_par_iter().map(|file| {
            let object = virtual_fs::read_file(&file).and_then(|bytes| {
                let object = Object::from_text(&bytes)?;
                Ok((object, hash_of(&bytes)))
            });
            (file, object)
        });
        let read: Vec<_> = read.collect();

        let mut problems = Vec::new();
        let mut objects: BTreeMap<String, (Object, [u8; 32])> = BTreeMap::new();
        for (file, object) in read {
            match object {
                Ok((object, hash)) => {
                    let id = object.descriptor.id.clone();
                    // The one a save writes is where it belongs.
                    if file == folder.join(file_of(&id)) {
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
            objects: HashMap::with_capacity(objects.len()),
        };
        for (id, (object, hash)) in &objects {
            known.objects.insert(
                id.clone(),
                Known {
                    hash: *hash,
                    order: object.descriptor.order.clone(),
                    parent: object.descriptor.parent.clone(),
                    lost_parent: None,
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
                // No text has this one.
                hash: [0; 32],
                order: it.order.clone(),
                parent: it.parent.clone(),
                lost_parent: None,
            };
            (it.id.clone(), known)
        });
        Ok(Some(Self {
            header: hash_of(&header_text(header)?),
            objects: objects.collect(),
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
        if let Some(known) = self.objects.get_mut(id) {
            known.lost_parent = known.parent.take();
        }
    }

    /// The file of an object holds this now.
    pub(crate) fn was_read(&mut self, descriptor: &Descriptor, hash: [u8; 32]) {
        if let Some(known) = self.objects.get_mut(&descriptor.id) {
            known.hash = hash;
            known.order.clone_from(&descriptor.order);
        }
    }

    /// Write `level` (as a level in one file, parsed from its text) to `path`:
    /// only the files that differ from what they held. An object that is not in
    /// `level` is only deleted when `deleted` has it. `describe` sets what only
    /// the caller knows of an object ([`Descriptor::placeless`],
    /// [`Descriptor::more`]).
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
        describe: &(dyn Fn(&Value, &mut Descriptor) + Sync),
    ) -> Result<Saved> {
        self.save_in_order(path, level, deleted, &HashMap::new(), describe)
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
        describe: &(dyn Fn(&Value, &mut Descriptor) + Sync),
    ) -> Result<Saved> {
        let (header, objects) = self.split(level, deleted, places)?;
        let folder = objects_folder(path);
        let header = header_text(&header)?;
        let header_hash = hash_of(&header);
        let texts = objects.into_par_iter().map(|(mut object, value)| {
            describe(value, &mut object.descriptor);
            let text = object.text()?;
            let known = Known {
                hash: hash_of(&text),
                order: std::mem::take(&mut object.descriptor.order),
                parent: text_at(value, "parent").map(str::to_owned),
                lost_parent: None,
            };
            Ok((object.descriptor.id, known, text))
        });
        let texts: Vec<(String, Known, Vec<u8>)> = texts.collect::<Result<_>>()?;

        let mut changes = Changes::default();
        if header_hash != self.header {
            changes.header = Some(text_of(header)?);
        }
        let mut saved = Saved::default();
        let mut next = Self {
            header: header_hash,
            objects: HashMap::with_capacity(texts.len()),
        };
        for (id, mut known, text) in texts {
            let before = self.objects.get(&id);
            // Who put it under another object is done with the one it lost.
            if known.parent.is_none() {
                known.lost_parent = before.and_then(|before| before.lost_parent.clone());
            }
            if before.is_none_or(|before| before.hash != known.hash) {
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
        saved.missing.sort_unstable();
        saved.written = changes.write.len();
        saved.deleted = changes.delete.len();
        if let Err(error) = changes.carry_out(path, &folder) {
            self.forget(&changes, next);
            return Err(error);
        }
        *self = next;
        Ok(saved)
    }

    /// The save that was to do `changes`, and to make this `next`, failed. Each of
    /// their files may hold what it did before or what the save wrote, so the next
    /// save writes or deletes all of them again.
    fn forget(&mut self, changes: &Changes, next: Self) {
        // No text has this hash.
        const UNKNOWN: [u8; 32] = [0; 32];
        if changes.header.is_some() {
            self.header = UNKNOWN;
        }
        for (id, known) in &mut self.objects {
            // What a save neither has nor deletes is in `next` too.
            if !next.objects.contains_key(id) {
                known.hash = UNKNOWN;
            }
        }
        for (id, known) in next.objects {
            if changes.write.contains_key(&file_of(&id)) {
                self.objects.entry(id).or_insert(known).hash = UNKNOWN;
            }
        }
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

/// Every object file under `folder`, sorted.
pub(crate) fn object_files(folder: &Path) -> Result<Vec<PathBuf>> {
    if !virtual_fs::exists(folder)? {
        return Ok(Vec::new());
    }
    let parts = virtual_fs::list_dir(folder)?.into_par_iter();
    let parts = parts.filter(|part| part.is_dir).map(|part| {
        let part = folder.join(part.name);
        let files = virtual_fs::list_dir(&part)?.into_iter();
        let files = files.filter(|file| !file.is_dir && file.name.ends_with(".object"));
        Ok(files.map(|file| part.join(file.name)).collect::<Vec<_>>())
    });
    let parts: Vec<Vec<PathBuf>> = parts.collect::<Result<_>>()?;
    let mut files: Vec<PathBuf> = parts.into_iter().flatten().collect();
    files.sort_unstable();
    Ok(files)
}

/// The header without what is not shared.
fn header_text(header: &Value) -> Result<Vec<u8>> {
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

/// The objects whose parent is not there, or that are under themselves, and
/// the parent they name. Of a ring only the one with the lowest id.
fn lost_parents(parents: &BTreeMap<&str, Option<&str>>) -> Vec<(String, String, Problem)> {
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
        let scene_path = format!("{above}{}", descriptor.name);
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
        next.extend(below.map(|place| (*place, format!("{scene_path}/"))));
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
