//! Keeping the undo history right when another program changes objects that it
//! holds.
//!
//! A step holds whole objects as they were before and after it, and undo puts
//! them back whole. So a value that changed outside is put into both sides of
//! every step: undo and redo then leave it alone, and take back the rest. For an
//! object that came or went, the whole object is that value.
//!
//! [`Before::of`] notes the objects before they change, [`Outside::of`] compares
//! them with the level afterwards, and [`Outside::put_into`] corrects one step.

mod values;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use engine_backend::scene::SceneWorldExt as _;
use pulsar_scenedb::World;
use pulsar_world_registry::{InstanceSnapshot, InstanceValue};
use serde_json::Value;

use self::values::put;
use super::{capture_objects, SceneHistoryDelta, SceneHistorySnapshot};
use crate::scene_edit::split_files::ClosedObject;
use crate::scene_edit::{ObjectId, SceneObjectData};

/// One object of a snapshot.
#[derive(Clone, Debug)]
struct State {
    object: SceneObjectData,
    components: Vec<InstanceSnapshot>,
    /// Its class and overrides, for a placed class.
    class: Option<pulsar_class::ClassInstance>,
}

/// One side of a step, by object.
struct Side {
    order: Vec<ObjectId>,
    states: HashMap<ObjectId, State>,
}

impl Side {
    fn take(snapshot: &mut SceneHistorySnapshot) -> Self {
        let mut order = Vec::with_capacity(snapshot.objects.len());
        let mut states = HashMap::with_capacity(snapshot.objects.len());
        for object in std::mem::take(&mut snapshot.objects) {
            let id = object.id.clone();
            let state = State {
                object,
                components: snapshot.components.remove(&id).unwrap_or_default(),
                class: snapshot.class_instances.remove(&id),
            };
            order.push(id.clone());
            states.insert(id, state);
        }
        Self { order, states }
    }

    fn give_back(mut self, snapshot: &mut SceneHistorySnapshot) {
        for id in self.order {
            let Some(state) = self.states.remove(&id) else {
                continue;
            };
            snapshot.objects.push(state.object);
            if !state.components.is_empty() {
                snapshot.components.insert(id.clone(), state.components);
            }
            if let Some(class) = state.class {
                snapshot.class_instances.insert(id, class);
            }
        }
    }

    fn insert(&mut self, id: &ObjectId, state: State) {
        if self.states.insert(id.clone(), state).is_none() {
            self.order.push(id.clone());
        }
    }
}

/// What is known of an object before it changes.
#[derive(Clone, Debug)]
struct Known {
    /// What it is under; `None` when the level does not have it.
    parent: Option<Option<ObjectId>>,
    /// Whether a step holds it.
    recorded: bool,
    /// Its values, if a step holds it and the level has it.
    state: Option<State>,
}

/// Objects as they are before another program's changes to them are followed.
#[derive(Clone, Debug, Default)]
pub(crate) struct Before(HashMap<ObjectId, Known>);

impl Before {
    /// Note the objects `ids`. `steps` is the history, the last edit first and
    /// what can be redone after that: the values of a `closed` object are those
    /// that the history left it with. Only objects that a step holds are copied.
    pub(crate) fn of<'a>(
        world: &World,
        ids: &HashSet<ObjectId>,
        closed: &BTreeMap<ObjectId, ClosedObject>,
        undo: impl Iterator<Item = &'a SceneHistoryDelta>,
        redo: impl Iterator<Item = &'a SceneHistoryDelta>,
    ) -> Self {
        let mut recorded: HashSet<ObjectId> = HashSet::new();
        let mut left: HashMap<ObjectId, State> = HashMap::new();
        let undo = undo.map(|step| (step, &step.after));
        let redo = redo.map(|step| (step, &step.before));
        for (step, state) in undo.chain(redo) {
            let objects = step.before.objects.iter().chain(&step.after.objects);
            let ids = objects.map(|it| &it.id).filter(|id| ids.contains(*id));
            let first: HashSet<ObjectId> =
                ids.filter(|id| !recorded.contains(*id)).cloned().collect();
            for object in &state.objects {
                if first.contains(&object.id) && closed.contains_key(&object.id) {
                    left.insert(object.id.clone(), state_in(state, object));
                }
            }
            recorded.extend(first);
        }

        let mut here = states_of(world, &recorded);
        let known = ids.iter().map(|id| {
            let parent = match closed.get(id) {
                Some(object) => Some(object.parent.clone()),
                None => parent_of(world, id),
            };
            let known = Known {
                parent,
                recorded: recorded.contains(id),
                state: here.remove(id).or_else(|| left.remove(id)),
            };
            (id.clone(), known)
        });
        Self(known.collect())
    }

    /// Add what `later` noted of objects that are not noted here.
    pub(crate) fn extend(&mut self, later: Before) {
        for (id, known) in later.0 {
            self.0.entry(id).or_insert(known);
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

fn state_in(snapshot: &SceneHistorySnapshot, object: &SceneObjectData) -> State {
    let components = snapshot.components.get(&object.id);
    State {
        object: object.clone(),
        components: components.cloned().unwrap_or_default(),
        class: snapshot.class_instances.get(&object.id).cloned(),
    }
}

fn states_of(world: &World, ids: &HashSet<ObjectId>) -> HashMap<ObjectId, State> {
    Side::take(&mut capture_objects(world, ids)).states
}

/// What `id` is under; `None` when it is not in `world`.
fn parent_of(world: &World, id: &str) -> Option<Option<ObjectId>> {
    let parent = world.parent_of(world.entity_for(id)?);
    Some(parent.and_then(|it| world.stable_id_of(it).map(str::to_owned)))
}

/// A change to an object that a step may hold.
enum Change {
    Came(Box<State>),
    Went,
    Values(Box<Values>),
}

/// The values of one object that differ, before and after.
struct Values {
    /// The object's own ones ([`fields_of`]); equal when none differs.
    fields: [Value; 2],
    class: [Option<pulsar_class::ClassInstance>; 2],
    /// Only the components that differ, by their id.
    components: Vec<[Option<InstanceSnapshot>; 2]>,
}

/// What another program changed, for the history.
#[derive(Default)]
pub(crate) struct Outside {
    changes: HashMap<ObjectId, Change>,
    /// Objects with other values, and what an object is under that changed, came
    /// or was put there. Taking one of these out would take the change along.
    needed: HashSet<ObjectId>,
}

impl Outside {
    /// Compare `before` with `world`. Objects that are `closed` cannot be
    /// compared yet; they are handed back.
    pub(crate) fn of(
        before: Before,
        world: &World,
        closed: &BTreeMap<ObjectId, ClosedObject>,
    ) -> (Self, Before) {
        let (closed, open): (HashMap<_, _>, HashMap<_, _>) =
            before.0.into_iter().partition(|(id, _)| {
                let is_here = world.entity_for(id).is_some();
                !is_here && closed.contains_key(id)
            });
        let recorded = open.iter().filter(|(_, known)| known.recorded);
        let recorded = recorded.map(|(id, _)| id.clone()).collect();
        let mut here = states_of(world, &recorded);
        let mut outside = Self::default();
        for (id, known) in open {
            let parent = parent_of(world, &id);
            if parent.is_some() && parent != known.parent {
                outside.need_what_is_above(world, &id);
            }
            let change = match (known.parent, here.remove(&id)) {
                (Some(_), _) if parent.is_none() => Some(Change::Went),
                (None, Some(state)) => Some(Change::Came(Box::new(state))),
                (Some(_), Some(state)) => known
                    .state
                    .and_then(|old| Values::of(old, state))
                    .map(|values| Change::Values(Box::new(values))),
                _ => None,
            };
            if let Some(change) = change {
                if matches!(change, Change::Values(_)) {
                    outside.needed.insert(id.clone());
                    outside.need_what_is_above(world, &id);
                }
                outside.changes.insert(id, change);
            }
        }
        (outside, Before(closed))
    }

    fn need_what_is_above(&mut self, world: &World, id: &str) {
        let mut above = world.entity_for(id).and_then(|it| world.parent_of(it));
        while let Some(entity) = above {
            if let Some(id) = world.stable_id_of(entity) {
                self.needed.insert(id.to_owned());
            }
            above = world.parent_of(entity);
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.needed.is_empty()
    }

    fn went(&self, id: &str) -> bool {
        matches!(self.changes.get(id), Some(Change::Went))
    }

    /// Put the changes into both sides of `step`. `false` when they replaced
    /// all that it did, so that it is of no use.
    pub(crate) fn put_into(&self, step: &mut SceneHistoryDelta) -> bool {
        let objects = || step.before.objects.iter().chain(&step.after.objects);
        let is_hit = |object: &SceneObjectData| {
            self.changes.contains_key(&object.id)
                || self.needed.contains(&object.id)
                || object.parent.as_ref().is_some_and(|id| self.went(id))
        };
        if !objects().any(is_hit) {
            return true;
        }
        let ids: BTreeSet<ObjectId> = objects().map(|it| it.id.clone()).collect();
        let mut before = Side::take(&mut step.before);
        let mut after = Side::take(&mut step.after);
        let mut replaced = false;
        for id in &ids {
            if let Some(change) = self.changes.get(id) {
                replaced |= change.put_into(id, &mut before, &mut after);
            }
            if self.needed.contains(id) {
                let sides = (before.states.get(id), after.states.get(id));
                match sides {
                    (Some(state), None) => after.insert(id, state.clone()),
                    (None, Some(state)) => before.insert(id, state.clone()),
                    _ => continue,
                }
                replaced = true;
            }
        }
        for side in [&mut before, &mut after] {
            self.let_go_of_parents(side);
        }
        let does_something = !replaced || !is_same(&before, &after);
        before.give_back(&mut step.before);
        after.give_back(&mut step.after);
        step.overtaken |= replaced;
        does_something
    }

    /// An object that undo brings back stands at the top when what it was under
    /// went meanwhile.
    fn let_go_of_parents(&self, side: &mut Side) {
        let is_gone = |id: &ObjectId| self.went(id) && !side.states.contains_key(id);
        let objects = side.states.iter();
        let homeless = objects.filter(|(_, it)| it.object.parent.as_ref().is_some_and(is_gone));
        let homeless: Vec<ObjectId> = homeless.map(|(id, _)| id.clone()).collect();
        for id in homeless {
            if let Some(state) = side.states.get_mut(&id) {
                state.object.parent = None;
            }
        }
    }
}

impl Change {
    /// Whether it replaced something that the step changed.
    fn put_into(&self, id: &ObjectId, before: &mut Side, after: &mut Side) -> bool {
        match self {
            Self::Values(values) => {
                let sides = [before.states.get_mut(id), after.states.get_mut(id)];
                let mut sides: Vec<&mut State> = sides.into_iter().flatten().collect();
                values.put_into(&mut sides)
            }
            Self::Went => {
                let differed = match (before.states.remove(id), after.states.remove(id)) {
                    (Some(before), Some(after)) => !before.is_same(&after),
                    _ => true,
                };
                before.order.retain(|it| it != id);
                after.order.retain(|it| it != id);
                differed
            }
            Self::Came(state) => {
                let differed = match (before.states.get(id), after.states.get(id)) {
                    (Some(before), Some(after)) => !before.is_same(after),
                    _ => true,
                };
                before.insert(id, State::clone(state));
                after.insert(id, State::clone(state));
                differed
            }
        }
    }
}

fn is_same(before: &Side, after: &Side) -> bool {
    before.states.len() == after.states.len()
        && before.states.iter().all(|(id, state)| {
            let after = after.states.get(id);
            after.is_some_and(|after| state.is_same(after))
        })
}

impl State {
    fn is_same(&self, other: &Self) -> bool {
        let mut components = self.components.iter().zip(&other.components);
        fields_of(&self.object) == fields_of(&other.object)
            && json_of(&self.class) == json_of(&other.class)
            && self.components.len() == other.components.len()
            && components.all(|(one, other)| is_same_component(one, other))
    }
}

fn is_same_component(one: &InstanceSnapshot, other: &InstanceSnapshot) -> bool {
    one.meta == other.meta && one.enabled == other.enabled && data_of(one) == data_of(other)
}

/// The values of the object itself, without what a restore does not write.
fn fields_of(object: &SceneObjectData) -> Value {
    let mut fields = json_of(object);
    if let Some(map) = fields.as_object_mut() {
        for derived in ["id", "children", "scene_path"] {
            map.remove(derived);
        }
    }
    fields
}

fn json_of(value: &impl serde::Serialize) -> Value {
    serde_json::to_value(value).unwrap_or_default()
}

/// The component's data as a file has it; null when it has none.
fn data_of(component: &InstanceSnapshot) -> Value {
    match &component.value {
        InstanceValue::Unresolved(unresolved) => unresolved.data.clone(),
        InstanceValue::Value(value) => {
            let class = &component.meta.class_name;
            let class = pulsar_world_registry::value_engine_class(class, value.as_ref());
            let data = class.and_then(|class| class.to_json().ok());
            data.unwrap_or_default()
        }
    }
}

impl Values {
    /// `None` when nothing differs.
    fn of(old: State, new: State) -> Option<Self> {
        let mut fields = [fields_of(&old.object), fields_of(&new.object)];
        if old.object.parent != new.object.parent {
            // Its place is given from its parent, so it is another place even
            // when the numbers are the same.
            if let Some(map) = fields[0].as_object_mut() {
                map.remove("transform");
            }
        }
        let mut components = Vec::new();
        let mut left = new.components;
        for old in old.components {
            let at = left.iter().position(|it| it.meta.id == old.meta.id);
            let new = at.map(|at| left.remove(at));
            let stays = new.as_ref();
            let stays = stays.is_some_and(|new| is_same_component(&old, new));
            if !stays {
                components.push([Some(old), new]);
            }
        }
        components.extend(left.into_iter().map(|new| [None, Some(new)]));
        let class = [old.class, new.class];
        let is_none = fields[0] == fields[1]
            && json_of(&class[0]) == json_of(&class[1])
            && components.is_empty();
        (!is_none).then_some(Self {
            fields,
            class,
            components,
        })
    }

    /// Whether it replaced something in which `sides` differed.
    fn put_into(&self, sides: &mut [&mut State]) -> bool {
        let mut replaced = false;
        let mut objects: Vec<_> = sides.iter().map(|it| Some(json_of(&it.object))).collect();
        let [old, new] = &self.fields;
        replaced |= put(&mut objects, Some(old), Some(new));
        for (side, object) in sides.iter_mut().zip(objects) {
            match serde_json::from_value(object.unwrap_or_default()) {
                Ok(object) => side.object = object,
                Err(error) => tracing::error!("An undo step keeps an old object: {error}"),
            }
        }
        replaced |= self.put_class(sides);
        for [old, new] in &self.components {
            replaced |= put_component(sides, old.as_ref(), new.as_ref());
        }
        replaced
    }

    fn put_class(&self, sides: &mut [&mut State]) -> bool {
        let as_json = |class: &Option<_>| class.as_ref().map(json_of);
        let [old, new] = [as_json(&self.class[0]), as_json(&self.class[1])];
        if old == new {
            return false;
        }
        let mut classes: Vec<_> = sides.iter().map(|it| as_json(&it.class)).collect();
        let replaced = put(&mut classes, old.as_ref(), new.as_ref());
        for (side, class) in sides.iter_mut().zip(classes) {
            let class = class.map(serde_json::from_value).transpose();
            side.class = class.unwrap_or_else(|_| self.class[1].clone());
        }
        replaced
    }
}

/// Put the change of one component into `sides`.
fn put_component(
    sides: &mut [&mut State],
    old: Option<&InstanceSnapshot>,
    new: Option<&InstanceSnapshot>,
) -> bool {
    let Some(id) = old.or(new).map(|it| it.meta.id) else {
        return false;
    };
    let at = |side: &State| side.components.iter().position(|it| it.meta.id == id);
    let (Some(old), Some(new)) = (old, new) else {
        // It came or went as a whole.
        let differed = match &*sides {
            [one, other] => match (at(one), at(other)) {
                (Some(a), Some(b)) => !is_same_component(&one.components[a], &other.components[b]),
                (one, other) => one.is_some() != other.is_some(),
            },
            _ => false,
        };
        for side in sides {
            match (at(side), new) {
                (Some(at), Some(new)) => side.components[at] = new.clone(),
                (None, Some(new)) => side.components.push(new.clone()),
                (Some(at), None) => drop(side.components.remove(at)),
                (None, None) => {}
            }
        }
        return differed;
    };

    let mut held: Vec<&mut InstanceSnapshot> = Vec::with_capacity(sides.len());
    for side in sides {
        held.extend(side.components.iter_mut().find(|it| it.meta.id == id));
    }
    let mut replaced = false;
    if old.enabled != new.enabled {
        replaced |= matches!(&*held, [one, other] if one.enabled != other.enabled);
        held.iter_mut().for_each(|it| it.enabled = new.enabled);
    }
    let (old_data, new_data) = (data_of(old), data_of(new));
    let mut data: Vec<_> = held.iter().map(|it| Some(data_of(it))).collect();
    replaced |= put(&mut data, Some(&old_data), Some(&new_data));
    for (component, data) in held.into_iter().zip(data) {
        let data = data.unwrap_or_default();
        if old_data != new_data {
            component.value = if data == new_data {
                new.clone().value
            } else {
                value_from(&new.meta.class_name, data).unwrap_or_else(|| new.clone().value)
            };
        }
        if old.meta != new.meta {
            component.meta = new.meta.clone();
        }
    }
    replaced
}

/// A value that is neither what a side holds nor what the file has. `None` for
/// data that the class cannot read.
fn value_from(class: &str, data: Value) -> Option<InstanceValue> {
    let value = pulsar_world_registry::decode_world_component_value(class, &data)?;
    value.ok().map(InstanceValue::Value)
}
