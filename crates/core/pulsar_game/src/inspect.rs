//! Asking the game that Play runs in the editor. Here: reading its objects,
//! and the script variables and component fields of the ones asked for
//! (calling a method is [`crate::play_call`]).
//!
//! The editor asks on the game's thread, between two frames, with a request in
//! JSON ([`PieSession::request`]), so a game library answers as an in-editor
//! game does. A read changes nothing. Long lists and values are cut, and the
//! answer says so.

use engine_backend::scene::level_instances::InternalPart;
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::{attachments, Name, SceneWorldExt};
use pulsar_scenedb::{Entity, World};
use pulsar_script_runtime::{value_to_json_naming, ScriptRuntime};
use pulsar_script_vm::Value;
use pulsar_world_registry::pulsar_scene_model::hierarchy_transform::world_transform_of;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value as Json};

use crate::embed::PieSession;
use crate::play_call::Call;
use crate::scripting::ScriptDriver;

/// Objects of one listing, and the most a caller may ask for.
pub const DEFAULT_LISTED: usize = 100;
pub const MAX_LISTED: usize = 200;
/// The most objects read in detail in one answer.
pub const MAX_DETAILED: usize = 16;
/// The most entries of a list or a map that are written.
pub(crate) const MAX_ITEMS: usize = 50;
/// The most characters of one string.
const MAX_CHARS: usize = 500;
/// How deep a value is written.
const MAX_DEPTH: usize = 6;
/// The bytes of variables and fields one answer holds at most.
pub(crate) const MAX_DETAIL_BYTES: usize = 32 * 1024;
/// Stands where a value would take the answer past that.
pub(crate) const LEFT_OUT: &str = "<left out for size>";

/// What the editor asks of the running game.
#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    Inspect(Inspect),
    Call(Call),
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct Inspect {
    /// Ids or names of the objects whose variables and fields are wanted.
    pub objects: Vec<String>,
    /// List only objects whose name contains this, case ignored.
    pub name_contains: Option<String>,
    /// List only objects of this class.
    pub class: Option<String>,
    pub offset: usize,
    /// 0 for [`DEFAULT_LISTED`].
    pub limit: usize,
    pub condition: Option<Condition>,
    /// Answer with the condition alone while it does not hold.
    pub only_when_met: bool,
}

/// A variable or a component field of one object, against a value.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    /// The object's id or name.
    pub object: String,
    #[serde(default)]
    pub variable: Option<String>,
    #[serde(default)]
    pub component: Option<String>,
    /// A dotted path into the component's fields.
    #[serde(default)]
    pub field: Option<String>,
    pub op: Op,
    pub value: Json,
    /// The id the object had at the last look, so a wait need not search
    /// every object again each frame.
    #[serde(default)]
    pub pinned: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Equals,
    NotEquals,
    Greater,
    GreaterOrEqual,
    Less,
    LessOrEqual,
}

impl Condition {
    /// What is wrong with it whatever the game holds.
    pub fn check(&self) -> Result<(), String> {
        match (&self.variable, &self.component, &self.field) {
            (Some(_), None, None) | (None, Some(_), Some(_)) => {}
            _ => {
                return Err(
                    "a condition names either `variable`, or `component` and `field`".into(),
                )
            }
        }
        if !matches!(self.op, Op::Equals | Op::NotEquals) && !self.value.is_number() {
            return Err("`greater` and `less` compare numbers: `value` must be a number".into());
        }
        Ok(())
    }
}

/// How a condition stands.
struct Look {
    met: bool,
    /// The object it was found on.
    object: Option<String>,
    /// The value now, cut.
    current: Option<Json>,
    /// Why there is no value to compare.
    why: Option<String>,
}

impl Look {
    fn absent(object: Option<String>, why: String) -> Self {
        Self {
            met: false,
            object,
            current: None,
            why: Some(why),
        }
    }

    fn to_json(&self) -> Json {
        let mut out = json!({ "met": self.met });
        if let Some(object) = &self.object {
            out["object_id"] = object.clone().into();
        }
        if let Some(current) = &self.current {
            let mut room = MAX_DETAIL_BYTES;
            out["current"] = match fits(current, &mut room) {
                true => current.clone(),
                false => LEFT_OUT.into(),
            };
        }
        if let Some(why) = &self.why {
            out["why"] = why.clone().into();
        }
        out
    }
}

impl PieSession {
    /// Answer one [`Request`] in JSON: `{"ok": ..}` or `{"error": ".."}`.
    pub fn request(&self, request: &str) -> String {
        let answer = serde_json::from_str::<Request>(request)
            .map_err(|error| format!("this game does not understand the request: {error}"))
            .and_then(|request| match request {
                Request::Inspect(query) => self.inspect(&query),
                Request::Call(call) => self.call(&call),
            });
        match answer {
            Ok(value) => json!({ "ok": value }),
            Err(error) => json!({ "error": error }),
        }
        .to_string()
    }

    /// Read the game as it stands now.
    pub fn inspect(&self, query: &Inspect) -> Result<Json, String> {
        // The driver before the world, as a tick takes them.
        let driver = self.tick_loop.scripts.as_ref().map(|driver| {
            driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        });
        let scripts = driver.as_deref();
        let store = self.tick_loop.scene_store.read_traced();
        let world = &store.world;

        let look = match &query.condition {
            Some(condition) => Some(look(world, scripts, condition)?),
            None => None,
        };
        let mut out = json!({
            "frame": self.tick_loop.ticks(),
            "paused": self.tick_loop.is_paused(),
        });
        if let Some(look) = &look {
            out["condition"] = look.to_json();
            if query.only_when_met && !look.met {
                return Ok(out);
            }
        }

        // The listing, unless only named objects were asked about.
        let filtered = query.name_contains.is_some() || query.class.is_some();
        let listing = query.objects.is_empty() || filtered || query.offset > 0 || query.limit > 0;
        if listing {
            list(world, scripts, query, &mut out);
        }
        if !query.objects.is_empty() {
            details(world, scripts, &query.objects, &mut out);
        }
        Ok(out)
    }
}

/// Every object of the world that a person sees in the hierarchy.
pub(crate) fn objects(world: &World) -> impl Iterator<Item = Entity> + '_ {
    world
        .descendants_of(None)
        .into_iter()
        .filter(move |&entity| world.get::<InternalPart>(entity).is_none())
}

pub(crate) fn name_of(world: &World, entity: Entity) -> &str {
    world.get::<Name>(entity).map_or("", |name| name.0.as_str())
}

/// The class the object runs, or was placed from.
fn class_of(world: &World, scripts: Option<&ScriptDriver>, entity: Entity) -> Option<String> {
    let running = scripts.and_then(|driver| {
        let instance = driver.instance_of(entity)?;
        driver.runtime().class_of(instance).map(str::to_owned)
    });
    running.or_else(|| {
        pulsar_class::world::class_instance_of(world, entity)
            .map(|placed| placed.class_name)
            .filter(|name| !name.is_empty())
    })
}

/// What one object is and where it is.
fn summary(world: &World, scripts: Option<&ScriptDriver>, entity: Entity) -> Json {
    let mut out = json!({
        "id": world.stable_id_of(entity),
        "name": cut_text(name_of(world, entity), &mut false),
    });
    if let Some(class) = class_of(world, scripts, entity) {
        out["class"] = class.into();
    }
    if let Some(transform) = world_transform_of(world, entity) {
        out["position"] = json!(transform.position);
        out["rotation"] = json!(transform.rotation);
    }
    out
}

fn list(world: &World, scripts: Option<&ScriptDriver>, query: &Inspect, out: &mut Json) {
    let needle = query.name_contains.as_ref().map(|text| text.to_lowercase());
    let matched: Vec<Entity> = objects(world)
        .filter(|&entity| {
            needle
                .as_ref()
                .is_none_or(|text| name_of(world, entity).to_lowercase().contains(text))
        })
        .filter(|&entity| {
            query.class.as_ref().is_none_or(|class| {
                class_of(world, scripts, entity).is_some_and(|it| it.eq_ignore_ascii_case(class))
            })
        })
        .collect();
    let limit = match query.limit {
        0 => DEFAULT_LISTED,
        limit => limit.min(MAX_LISTED),
    };
    let listed: Vec<Json> = matched
        .iter()
        .skip(query.offset)
        .take(limit)
        .map(|&entity| summary(world, scripts, entity))
        .collect();
    let next = query.offset.saturating_add(listed.len());
    out["total_objects"] = matched.len().into();
    out["offset"] = query.offset.into();
    if next < matched.len() {
        out["next_offset"] = next.into();
    }
    out["objects"] = listed.into();
}

/// The object with this id, else every object with this name.
pub(crate) fn find(world: &World, wanted: &str) -> Vec<Entity> {
    match world.entity_for(wanted) {
        Some(entity) => vec![entity],
        None => objects(world)
            .filter(|&entity| name_of(world, entity) == wanted)
            .collect(),
    }
}

/// An entity inside a value, as the object's id.
pub(crate) fn entity_name(world: &World) -> impl Fn(Entity) -> Json + '_ {
    move |entity| world.stable_id_of(entity).map_or(Json::Null, Json::from)
}

fn details(world: &World, scripts: Option<&ScriptDriver>, wanted: &[String], out: &mut Json) {
    let mut found = Vec::new();
    let mut missing = Vec::new();
    let mut more = 0;
    for name in wanted {
        let matches = find(world, name);
        if matches.is_empty() {
            missing.push(Json::from(cut_text(name, &mut false)));
        }
        for entity in matches {
            if found.contains(&entity) {
                continue;
            }
            if found.len() < MAX_DETAILED {
                found.push(entity);
            } else {
                more += 1;
            }
        }
    }
    let mut room = MAX_DETAIL_BYTES;
    let details: Vec<Json> = found
        .into_iter()
        .map(|entity| detail(world, scripts, entity, &mut room))
        .collect();
    out["details"] = details.into();
    if !missing.is_empty() {
        out["missing"] = missing.into();
    }
    if more > 0 {
        out["objects_not_read"] = more.into();
    }
}

/// Whether `value` still fits in `room`, which it then takes.
pub(crate) fn fits(value: &Json, room: &mut usize) -> bool {
    let size = value.to_string().len();
    let fits = size <= *room;
    if fits {
        *room -= size;
    }
    fits
}

/// One object with its script variables and component fields.
fn detail(world: &World, scripts: Option<&ScriptDriver>, entity: Entity, room: &mut usize) -> Json {
    let mut out = summary(world, scripts, entity);
    let mut cut = false;
    let mut left_out = 0;

    let instance = scripts.and_then(|driver| Some((driver, driver.instance_of(entity)?)));
    if let Some((driver, instance)) = instance {
        let mut variables = Map::new();
        for (name, value) in driver.runtime().variables(instance) {
            let value = variable_json(value, &entity_name(world), 0, &mut cut);
            let value = if fits(&value, room) {
                value
            } else {
                left_out += 1;
                LEFT_OUT.into()
            };
            variables.insert(name.to_owned(), value);
        }
        out["variables"] = variables.into();
    }

    let mut components = Vec::new();
    for component in attachments::instances(world, entity) {
        let Some(class) = attachments::meta(world, component).map(|meta| meta.class_name.as_str())
        else {
            continue;
        };
        // The class is said above, and its data is the level's overrides.
        if class == pulsar_class::CLASS_INSTANCE || pulsar_world_registry::is_internal(class) {
            continue;
        }
        let mut entry = json!({
            "class_name": class,
            "enabled": attachments::is_enabled(world, component),
        });
        match fields_of(world, component) {
            Ok(fields) => {
                let fields = cut_json(fields, 0, &mut cut);
                entry["fields"] = if fits(&fields, room) {
                    fields
                } else {
                    left_out += 1;
                    LEFT_OUT.into()
                };
            }
            Err(why) => entry["unreadable"] = why.into(),
        }
        components.push(entry);
    }
    out["components"] = components.into();

    if left_out > 0 {
        out["left_out_for_size"] = left_out.into();
        cut = true;
    }
    if cut {
        out["cut"] = true.into();
    }
    out
}

/// A component's fields as JSON.
fn fields_of(world: &World, component: Entity) -> Result<Json, String> {
    let class = pulsar_world_registry::instance_engine_class(world, component)
        .ok_or("the component has no value in this build")?;
    class.to_json().map_err(|error| error.to_string())
}

pub(crate) fn cut_text(text: &str, cut: &mut bool) -> String {
    match text.char_indices().nth(MAX_CHARS) {
        None => text.to_owned(),
        Some((end, _)) => {
            *cut = true;
            format!("{}... ({} characters)", &text[..end], text.chars().count())
        }
    }
}

/// A script value, no more of it converted than is written.
pub(crate) fn variable_json(
    value: &Value,
    name: &dyn Fn(Entity) -> Json,
    depth: usize,
    cut: &mut bool,
) -> Json {
    if depth > MAX_DEPTH {
        *cut = true;
        return "...".into();
    }
    let mut inner = |value: &Value| variable_json(value, name, depth + 1, cut);
    let (items, total): (Vec<Json>, usize) = match value {
        Value::List(list) => (
            list.iter().take(MAX_ITEMS).map(&mut inner).collect(),
            list.len(),
        ),
        Value::Tuple(tuple) => (
            tuple.iter().take(MAX_ITEMS).map(&mut inner).collect(),
            tuple.len(),
        ),
        Value::Map(map) => (
            map.iter()
                .take(MAX_ITEMS)
                .map(|(key, value)| Json::Array(vec![inner(&key.to_value()), inner(value)]))
                .collect(),
            map.len(),
        ),
        Value::Str(text) => return cut_text(text, cut).into(),
        other => {
            return match value_to_json_naming(other, name) {
                Ok(json) => cut_json(json, depth, cut),
                Err(_) => format!("<{}>", other.kind()).into(),
            }
        }
    };
    with_rest(items, total, cut)
}

/// The first entries of a list, with how many more there are.
fn with_rest(mut items: Vec<Json>, total: usize, cut: &mut bool) -> Json {
    if total > items.len() {
        *cut = true;
        items.push(format!("... {} more of {total}", total - items.len()).into());
    }
    items.into()
}

fn cut_json(value: Json, depth: usize, cut: &mut bool) -> Json {
    match value {
        Json::String(text) => cut_text(&text, cut).into(),
        Json::Array(_) | Json::Object(_) if depth > MAX_DEPTH => {
            *cut = true;
            "...".into()
        }
        Json::Array(list) => {
            let total = list.len();
            let items = list
                .into_iter()
                .take(MAX_ITEMS)
                .map(|item| cut_json(item, depth + 1, cut))
                .collect();
            with_rest(items, total, cut)
        }
        Json::Object(map) => {
            let total = map.len();
            let mut out: Map<String, Json> = map
                .into_iter()
                .take(MAX_ITEMS)
                .map(|(key, value)| (key, cut_json(value, depth + 1, cut)))
                .collect();
            if total > out.len() {
                *cut = true;
                out.insert(
                    "...".into(),
                    format!("{} more fields", total - MAX_ITEMS).into(),
                );
            }
            out.into()
        }
        other => other,
    }
}

/// How `condition` stands. An error is one that waiting cannot put right.
fn look(
    world: &World,
    scripts: Option<&ScriptDriver>,
    condition: &Condition,
) -> Result<Look, String> {
    condition.check()?;
    let pinned = condition
        .pinned
        .as_deref()
        .and_then(|id| world.entity_for(id));
    let matches = match pinned {
        Some(entity) => vec![entity],
        None => find(world, &condition.object),
    };
    let entity = match matches[..] {
        [entity] => entity,
        // It may be spawned yet.
        [] => {
            return Ok(Look::absent(
                None,
                format!("no object `{}` is in the game", condition.object),
            ))
        }
        _ => {
            let ids: Vec<&str> = matches
                .iter()
                .take(MAX_DETAILED)
                .filter_map(|&entity| world.stable_id_of(entity))
                .collect();
            return Err(format!(
                "{} objects are named `{}`: name one by its id ({})",
                matches.len(),
                condition.object,
                ids.join(", ")
            ));
        }
    };
    let id = world.stable_id_of(entity).map(str::to_owned);
    if let Some(variable) = &condition.variable {
        let instance = scripts.and_then(|driver| Some((driver, driver.instance_of(entity)?)));
        let Some((driver, instance)) = instance else {
            return Ok(Look::absent(id, "the object runs no script".into()));
        };
        return look_at_variable(world, driver.runtime(), instance, id, variable, condition);
    }
    let (Some(class), Some(field)) = (&condition.component, &condition.field) else {
        unreachable!("checked above")
    };
    let component = attachments::instances(world, entity)
        .into_iter()
        .find(|&component| {
            attachments::meta(world, component).is_some_and(|meta| &meta.class_name == class)
        });
    let Some(component) = component else {
        return Ok(Look::absent(id, format!("the object has no `{class}`")));
    };
    let fields = fields_of(world, component)?;
    let current = field.split('.').try_fold(&fields, |at, part| match at {
        Json::Array(items) => items.get(part.parse::<usize>().ok()?),
        _ => at.get(part),
    });
    let Some(current) = current else {
        let first = field.split('.').next().unwrap_or_default();
        if fields.get(first).is_some() {
            // An entry of a list or a map, which may be added yet.
            return Ok(Look::absent(
                id,
                format!("`{class}` has nothing at `{field}`"),
            ));
        }
        let names: Vec<&str> = fields
            .as_object()
            .map(|map| map.keys().map(String::as_str).take(MAX_ITEMS).collect())
            .unwrap_or_default();
        return Err(format!(
            "`{class}` has no field `{field}`; its fields: {}",
            names.join(", ")
        ));
    };
    Ok(Look {
        met: holds(current, condition.op, &condition.value)?,
        object: id,
        current: Some(cut_json(current.clone(), 0, &mut false)),
        why: None,
    })
}

fn look_at_variable(
    world: &World,
    runtime: &ScriptRuntime,
    instance: &str,
    id: Option<String>,
    variable: &str,
    condition: &Condition,
) -> Result<Look, String> {
    let Some(value) = runtime.variable(instance, variable) else {
        let names: Vec<&str> = runtime
            .variables(instance)
            .map(|(name, _)| name)
            .take(MAX_ITEMS)
            .collect();
        return Err(format!(
            "the script has no variable `{variable}`; its variables: {}",
            names.join(", ")
        ));
    };
    let name = entity_name(world);
    // A long list is not converted each frame to learn that it is no number, or
    // has another length.
    let length = match value {
        Value::List(list) => Some(list.len()),
        Value::Tuple(tuple) => Some(tuple.len()),
        Value::Map(map) => Some(map.len()),
        _ => None,
    };
    let differs = length.is_some_and(|length| {
        condition
            .value
            .as_array()
            .is_none_or(|wanted| wanted.len() != length)
    });
    let met = if differs {
        match condition.op {
            Op::Equals => false,
            Op::NotEquals => true,
            _ => return Err(format!("`{variable}` is a list or a map, not a number")),
        }
    } else {
        let whole = value_to_json_naming(value, &name)
            .map_err(|why| format!("`{variable}` cannot be compared: {why}"))?;
        holds(&whole, condition.op, &condition.value)?
    };
    Ok(Look {
        met,
        object: id,
        current: Some(variable_json(value, &name, 0, &mut false)),
        why: None,
    })
}

/// Equal, numbers by their value.
fn same(a: &Json, b: &Json) -> bool {
    match (a, b) {
        (Json::Number(a), Json::Number(b)) => a.as_f64() == b.as_f64(),
        (Json::Array(a), Json::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Json::Object(a), Json::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, a)| b.get(key).is_some_and(|b| same(a, b)))
        }
        _ => a == b,
    }
}

fn holds(current: &Json, op: Op, wanted: &Json) -> Result<bool, String> {
    let ordered = |test: fn(f64, f64) -> bool| match (current.as_f64(), wanted.as_f64()) {
        (Some(current), Some(wanted)) => Ok(test(current, wanted)),
        // NaN and the infinities are written as strings.
        _ => match current.as_str().and_then(|text| text.parse::<f64>().ok()) {
            Some(current) => Ok(wanted.as_f64().is_some_and(|wanted| test(current, wanted))),
            None => Err("`greater` and `less` compare numbers, and the value is none".to_string()),
        },
    };
    match op {
        Op::Equals => Ok(same(current, wanted)),
        Op::NotEquals => Ok(!same(current, wanted)),
        Op::Greater => ordered(|a, b| a > b),
        Op::GreaterOrEqual => ordered(|a, b| a >= b),
        Op::Less => ordered(|a, b| a < b),
        Op::LessOrEqual => ordered(|a, b| a <= b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_list_and_a_long_string_are_cut_and_say_so() {
        let list = Value::list((0..70).map(Value::Int).collect());
        let mut cut = false;
        let json = variable_json(&list, &|_| Json::Null, 0, &mut cut);
        assert!(cut);
        assert_eq!(json.as_array().unwrap().len(), MAX_ITEMS + 1);
        assert_eq!(json[MAX_ITEMS], "... 20 more of 70");

        let mut cut = false;
        let text = cut_json(json!({ "text": "é".repeat(MAX_CHARS + 5) }), 0, &mut cut);
        assert!(cut);
        assert!(text["text"].as_str().unwrap().ends_with("(505 characters)"));

        let mut cut = false;
        let short = json!({ "a": [1, 2], "b": "x" });
        assert_eq!(cut_json(short.clone(), 0, &mut cut), short);
        assert!(!cut);
    }

    #[test]
    fn numbers_compare_by_value_and_only_numbers_are_ordered() {
        assert!(holds(&json!(3), Op::Equals, &json!(3.0)).unwrap());
        assert!(holds(&json!([1, 2]), Op::Equals, &json!([1.0, 2])).unwrap());
        assert!(holds(&json!("a"), Op::NotEquals, &json!("b")).unwrap());
        assert!(holds(&json!(3), Op::GreaterOrEqual, &json!(3)).unwrap());
        assert!(!holds(&json!(3), Op::Less, &json!(3)).unwrap());
        assert!(holds(&json!("inf"), Op::Greater, &json!(1e30)).unwrap());
        assert!(holds(&json!("three"), Op::Greater, &json!(2)).is_err());
    }

    #[test]
    fn a_condition_names_a_variable_or_a_field_and_orders_numbers() {
        let condition = |value: Json| serde_json::from_value::<Condition>(value).unwrap();
        let ok = json!({ "object": "a", "variable": "n", "op": "greater", "value": 1 });
        assert!(condition(ok).check().is_ok());
        for wrong in [
            json!({ "object": "a", "op": "equals", "value": 1 }),
            json!({ "object": "a", "component": "C", "op": "equals", "value": 1 }),
            json!({ "object": "a", "variable": "n", "field": "f", "op": "equals", "value": 1 }),
            json!({ "object": "a", "variable": "n", "op": "less", "value": "1" }),
        ] {
            assert!(condition(wrong.clone()).check().is_err(), "{wrong}");
        }
    }
}
