//! The worker's half of a save: what the tick cloned, against the level file.
//!
//! The level is prepared as a load prepares it, and each captured component is
//! compared with the value that load would give it, field by field. What is
//! the same is left out, so the level can change under a save (a new version
//! of the game) and only what the player did stays theirs.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use engine_backend::scene::level_streaming::ChangedPart;
use engine_backend::scene::PreparedLevelFile;
use pulsar_class::{
    child_stable_id, plan_instance, ClassInstance, ClassRegistry, ClassTemplate, InstancePlan,
};
use pulsar_scene::format::SceneObject;
use pulsar_script_runtime::EntityName;
use pulsar_world_registry::instances::{INSTANCE_ID_KEY, SLOT_ID_KEY};
use pulsar_world_registry::InstanceValue;
use serde_json::{Map, Value};

use super::capture::{Capture, CapturedComponent, CapturedObject};
use super::format::{
    ComponentChange, ComponentKey, ComponentState, ObjectState, ParentState, SaveData,
    TransformState,
};
use super::logs::{split, Component};
use super::report::note;

/// What the level gives an object for one component.
struct BaseComponent {
    key: ComponentKey,
    enabled: bool,
    value: BaseValue,
}

enum BaseValue {
    /// A record of the level file.
    Record(Value),
    /// A slot of the object's class.
    Slot,
}

/// The class an object's components come from, with its instance's overrides.
struct ObjectClass {
    template: Arc<ClassTemplate>,
    instance: ClassInstance,
    plan: InstancePlan,
}

struct Baseline<'l> {
    level: &'l PreparedLevelFile,
    templates: HashMap<(String, String), Option<Arc<ClassTemplate>>>,
    records: HashMap<String, Vec<engine_backend::scene::ComponentInstance>>,
}

impl Baseline<'_> {
    fn class(&mut self, instance: &ClassInstance) -> Option<ObjectClass> {
        let key = (
            instance.class.as_str().to_owned(),
            instance.class_name.clone(),
        );
        let level = self.level;
        let template = self
            .templates
            .entry(key)
            .or_insert_with(|| {
                level
                    .registry()
                    .definition_for(instance)
                    .map(|def| pulsar_class::template(&def))
            })
            .clone()?;
        Some(ObjectClass {
            plan: plan_instance(&template.def, instance),
            template,
            instance: instance.clone(),
        })
    }

    /// The components a load gives the object `id`.
    fn components(&self, id: &str, class: Option<&ObjectClass>) -> Vec<BaseComponent> {
        let mut base = Vec::new();
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for record in self.records.get(id).into_iter().flatten() {
            if record.class_name == pulsar_class::CLASS_INSTANCE {
                continue;
            }
            let text = |key: &str| {
                record
                    .data
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            };
            let count = counts.entry(record.class_name.as_str()).or_default();
            base.push(BaseComponent {
                key: ComponentKey {
                    class: record.class_name.clone(),
                    slot: text(SLOT_ID_KEY).filter(|_| class.is_some()),
                    id: text(INSTANCE_ID_KEY),
                    nth: *count,
                },
                enabled: record.enabled,
                value: BaseValue::Record(record.data.clone()),
            });
            *count += 1;
        }
        let Some(class) = class else {
            return base;
        };
        let generated = class
            .plan
            .children
            .iter()
            .filter(|child| {
                id.strip_suffix(child.component.slot_id.as_str())
                    .is_some_and(|root| root.ends_with('#'))
            })
            .flat_map(|child| child.components())
            .collect::<Vec<_>>();
        let slots = if generated.is_empty() {
            class.plan.root.iter().collect()
        } else {
            generated
        };
        base.extend(slots.into_iter().map(|component| BaseComponent {
            key: ComponentKey {
                class: component.class_name.clone(),
                slot: Some(component.slot_id.clone()),
                ..ComponentKey::default()
            },
            enabled: component.enabled,
            value: BaseValue::Slot,
        }));
        base
    }
}

/// The component of `base` that is `key`'s.
fn matching(base: &[BaseComponent], key: &ComponentKey) -> Option<usize> {
    let find = |matches: &dyn Fn(&ComponentKey) -> bool| {
        base.iter()
            .position(|b| b.key.class == key.class && matches(&b.key))
    };
    if key.slot.is_some() {
        return find(&|b| b.slot == key.slot);
    }
    find(&|b| b.slot.is_none() && b.id.is_some() && b.id == key.id)
        .or_else(|| find(&|b| b.slot.is_none() && b.id.is_none() && b.nth == key.nth))
}

/// `key` with the one way to find it that a load of the level gives it.
fn stable_key(base: &ComponentKey) -> ComponentKey {
    let mut key = base.clone();
    if key.slot.is_some() {
        key.id = None;
    }
    if key.slot.is_some() || key.id.is_some() {
        key.nth = 0;
    }
    key
}

fn value_json(
    class: &str,
    value: &(dyn std::any::Any + Send + Sync),
) -> Option<Result<Value, String>> {
    let value = pulsar_world_registry::value_engine_class(class, value)?;
    Some(value.to_json().map_err(|error| error.to_string()))
}

fn base_value(base: &BaseComponent, class: Option<&ObjectClass>) -> Option<Component> {
    let name = base.key.class.as_str();
    match &base.value {
        BaseValue::Record(data) => {
            let body = pulsar_class::overrides::split_meta(data).1;
            let value = pulsar_world_registry::decode_world_component_value(name, &body)?;
            Some(value.ok()?.into())
        }
        BaseValue::Slot => {
            let class = class?;
            let slot = base.key.slot.as_deref()?;
            let overrides = class.instance.component_overrides.get(slot);
            match class.template.slot_value(slot, overrides)? {
                InstanceValue::Value(value) => Some(value.into()),
                InstanceValue::Unresolved(_) => None,
            }
        }
    }
}

/// The fields of `now` that differ from `base`, and the ones only `base` has.
fn changed_fields(class: &str, base: &Value, now: &Value) -> (Map<String, Value>, Vec<String>) {
    let layout = pulsar_class::template::layout(class);
    let mut fields = Map::new();
    let mut cleared = Vec::new();
    let (Some(base), Some(now)) = (base.as_object(), now.as_object()) else {
        return (fields, cleared);
    };
    let mut compare = |prefix: &str, base: &Map<String, Value>, now: &Map<String, Value>| {
        for (key, value) in now {
            // Exact: both sides went through the same decoder.
            if base.get(key) != Some(value) {
                fields.insert(format!("{prefix}{key}"), value.clone());
            }
        }
        cleared.extend(
            base.keys()
                .filter(|key| !now.contains_key(*key))
                .map(|key| format!("{prefix}{key}")),
        );
    };
    let (mut plain_base, mut plain_now) = (base.clone(), now.clone());
    for (key, value) in now {
        if !layout.is_group(key) {
            continue;
        }
        if let (Some(Value::Object(group_base)), Value::Object(group)) = (base.get(key), value) {
            compare(&format!("{key}."), group_base, group);
            plain_base.remove(key);
            plain_now.remove(key);
        }
    }
    compare("", &plain_base, &plain_now);
    (fields, cleared)
}

/// `object`: the name of the object, when its log is to be saved apart.
fn encode_component(
    captured: &CapturedComponent,
    base: Option<&BaseComponent>,
    class: Option<&ObjectClass>,
    object: Option<&str>,
    not_saved: &mut dyn FnMut(String),
) -> Option<ComponentState> {
    let name = captured.key.class.as_str();
    let from_level = base.and_then(|base| base_value(base, class));
    // Its entries need a place of their own: one that only its number tells
    // from another of the same class has none.
    let object = object.filter(|_| base.is_some() || captured.key.id.is_some());
    let log = object.and_then(|object| {
        let (log, rest) = split(name, captured.value.as_ref()?)?;
        let of_level = from_level.as_ref().and_then(|value| split(name, value));
        let (is_levels, rest_of_level) = match of_level {
            Some((of_level, rest)) => (of_level == log, Some(rest)),
            None => (false, from_level.clone()),
        };
        (!is_levels).then(|| (log.of_object(object), rest, rest_of_level))
    });
    let (log, value, from_level) = match log {
        Some((log, rest, rest_of_level)) => (Some(log), Some(rest), rest_of_level),
        None => (None, captured.value.clone(), from_level),
    };
    let json = |value: Option<Component>| value_json(name, &*value?);
    let now = match json(value) {
        Some(Err(error)) => {
            tracing::warn!(class = name, "Component not saved: {error}");
            not_saved(format!("its {name}: {error}"));
            None
        }
        now => now.and_then(Result::ok),
    };
    let of_log = log.as_ref().and_then(|_| {
        let field = pulsar_class::replication::saved_log(name)?.field;
        Some((field.to_owned(), now.as_ref()?.get(field)?.clone()))
    });
    let Some(base) = base else {
        // A slot the class no longer has is the class's business.
        if captured.key.slot.is_some() {
            return None;
        }
        return Some(ComponentState {
            key: ComponentKey {
                nth: 0,
                ..captured.key.clone()
            },
            change: Some(ComponentChange::Added(now?)),
            enabled: (!captured.enabled).then_some(false),
            log,
            ..ComponentState::default()
        });
    };
    let (mut fields, cleared) = match (json(from_level).and_then(Result::ok), now) {
        (Some(base), Some(now)) => changed_fields(name, &base, &now),
        // The level's own data does not decode and play gave it a value.
        (None, Some(Value::Object(now))) => (now, Vec::new()),
        _ => Default::default(),
    };
    // Also when the level has the same there: the next one may not.
    fields.extend(of_log);
    let state = ComponentState {
        key: stable_key(&base.key),
        change: None,
        enabled: (captured.enabled != base.enabled).then_some(captured.enabled),
        fields,
        cleared,
        log,
    };
    let same = state.enabled.is_none() && state.fields.is_empty() && state.cleared.is_empty();
    let same = same && state.log.is_none();
    (!same).then_some(state)
}

/// `capture` against `file`, the level `level` as a load reads it.
pub(crate) fn compare(
    mut file: PreparedLevelFile,
    level: &str,
    capture: &Capture,
) -> Result<SaveData, String> {
    capture.sublevels.add_to(&mut file, capture)?;
    Ok(encode(capture, level, &file, &|_| true, Logs::Apart).save)
}

/// A capture as it is saved, and what the next one of the same level needs.
pub(crate) struct Encoded {
    pub save: SaveData,
    /// Objects that are as the level has them.
    pub same: Vec<String>,
    /// [`Capture::gone`], with what the classes of new objects make and is not
    /// there, and without what no level brings back.
    pub gone: BTreeSet<String>,
}

/// [`compare`] for the objects `changed` and all that is not an object.
pub(crate) fn compare_changed(
    mut file: PreparedLevelFile,
    level: &str,
    capture: &Capture,
    changed: &HashSet<String>,
) -> Result<Encoded, String> {
    capture.sublevels.add_to(&mut file, capture)?;
    let wanted = |id: &str| changed.contains(id);
    Ok(encode(capture, level, &file, &wanted, Logs::Apart))
}

/// Where the entries of components' logs go ([`super::logs`]).
#[derive(Clone, Copy, PartialEq)]
enum Logs {
    /// Beside the save.
    Apart,
    /// With their components: the save is a value of another, or a message.
    Inside,
}

/// Turn what the tick captured into a save of the level `name`, whose file is
/// `level`, its sublevels' objects included; of the objects those `wanted`
/// says.
fn encode(
    capture: &Capture,
    name: &str,
    level: &PreparedLevelFile,
    wanted: &dyn Fn(&str) -> bool,
    logs: Logs,
) -> Encoded {
    profiling::profile_scope!("save::encode");
    // An object the level had, that a player took away and brought back, is
    // one of play's now, under the same id.
    let is_spawned = |object: &&CapturedObject| object.spawned.is_some();
    let kept: HashSet<&str> = (capture.objects.values().filter(is_spawned))
        .map(|object| object.id.as_str())
        .collect();
    let objects = level.objects().iter();
    let in_file: HashSet<&str> = objects.map(|object| object.id.as_str()).collect();
    let file: HashMap<&str, &SceneObject> = (level.objects().iter())
        .map(|object| (object.id.as_str(), object))
        .filter(|(id, _)| !kept.contains(id))
        .collect();
    let unsaved = unsaved_of(&capture.changed_out, level);
    let is_kept = |id: &str| wanted(id) && !unsaved.contains(id);
    let out: Vec<CapturedObject> = (capture.changed_out.iter())
        .flat_map(|part| objects_that_are_out(part, &is_kept))
        .collect();
    // One that is on its way in is not whole in the world yet.
    let changed: HashMap<&str, &CapturedObject> = (capture.objects.values().chain(&out))
        .map(|object| (object.id.as_str(), object))
        .filter(|(id, _)| wanted(id))
        .collect();
    let mut baseline = Baseline {
        level,
        templates: HashMap::new(),
        records: level.component_records(&|id| changed.contains_key(id) && !kept.contains(id)),
    };

    let gone = capture.gone.iter().map(String::as_str);
    // Neither is one that is back with the object of play that makes it.
    let is_back = |id: &str| kept.contains(id) || capture.appeared.contains(id);
    let gone: BTreeSet<&str> = gone.filter(|id| !is_back(id)).collect();
    let mut destroyed: BTreeSet<String> = gone.iter().map(|id| (*id).to_owned()).collect();
    let mut objects = BTreeMap::new();
    let mut same = Vec::new();
    let mut not_saved = Vec::new();
    for object in changed.into_values() {
        let class = object
            .class
            .as_ref()
            .and_then(|class| baseline.class(class));
        if object.spawned.is_some() {
            destroyed.extend(missing_children(capture, object, class.as_ref()));
        }
        let state = encode_object(
            object,
            &baseline,
            class.as_ref(),
            &file,
            logs,
            &mut not_saved,
        );
        if state.is_empty() {
            same.push(object.id.clone());
        } else {
            objects.insert(object.id.clone(), state);
        }
    }
    not_saved.sort_unstable();
    // What its level or its class brings back, wherever that one is now.
    let mut still_gone = destroyed.clone();
    still_gone.retain(|id| {
        let root = id.rsplit_once('#').map_or(id.as_str(), |(root, _)| root);
        in_file.contains(id.as_str()) || in_file.contains(root) || kept.contains(root)
    });
    // Only what a load of this level would bring back needs to be named.
    destroyed.retain(|id| {
        file.contains_key(id.as_str())
            || id.rsplit_once('#').is_some_and(|(root, _)| {
                (file.contains_key(root) || kept.contains(root)) && !gone.contains(root)
            })
    });

    let name_of = |entity| match capture.referred.get(&entity) {
        None => EntityName::Nothing,
        Some(object) if object.kept || file.contains_key(object.id.as_str()) => {
            match &object.part {
                Some(part) => EntityName::Part {
                    object: object.id.clone(),
                    slot: part.slot.clone(),
                    nth: part.nth,
                },
                None => EntityName::Named(object.id.clone()),
            }
        }
        Some(_) => EntityName::NotSaved,
    };
    let scripts = capture
        .scripts
        .iter()
        .map(|(id, state)| (id.clone(), state.encode(&name_of)))
        .chain(capture.scripts_out.iter().cloned())
        .filter(|(_, state)| !state.variables.is_empty() || state.latent.is_some())
        .collect();
    let ids = capture.scripts.iter().map(|(id, _)| id);
    let ids = ids.chain(capture.scripts_out.iter().map(|(id, _)| id));
    let ids = ids.cloned().collect();
    // JSON has no number for the others.
    let is_finite = |position: &&[f64; 3]| position.iter().all(|v| v.is_finite());
    let viewed_from = capture.viewed_from.iter().filter(is_finite);
    let mut save = SaveData {
        level: name.to_owned(),
        viewed_from: viewed_from.copied().collect(),
        layers: capture.layers.clone(),
        layers_shared: capture.layers_shared.clone(),
        destroyed,
        objects,
        scripts,
        players: encode_players(capture, level.registry()),
        spawn_serial: capture.spawn_serial,
        frames: capture.frames.clone(),
        rules: capture.rules.clone(),
        not_saved,
        ..SaveData::default()
    };
    save.sublevels = capture.sublevels.named_by(&save, &ids);
    Encoded {
        save,
        same,
        gone: still_gone,
    }
}

/// The objects of `parts` that a Save Game component keeps out of a save,
/// their own or one above them ([`pulsar_class::save_rule`]). In the world the
/// save leaves such objects out before they are captured. What is above a part
/// stayed there when it left, and is read from the level.
fn unsaved_of(parts: &[ChangedPart], level: &PreparedLevelFile) -> HashSet<String> {
    let mut rules: HashMap<String, bool> = HashMap::new();
    let mut parents: HashMap<String, String> = HashMap::new();
    let mut in_parts: Vec<String> = Vec::new();
    for (object, records) in parts.iter().flat_map(ChangedPart::objects) {
        rules.extend(rule_of(&records).map(|saved| (object.id.clone(), saved)));
        parents.extend(object.parent.clone().map(|it| (object.id.clone(), it)));
        in_parts.push(object.id.clone());
    }
    if in_parts.is_empty() {
        return HashSet::new();
    }
    let in_part: HashSet<&str> = in_parts.iter().map(String::as_str).collect();
    let file_parents: HashMap<&str, &str> = (level.objects().iter())
        .filter_map(|it| Some((it.id.as_str(), it.parent.as_deref()?)))
        .collect();
    let mut above: HashSet<String> = HashSet::new();
    let tops: Vec<&String> = (parents.values())
        .filter(|id| !in_part.contains(id.as_str()))
        .collect();
    for top in tops {
        let chain = std::iter::successors(Some(top.as_str()), |id| file_parents.get(id).copied());
        above.extend(chain.map(str::to_owned));
    }
    for (id, records) in level.component_records(&|id| above.contains(id)) {
        rules.extend(rule_of(&records).map(|saved| (id, saved)));
    }
    for id in &above {
        parents.extend(
            file_parents
                .get(id.as_str())
                .map(|it| (id.clone(), (*it).to_owned())),
        );
    }
    let is_saved = |id: &str| {
        let mut chain = std::iter::successors(Some(id), |id| parents.get(*id).map(String::as_str));
        let decides = chain.find_map(|id| rules.get(id).copied());
        decides.unwrap_or(pulsar_class::save_rule::SAVED_BY_DEFAULT)
    };
    in_parts.into_iter().filter(|id| !is_saved(id)).collect()
}

/// What the Save Game component among `records` says, if there is one.
fn rule_of(records: &[engine_backend::scene::ComponentInstance]) -> Option<bool> {
    records.iter().find_map(|record| {
        pulsar_class::save_rule::record_rule(&record.class_name, record.enabled, &record.data)
    })
}

/// Those `wanted` says of the objects of `part`, which play changed.
fn objects_that_are_out(part: &ChangedPart, wanted: &dyn Fn(&str) -> bool) -> Vec<CapturedObject> {
    let objects: Vec<_> = part.objects().collect();
    let classes: HashMap<&str, ClassInstance> = objects
        .iter()
        .filter_map(|(object, records)| {
            let mut records = records.iter();
            let class = records.find(|it| it.class_name == pulsar_class::CLASS_INSTANCE)?;
            Some((object.id.as_str(), ClassInstance::from_json(&class.data)?))
        })
        .collect();
    // Before their values are decoded, which costs the most.
    let objects = objects.iter().filter(|(object, _)| wanted(&object.id));
    objects
        .map(|(object, records)| {
            let id = object.id.as_str();
            // Its own, or the one of what generated it.
            let made_by = || id.rsplit_once('#').and_then(|(root, _)| classes.get(root));
            object_that_is_out(object, records, classes.get(id).or_else(made_by))
        })
        .collect()
}

/// An object that left the world after play changed it, as the capture of one
/// that is there: all of it, for the comparison to find what changed. `class`:
/// what its components come from.
fn object_that_is_out(
    object: &SceneObject,
    records: &[engine_backend::scene::ComponentInstance],
    class: Option<&ClassInstance>,
) -> CapturedObject {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let components: Vec<CapturedComponent> = records
        .iter()
        .filter(|record| record.class_name != pulsar_class::CLASS_INSTANCE)
        .map(|record| {
            let (meta, body) = pulsar_class::overrides::split_meta(&record.data);
            let text = |key: &str| meta.get(key).and_then(Value::as_str).map(str::to_owned);
            let slot = text(SLOT_ID_KEY).filter(|_| class.is_some());
            let nth = if slot.is_some() {
                0
            } else {
                let count = counts.entry(&record.class_name).or_default();
                *count += 1;
                *count - 1
            };
            let value =
                pulsar_world_registry::decode_world_component_value(&record.class_name, &body);
            CapturedComponent {
                key: ComponentKey {
                    slot,
                    id: text(INSTANCE_ID_KEY),
                    nth,
                    class: record.class_name.clone(),
                },
                enabled: record.enabled,
                value: value.and_then(Result::ok).map(Into::into),
            }
        })
        .collect();
    CapturedObject {
        id: object.id.clone(),
        class: class.cloned(),
        transform: TransformState::of(&engine_backend::scene::TransformValue {
            position: object.world_position(),
            rotation: object.world_rotation(),
            scale: object.world_scale(),
        }),
        visible: Some(object.visible),
        present: Some(components.iter().map(|it| it.key.clone()).collect()),
        components,
        ..CapturedObject::default()
    }
}

/// What the class of `object`, one of play's, would generate and play removed.
fn missing_children<'a>(
    capture: &'a Capture,
    object: &'a CapturedObject,
    class: Option<&'a ObjectClass>,
) -> impl Iterator<Item = String> + 'a {
    let children = class.into_iter().flat_map(|class| &class.plan.children);
    let children = children.map(|child| child_stable_id(&object.id, &child.component.slot_id));
    children.filter(|child| !capture.appeared.contains(child))
}

/// The players who are away, and those who are here.
fn encode_players(capture: &Capture, registry: &ClassRegistry) -> BTreeMap<String, SaveData> {
    let away = capture.away.iter();
    let away = away.map(|(player, save)| (player.clone(), SaveData::clone(save)));
    let here = capture.players.iter();
    let here = here.map(|(player, capture)| (player.clone(), encode_player(capture, registry)));
    away.chain(here).collect()
}

/// A player, or what goes to another zone, as
/// [`super::capture::capture_player`] found them. There is no level
/// to compare with: each object is what it is made from and what differs from
/// its class.
pub(crate) fn encode_player(capture: &Capture, registry: &ClassRegistry) -> SaveData {
    let file = PreparedLevelFile::empty(registry);
    encode(capture, "", &file, &|_| true, Logs::Inside).save
}

fn encode_object(
    object: &CapturedObject,
    baseline: &Baseline,
    class: Option<&ObjectClass>,
    file: &HashMap<&str, &SceneObject>,
    logs: Logs,
    not_saved: &mut Vec<String>,
) -> ObjectState {
    let mut not_saved = |what: String| note(not_saved, format!("object {}, {what}", object.id));
    if object.misplaced {
        not_saved("its transform: it is not a number".into());
    }
    let in_file = file.get(object.id.as_str());
    let spawned = object.spawned.as_ref().map(|spawned| &spawned.name);
    let name = spawned.or(in_file.map(|object| &object.name));
    let name = name.map_or(object.id.as_str(), String::as_str);
    let name = (logs == Logs::Apart).then_some(name);
    let base = baseline.components(&object.id, class);
    let mut components: Vec<ComponentState> = Vec::new();
    if let Some(present) = &object.present {
        let found: BTreeSet<usize> = present
            .iter()
            .filter_map(|key| matching(&base, key))
            .collect();
        components.extend(
            base.iter()
                .enumerate()
                .filter(|(index, _)| !found.contains(index))
                .map(|(_, base)| ComponentState {
                    key: stable_key(&base.key),
                    change: Some(ComponentChange::Removed),
                    ..ComponentState::default()
                }),
        );
    }
    components.extend(object.components.iter().filter_map(|captured| {
        let base = matching(&base, &captured.key).map(|index| &base[index]);
        encode_component(captured, base, class, name, &mut not_saved)
    }));

    let home = home_of(object, class, in_file.copied(), baseline.level);
    let parent = object
        .parent
        .clone()
        .filter(|now| home.as_ref().is_none_or(|home| home.parent != *now));
    let transform = object
        .transform
        .filter(|now| parent.is_some() || home.is_none_or(|home| home.transform != Some(*now)));
    ObjectState {
        spawned: object.spawned.clone(),
        parent,
        transform,
        visible: object
            .visible
            .filter(|now| in_file.map_or(!now, |object| object.visible != *now)),
        components,
    }
}

/// Where a load of the level puts an object.
struct Home {
    parent: ParentState,
    /// `None`: not known without a world.
    transform: Option<TransformState>,
}

fn home_of(
    object: &CapturedObject,
    class: Option<&ObjectClass>,
    in_file: Option<&SceneObject>,
    level: &PreparedLevelFile,
) -> Option<Home> {
    if let Some(file) = in_file {
        return Some(Home {
            parent: file
                .parent
                .clone()
                .map_or(ParentState::None, ParentState::Object),
            transform: level.has_local_transform(file).then(|| TransformState {
                position: file.world_position(),
                rotation: file.world_rotation(),
                scale: file.world_scale(),
            }),
        });
    }
    if object.spawned.is_some() {
        return Some(Home {
            parent: ParentState::None,
            transform: None,
        });
    }
    let (root, slot) = object.id.rsplit_once('#')?;
    let child = class?
        .plan
        .children
        .iter()
        .find(|child| child.component.slot_id == slot)?;
    Some(Home {
        parent: ParentState::Object(match &child.parent_slot {
            Some(parent) => child_stable_id(root, parent),
            None => root.to_owned(),
        }),
        transform: Some(TransformState {
            position: child.local.position,
            rotation: child.local.rotation,
            scale: child.local.scale,
        }),
    })
}
