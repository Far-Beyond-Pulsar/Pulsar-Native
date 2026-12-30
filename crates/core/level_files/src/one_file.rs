//! A level in one file: what a merge or a hand left in it is put right when it is read, and a
//! save can tell whether the file is still the one that was read.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::object::lost_parents;
use crate::Problem;

/// The key of a component's own id in its data (`pulsar_world_registry::instances`). A level
/// holds each once.
const INSTANCE_ID: &str = "__instance_id";

/// What the file of a level in one file held at one time. Its line ends do not count: version
/// control may write others.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileVersion([u8; 32]);

impl FileVersion {
    pub(crate) fn of(text: &[u8]) -> Self {
        Self(crate::hash_of(text))
    }
}

/// Whether [`put_right`] leaves the level in `text` as it is. Also for a text that is no level.
pub(crate) fn is_right(text: &str) -> bool {
    #[derive(Deserialize)]
    struct Object {
        id: Option<String>,
        parent: Option<String>,
    }
    #[derive(Deserialize)]
    struct Level {
        objects: Vec<Object>,
    }
    let Ok(level) = serde_json::from_str::<Level>(text) else {
        return true;
    };
    let mut there = HashSet::with_capacity(level.objects.len());
    level.objects.iter().all(|object| {
        let has_parent = object
            .parent
            .as_deref()
            .is_none_or(|parent| there.contains(parent));
        let id = object.id.as_deref().unwrap_or_default();
        has_parent && (id.is_empty() || there.insert(id))
    })
}

/// Bring the objects of `level`, whose file holds `text`, into a form that every loader takes
/// without losing one:
///
/// - A parent comes before what is under it. The order is otherwise the file's.
/// - An object that has the id of an earlier one gets its own, with its components. The same
///   id each time the file is read. One that is the same in everything is left out.
/// - An object whose parent is not there, or that is under itself, is at the top.
pub(crate) fn put_right(text: &[u8], level: &mut Value) -> Vec<Problem> {
    let mut problems = own_ids(text, level);
    let Some(objects) = level.get_mut("objects").and_then(Value::as_array_mut) else {
        return problems;
    };
    // One without an id is no parent, and gets its id when it is loaded.
    let parents: BTreeMap<&str, Option<&str>> = objects
        .iter()
        .filter(|object| !id(object).is_empty())
        .map(|object| (id(object), parent(object)))
        .collect();
    let of_nobody = |object: &Value| {
        let parent = parent(object).filter(|it| id(object).is_empty() && !parents.contains_key(it));
        parent.map(str::to_owned)
    };
    let of_nobody: Vec<Option<String>> = objects.iter().map(of_nobody).collect();
    let lost = lost_parents(&parents);
    if !lost.is_empty() {
        let at_top: HashSet<String> = lost.iter().map(|(id, ..)| id.clone()).collect();
        for object in objects.iter_mut().filter(|it| at_top.contains(id(it))) {
            object["parent"] = Value::Null;
        }
        problems.extend(lost.into_iter().map(|(_, _, problem)| problem));
    }
    for (object, parent) in objects.iter_mut().zip(of_nobody) {
        if let Some(parent) = parent {
            object["parent"] = Value::Null;
            let id = object["name"].as_str().unwrap_or_default().to_owned();
            problems.push(Problem::NoParent { id, parent });
        }
    }
    *objects = parents_first(std::mem::take(objects));
    problems
}

fn id(object: &Value) -> &str {
    object.get("id").and_then(Value::as_str).unwrap_or_default()
}

fn parent(object: &Value) -> Option<&str> {
    object.get("parent").and_then(Value::as_str)
}

/// Every parent of `objects` is one of them, and none is under itself.
fn parents_first(objects: Vec<Value>) -> Vec<Value> {
    let mut ordered = Vec::with_capacity(objects.len());
    let mut there: HashSet<String> = HashSet::with_capacity(objects.len());
    let mut waiting: HashMap<String, Vec<Value>> = HashMap::new();
    for object in objects {
        if let Some(parent) = parent(&object).filter(|it| !there.contains(*it)) {
            waiting.entry(parent.to_owned()).or_default().push(object);
            continue;
        }
        let mut next = vec![object];
        while let Some(object) = next.pop() {
            let id = id(&object).to_owned();
            next.extend(waiting.remove(&id).into_iter().flatten().rev());
            there.insert(id);
            ordered.push(object);
        }
    }
    // None, but an object is never dropped for that.
    ordered.extend(waiting.into_values().flatten());
    ordered
}

/// Give each object that has the id of an earlier one another id.
fn own_ids(text: &[u8], level: &mut Value) -> Vec<Problem> {
    let Some(objects) = level.get("objects").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut there: HashSet<String> = HashSet::with_capacity(objects.len());
    let again = |object: &&Value| !id(object).is_empty() && !there.insert(id(object).to_owned());
    if objects.iter().filter(again).count() == 0 {
        return Vec::new();
    }
    // `level` has only the last entry of each id.
    let mut entries: HashMap<String, Vec<Value>> = HashMap::new();
    for (id, components) in serde_json::from_slice::<Entries>(text).map_or(Vec::new(), |it| it.0) {
        entries.entry(id).or_default().push(components);
    }

    let mut problems = Vec::new();
    let mut found: HashMap<String, Vec<(Value, Value)>> = HashMap::new();
    let mut added: Vec<(String, Value)> = Vec::new();
    let objects = level["objects"].as_array_mut().map(std::mem::take);
    let mut kept = Vec::new();
    for mut object in objects.into_iter().flatten() {
        let shared = id(&object).to_owned();
        if shared.is_empty() {
            kept.push(object);
            continue;
        }
        let earlier = found.entry(shared.clone()).or_default();
        // A merge that found both sides' components equal left one entry for both objects.
        let of = entries.get(&shared).map_or(&[][..], Vec::as_slice);
        let components = of.get(earlier.len()).or(of.last()).cloned();
        let components = components.unwrap_or(Value::Null);
        if earlier
            .iter()
            .any(|(other, theirs)| *other == object && *theirs == components)
        {
            continue;
        }
        let place = earlier.len();
        earlier.push((object.clone(), components.clone()));
        if place == 0 {
            added.push((shared, components));
            kept.push(object);
            continue;
        }
        let mut own = String::new();
        for attempt in 0.. {
            own = crate::convert::unique_id(&shared, &format!("{place} {attempt}"));
            if there.insert(own.clone()) {
                break;
            }
        }
        object["id"] = own.clone().into();
        problems.push(Problem::SharedId {
            id: shared,
            name: object["name"].as_str().unwrap_or_default().to_owned(),
            own: own.clone(),
        });
        let mut components = components;
        own_instance_ids(&mut components, &own);
        added.push((own, components));
        kept.push(object);
    }
    level["objects"] = Value::Array(kept);
    if !level.get("components").is_some_and(Value::is_object) {
        level["components"] = Value::Object(Map::new());
    }
    for (id, components) in added {
        if !components.is_null() {
            level["components"][id] = components;
        }
    }
    problems
}

/// The components of an object that was given the id `object` may be copies of another one's.
fn own_instance_ids(components: &mut Value, object: &str) {
    let records = components.as_array_mut().into_iter().flatten();
    for record in records {
        if let Some(Value::String(id)) = record
            .get_mut("data")
            .and_then(|data| data.get_mut(INSTANCE_ID))
        {
            *id = crate::convert::unique_id(object, id).replace('-', "");
        }
    }
}

/// The entries of a level's `components`, those with the same key too, in the text's order.
struct Entries(Vec<(String, Value)>);

impl<'de> Deserialize<'de> for Entries {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Level;
        impl<'de> Visitor<'de> for Level {
            type Value = Entries;

            fn expecting(&self, out: &mut fmt::Formatter) -> fmt::Result {
                out.write_str("a level")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Entries, A::Error> {
                let mut entries = Vec::new();
                while let Some(key) = map.next_key::<String>()? {
                    if key == "components" {
                        entries.extend(map.next_value::<Pairs>()?.0);
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(Entries(entries))
            }
        }
        from.deserialize_map(Level)
    }
}

struct Pairs(Vec<(String, Value)>);

impl<'de> Deserialize<'de> for Pairs {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct All;
        impl<'de> Visitor<'de> for All {
            type Value = Pairs;

            fn expecting(&self, out: &mut fmt::Formatter) -> fmt::Result {
                out.write_str("components by object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Pairs, A::Error> {
                let mut pairs = Vec::new();
                while let Some(pair) = map.next_entry()? {
                    pairs.push(pair);
                }
                Ok(Pairs(pairs))
            }
        }
        from.deserialize_map(All)
    }
}
