//! Placed classes that may leave the world
//! ([`pulsar_class::streaming_rule`]).
//!
//! A level's file only names the class of such an object, and a load of the
//! level makes its components and the objects under it. To stream they have to
//! be in cells like all others, so the split makes them first: after it there is
//! nothing about them that the cells, a changed unit or a save would have to know.
//! What stays in the world after all is named by its class again.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use pulsar_class::plan::{migrate_slot_keys, plan_instance, LocalTransform, PlannedComponent};
use pulsar_class::streaming_rule::LEVEL_STREAMING_COMPONENT;
use pulsar_class::{
    child_stable_id, ClassInstance, ClassRegistry, ClassTemplate, LevelStreamingComponent,
    CLASS_INSTANCE, SLOT_ID_KEY, TRANSFORM_KEY,
};
use pulsar_scene::format::{SceneFile, SceneObject, SceneTransform};
use pulsar_scene_model::frames::FRAME_PROP;
use pulsar_scene_model::partitions::CONTENT_SPACE_PROP;
use pulsar_world_registry::InstanceValue;
use serde_json::{json, Value};

use super::{decoded, ClassStays, KeptReason};
use crate::scene::runtime_level::{component_records_of, records_in, ComponentRecord};

/// Where the record of a `ClassInstance` says that the components of its class
/// are there too. Only what the streaming made for itself has it, never a
/// level's file.
pub(in crate::scene) const BUILT_KEY: &str = "built";

/// The template of each class that was asked for; `None` when there is none, or
/// its construction script has to make its objects.
type Templates = HashMap<(String, String), Option<Arc<ClassTemplate>>>;

/// The placed classes whose components were made.
#[derive(Default)]
pub(super) struct Built {
    /// The class of each, by the id of the object.
    classes: HashMap<String, Arc<ClassTemplate>>,
    /// What the file said of their components; `None`: the object itself did.
    before: HashMap<String, Option<Value>>,
    /// Of each object that was made for one, the id of that one.
    made_for: HashMap<String, String>,
    /// Of each placed class that stays one object, its name and why.
    stays: HashMap<String, (String, ClassStays)>,
}

/// Why nothing is made of an object: its class's name and what holds it, or
/// `None` when that is nothing about the class.
type NotMade = Option<(String, ClassStays)>;

/// One placed class as ordinary objects.
struct Parts {
    /// Of the object itself.
    records: Value,
    /// Those under it, parents first, with their components.
    children: Vec<(SceneObject, Value)>,
}

impl Built {
    /// Make in `file` what the placed classes consist of that may leave.
    pub(super) fn of(file: &mut Arc<SceneFile>, registry: &ClassRegistry) -> Self {
        profiling::profile_scope!("level_streaming::build_classes");
        let placed: Vec<usize> = (0..file.objects.len())
            .filter(|at| has_class(file, &file.objects[*at]))
            .collect();
        let mut built = Self::default();
        if placed.is_empty() {
            return built;
        }
        let ids: HashSet<&str> = file.objects.iter().map(|it| it.id.as_str()).collect();
        let mut templates = Templates::new();
        let mut made: BTreeMap<usize, Parts> = BTreeMap::new();
        for at in placed {
            let object = &file.objects[at];
            let records = records_of(file, object);
            let (template, parts) = match parts_of(object, records, registry, &mut templates) {
                Ok(made) => made,
                Err(why) => {
                    built.stays.extend(why.map(|why| (object.id.clone(), why)));
                    continue;
                }
            };
            // Its child is there already, from an older version or by hand.
            let is_there = |(child, _): &(SceneObject, Value)| ids.contains(child.id.as_str());
            if parts.children.iter().any(is_there) {
                let why = (template.def.name.clone(), ClassStays::CannotBeMade);
                built.stays.insert(object.id.clone(), why);
                continue;
            }
            built.classes.insert(object.id.clone(), template);
            made.insert(at, parts);
        }
        if !made.is_empty() {
            built.put_into(Arc::make_mut(file), made);
        }
        built
    }

    fn put_into(&mut self, file: &mut SceneFile, mut made: BTreeMap<usize, Parts>) {
        if !file.components.is_object() {
            file.components = Value::Object(Default::default());
        }
        let Some(components) = file.components.as_object_mut() else {
            return;
        };
        let objects = std::mem::take(&mut file.objects);
        for (at, object) in objects.into_iter().enumerate() {
            let id = object.id.clone();
            file.objects.push(object);
            let Some(parts) = made.remove(&at) else {
                continue;
            };
            let before = components.insert(id.clone(), parts.records);
            self.before.insert(id.clone(), before);
            for (child, records) in parts.children {
                self.made_for.insert(child.id.clone(), id.clone());
                components.insert(child.id.clone(), records);
                file.objects.push(child);
            }
        }
    }

    /// Name those of `file` by their class again that `leaves` does not say
    /// leave the world. Gives the classes of the others.
    pub(super) fn take_back(
        mut self,
        file: &mut SceneFile,
        leaves: impl Fn(&str) -> bool,
    ) -> HashMap<String, Arc<ClassTemplate>> {
        self.classes.retain(|id, _| leaves(id));
        self.before.retain(|id, _| !leaves(id));
        if self.before.is_empty() {
            return self.classes;
        }
        let made_for = &self.made_for;
        let stays = |id: &str| made_for.get(id).is_some_and(|of| !leaves(of));
        file.objects.retain(|object| !stays(&object.id));
        if let Some(components) = file.components.as_object_mut() {
            components.retain(|id, _| !stays(id));
            for (id, before) in self.before {
                match before {
                    Some(before) => components.insert(id, before),
                    None => components.remove(&id),
                };
            }
        }
        self.classes
    }

    /// Why the placed class `id` stays one object.
    pub(super) fn why_stays(&self, id: &str) -> Option<KeptReason> {
        let (class, why) = self.stays.get(id)?;
        let class = class.clone();
        Some(KeptReason::ScriptClass { class, why: *why })
    }

    /// Whether nothing was made.
    pub(super) fn is_empty(&self) -> bool {
        self.classes.is_empty()
    }

    /// The object the level's file has that `id` is, or was made for.
    pub(super) fn in_level<'a>(&'a self, id: &'a str) -> &'a str {
        self.made_for.get(id).map_or(id, String::as_str)
    }

    /// Whether the level's file has the object `id`.
    pub(super) fn is_in_level(&self, id: &str) -> bool {
        !self.made_for.contains_key(id)
    }
}

/// Whether `object` names a class. It looks at every object of a level, so it
/// copies nothing.
fn has_class(file: &SceneFile, object: &SceneObject) -> bool {
    let is_class = |entry: &Value| entry["class_name"] == CLASS_INSTANCE;
    match file.components.get(&object.id).and_then(Value::as_array) {
        Some(entries) => entries.iter().any(is_class),
        None => records_of(file, object)
            .iter()
            .any(|record| record.class_name == CLASS_INSTANCE),
    }
}

fn records_of(file: &SceneFile, object: &SceneObject) -> Vec<ComponentRecord> {
    match file.components.get(&object.id).and_then(Value::as_array) {
        Some(entries) => records_in(entries),
        None => component_records_of(&HashMap::new(), object),
    }
}

/// The template of the class of `instance`, unless a construction script shapes
/// what it is made of.
pub(in crate::scene::level_streaming) fn template_of(
    registry: &ClassRegistry,
    instance: &ClassInstance,
) -> Option<Arc<ClassTemplate>> {
    let definition = registry.definition_for(instance)?;
    let is_constructed = pulsar_class::construction::is_constructed(&definition);
    (!is_constructed).then(|| pulsar_class::template(&definition))
}

/// What `object` consists of if it is of a class that may leave the world.
fn parts_of(
    object: &SceneObject,
    records: Vec<ComponentRecord>,
    registry: &ClassRegistry,
    templates: &mut Templates,
) -> Result<(Arc<ClassTemplate>, Parts), NotMade> {
    // What is in a space of its own streams there without this object.
    if [FRAME_PROP, CONTENT_SPACE_PROP]
        .iter()
        .any(|prop| object.props.contains_key(*prop))
    {
        return Err(None);
    }
    let at = records
        .iter()
        .position(|record| record.class_name == CLASS_INSTANCE)
        .ok_or(None)?;
    let mut instance = ClassInstance::from_json(&records[at].data).ok_or(None)?;
    let name = instance.class_name.clone();
    let stays = |why| Some((name.clone(), why));
    if !records[at].enabled {
        return Err(stays(ClassStays::CannotBeMade));
    }
    let class = (instance.class.0.clone(), instance.class_name.clone());
    let template = templates
        .entry(class)
        .or_insert_with(|| template_of(registry, &instance))
        .clone();
    let Some(template) = template else {
        // A class that is there has a construction script.
        return Err(stays(match registry.definition_for(&instance) {
            Some(_) => ClassStays::ConstructionScript,
            None => ClassStays::CannotBeMade,
        }));
    };
    let of_class = template.def.prefab.components.iter();
    let mut names = of_class
        .map(|component| component.class_name.as_str())
        .chain(records.iter().map(|record| record.class_name.as_str()));
    if !names.any(|name| name == LEVEL_STREAMING_COMPONENT) {
        return Err(stays(ClassStays::NotAllowed));
    }
    // As a load of the level leaves it (`pulsar_class::world::expand_roots`).
    if instance.class != template.def.id {
        instance.class = template.def.id.clone();
        instance.class_name = template.def.name.clone();
    }
    migrate_slot_keys(&template.def, &mut instance);
    let plan = plan_instance(&template.def, &instance);

    let mut own: Vec<Value> = Vec::new();
    let mut leaves = None;
    for (place, mut record) in records.into_iter().enumerate() {
        // The class makes these anew.
        if record.data.get(SLOT_ID_KEY).is_some() {
            continue;
        }
        if record.class_name == LEVEL_STREAMING_COMPONENT && record.enabled {
            let rule = decoded(&record);
            let rule = rule
                .as_ref()
                .and_then(|it| it.downcast_ref::<LevelStreamingComponent>())
                .ok_or_else(|| stays(ClassStays::CannotBeMade))?;
            leaves.get_or_insert(rule.leaves_when_far);
        }
        let is_class = place == at;
        if is_class {
            let (meta, _) = pulsar_class::overrides::split_meta(&record.data);
            record.data = with(instance.to_value(), meta);
        }
        let mut entry = record.into_entry();
        if is_class {
            entry[BUILT_KEY] = json!(true);
        }
        own.push(entry);
    }
    for component in &plan.root {
        let (record, rule) = slot_record(&template, component, None)
            .ok_or_else(|| stays(ClassStays::CannotBeMade))?;
        leaves = leaves.or(rule.filter(|_| component.enabled));
        own.push(record);
    }
    if leaves != Some(true) {
        return Err(stays(ClassStays::NotAllowed));
    }

    let mut children = Vec::with_capacity(plan.children.len());
    for child in &plan.children {
        let parent = child.parent_slot.as_deref();
        let parent = parent.map(|slot| child_stable_id(&object.id, slot));
        let records: Option<Vec<Value>> = child
            .components()
            .map(|component| Some(slot_record(&template, component, Some(&child.local))?.0))
            .collect();
        let records = records.ok_or_else(|| stays(ClassStays::CannotBeMade))?;
        let name = child.name.as_ref().unwrap_or(&child.component.class_name);
        let made = SceneObject {
            id: child_stable_id(&object.id, &child.component.slot_id),
            name: name.clone(),
            parent: Some(parent.unwrap_or_else(|| object.id.clone())),
            transform: SceneTransform {
                position: child.local.position,
                rotation: child.local.rotation,
                scale: child.local.scale,
            },
            visible: true,
            locked: object.locked,
            ..SceneObject::default()
        };
        children.push((made, Value::Array(records)));
    }
    let records = Value::Array(own);
    Ok((template, Parts { records, children }))
}

/// `component`, placed at `local` when it has an object of its own, as a record
/// of a level's file, and what it says of leaving. `None` when it has no value:
/// its class is not there, or cannot read it.
fn slot_record(
    template: &ClassTemplate,
    component: &PlannedComponent,
    local: Option<&LocalTransform>,
) -> Option<(Value, Option<bool>)> {
    let value = template.slot_value(&component.slot_id, component.overrides.as_ref())?;
    let InstanceValue::Value(value) = value else {
        return None;
    };
    let class = component.class_name.as_str();
    let rule = value.downcast_ref::<LevelStreamingComponent>();
    let rule = rule.map(|rule| rule.leaves_when_far);
    let data = pulsar_world_registry::value_engine_class(class, value.as_ref())?;
    let mut meta = serde_json::Map::new();
    meta.insert(SLOT_ID_KEY.into(), json!(component.slot_id));
    if let Some(local) = local {
        meta.insert(TRANSFORM_KEY.into(), local.to_value());
    }
    let record = json!({
        "class_name": class,
        "enabled": component.enabled,
        "data": with(data.to_json().ok()?, meta),
    });
    Some((record, rule))
}

fn with(mut data: Value, meta: serde_json::Map<String, Value>) -> Value {
    if let Some(data) = data.as_object_mut() {
        data.extend(meta);
    }
    data
}
