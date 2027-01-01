//! Saving and restoring an instance's variables.
//!
//! A [`SavedState`] is a versioned, language-neutral snapshot of one
//! instance: the class, its schema version, and each persistable variable
//! with its stable id, name, type and value. Restoring it into the current
//! version of the class goes through the same migration as hot reload
//! (match by id, then name; report what changed; run `migrate` if the class
//! version moved on), so a save written by an older version of a class
//! loads into a newer one.
//!
//! Entity and component references are process-local handles.
//! [`ScriptRuntime::save_state`] leaves those variables out, and they keep
//! whatever the host bound them to. A host that can name entities (saved
//! games, by StableId) saves entity variables too:
//! [`ScriptRuntime::capture_state`] clones an instance's values, which is
//! cheap, and [`CapturedState::encode`] writes them on any thread;
//! [`ScriptRuntime::restore_state_with`] resolves the names again. Component
//! references are never saved. This is the codec a save/load system builds
//! on; it is not a save system.

use std::collections::HashSet;
use std::sync::Arc;

use pulsar_scenedb::{Entity, World};
use pulsar_script_vm::{
    Continuation, FrameState, Module, Program, Timer, Type, TypeRegistry, Value, Variable, Wake,
};
use serde::{Deserialize, Serialize};

use crate::json::value_from_json_parts;
use crate::reload::carry_state;
use crate::{ChangeKind, PartFor, RuntimeError, ScriptRuntime, VariableChange};

/// One instance's saved variables. See the module docs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedState {
    pub class: String,
    #[serde(default)]
    pub class_version: u32,
    pub variables: Vec<SavedVariable>,
    /// What the instance was waiting for, and its timers. `None`: not said, so
    /// what a loaded game's scripts started stays. `Some`, also empty: this is
    /// all of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latent: Option<SavedLatent>,
}

/// The waiting calls and timers of one instance.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedLatent {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub waits: Vec<SavedWait>,
    /// `schedule::*` timers.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub timers: Vec<SavedTimer>,
    pub last_timer: i64,
    /// `timer::*` timers, which the host runs and fills in
    /// ([`CapturedState::set_event_timers`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub event_timers: Vec<SavedEventTimer>,
}

/// One call that waits.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedWait {
    pub until: SavedWake,
    /// The suspended functions, outermost first, each with its place.
    pub frames: Vec<(String, usize)>,
    /// Their registers, with the type each was saved as. `null`: as it starts.
    pub registers: Vec<(Type, serde_json::Value)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SavedWake {
    /// Seconds of game time still to pass.
    Seconds(f64),
    Frames(u32),
    Until(String),
    Event(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedTimer {
    pub handle: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub function: String,
    pub remaining: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedEventTimer {
    pub id: i64,
    pub remaining: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<f64>,
}

impl SavedLatent {
    pub fn is_empty(&self) -> bool {
        self.waits.is_empty() && self.timers.is_empty() && self.event_timers.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedVariable {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub ty: Type,
    pub value: serde_json::Value,
}

/// What restoring a [`SavedState`] did.
#[derive(Debug, Default)]
pub struct RestoreReport {
    /// Variables restored unchanged.
    pub variables_kept: usize,
    /// Renames, resets, retypes, removals and `migrate` runs.
    pub changes: Vec<VariableChange>,
    /// Saved values that could not be read back (variable name, reason);
    /// those variables start at their defaults.
    pub unreadable: Vec<(String, String)>,
}

/// A script value as JSON, for saving. `Err` for handles that are only
/// meaningful inside one process.
pub fn value_to_json(value: &Value) -> Result<serde_json::Value, String> {
    value_to_json_with(value, &|_| Err("an entity cannot be saved".to_owned()))
}

/// [`value_to_json`] for showing a value: each entity in it, that of a
/// component reference too, is written as `entity_name` says.
pub fn value_to_json_naming(
    value: &Value,
    entity_name: &dyn Fn(Entity) -> serde_json::Value,
) -> Result<serde_json::Value, String> {
    value_to_json_with(value, &|held| match held {
        Held::Entity(entity) | Held::Component(entity) => Ok(entity_name(entity)),
    })
}

/// [`value_to_json`], with `entity_name` writing the entities.
fn value_to_json_with(
    value: &Value,
    entity_name: &dyn Fn(Held) -> Result<serde_json::Value, String>,
) -> Result<serde_json::Value, String> {
    use serde_json::Value as J;
    let value_to_json = |value: &Value| value_to_json_with(value, entity_name);
    match value {
        Value::Bool(b) => Ok(J::Bool(*b)),
        Value::Int(i) => Ok(J::from(*i)),
        // JSON has no number for NaN or the infinities, which are legal
        // script values: they are written as the strings `NaN`, `inf` and
        // `-inf`, which `value_from_json` reads back, so no legal value
        // fails a save.
        Value::Float(f) => Ok(match serde_json::Number::from_f64(*f) {
            Some(number) => J::Number(number),
            None => J::String(f.to_string()),
        }),
        Value::Str(s) => Ok(J::String(s.to_string())),
        Value::Object(object) => {
            let text = TypeRegistry::global().encode_value(object)?;
            serde_json::from_str(&text).map_err(|e| e.to_string())
        }
        Value::List(items) => items
            .iter()
            .map(&value_to_json)
            .collect::<Result<_, _>>()
            .map(J::Array),
        Value::Tuple(items) => items
            .iter()
            .map(&value_to_json)
            .collect::<Result<_, _>>()
            .map(J::Array),
        // Entries as `[key, value]` pairs, in key order: keys need not be strings.
        Value::Map(entries) => entries
            .iter()
            .map(|(key, value)| {
                Ok(J::Array(vec![
                    value_to_json(&key.to_value())?,
                    value_to_json(value)?,
                ]))
            })
            .collect::<Result<_, String>>()
            .map(J::Array),
        Value::Entity(entity) => entity_name(Held::Entity(*entity)),
        Value::Component(component) => entity_name(Held::Component(component.entity)),
        other => Err(format!("a {} cannot be saved", other.kind())),
    }
}

/// An entity inside a value: as itself, or as what a component reference is
/// about.
#[derive(Clone, Copy)]
enum Held {
    Entity(Entity),
    Component(Entity),
}

fn is_persistable(ty: &Type) -> bool {
    can_save(ty, false)
}

/// Whether values of `ty` can be saved, `entities` included or not.
fn can_save(ty: &Type, entities: bool) -> bool {
    match ty {
        Type::Entity | Type::Component(_) => entities,
        Type::Unit => false,
        Type::List(element) => can_save(element, entities),
        Type::Map(key, value) => can_save(key, entities) && can_save(value, entities),
        Type::Tuple(items) => items.iter().all(|item| can_save(item, entities)),
        _ => true,
    }
}

/// Visit every entity in `value`, that of a component reference too.
pub(crate) fn each_entity(value: &Value, visit: &mut dyn FnMut(Entity)) {
    match value {
        Value::Entity(entity) => visit(*entity),
        Value::Component(component) => visit(component.entity),
        Value::List(items) => items.iter().for_each(|item| each_entity(item, visit)),
        Value::Tuple(items) => items.iter().for_each(|item| each_entity(item, visit)),
        // A key is never an entity (`MapKey`).
        Value::Map(entries) => entries.values().for_each(|item| each_entity(item, visit)),
        _ => {}
    }
}

impl SavedState {
    /// Whether every variable can be told from the others by name and by id.
    fn check_identities(&self) -> Result<(), String> {
        let (mut names, mut ids) = (HashSet::new(), HashSet::new());
        for variable in &self.variables {
            if !names.insert(variable.name.as_str()) {
                return Err(format!("the save has `{}` twice", variable.name));
            }
            if let Some(id) = &variable.id {
                if id.is_empty() || !ids.insert(id.as_str()) {
                    return Err(format!(
                        "the save has an empty or repeated variable id (`{}`)",
                        variable.name
                    ));
                }
            }
        }
        Ok(())
    }

    /// Whether it has a value for `variable`, by id or else by name.
    fn holds(&self, variable: &Variable) -> bool {
        self.variables.iter().any(|v| match (&v.id, &variable.id) {
            (Some(saved), Some(current)) => saved == current,
            _ => v.name == variable.name,
        })
    }
}

/// What a saved entity reference becomes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntityName {
    /// It is found again under this name.
    Named(String),
    /// A component instance: it is found again on the object called `object`,
    /// as the instance placed from `slot`, else as the `nth` of its class.
    Part {
        object: String,
        slot: Option<String>,
        nth: usize,
    },
    /// It refers to nothing (never set, or the object is gone).
    Nothing,
    /// It refers to something the save does not hold: the variable is left
    /// out, and keeps what the loading game gives it.
    NotSaved,
}

/// One instance's variables as they were, cloned but not encoded. Holds no
/// world, so it can be encoded on another thread.
pub struct CapturedState {
    module: Arc<Module>,
    /// Parallel to the module's variables; `None` for a variable never saved.
    values: Vec<Option<Value>>,
    /// `None` for a class that never waits, and while the debugger holds a
    /// call.
    latent: Option<CapturedLatent>,
}

struct CapturedLatent {
    waits: Vec<(SavedWake, Continuation)>,
    timers: Vec<SavedTimer>,
    last_timer: i64,
    event_timers: Vec<SavedEventTimer>,
}

/// Whether anything a class can do leaves something pending.
fn can_wait(module: &Module) -> bool {
    let waits = |f: &pulsar_script_vm::Function| {
        f.code
            .iter()
            .any(|i| matches!(i, pulsar_script_vm::Instr::Wait { .. }))
    };
    module.functions.iter().any(waits)
        || module.imports.iter().any(|import| {
            ["wait::", "schedule::", "timer::"]
                .iter()
                .any(|prefix| import.name.starts_with(prefix))
        })
}

impl CapturedState {
    /// Visit every entity the values refer to.
    pub fn each_entity(&self, visit: &mut dyn FnMut(Entity)) {
        for value in self.values.iter().flatten() {
            each_entity(value, visit);
        }
        for (_, call) in self.latent.iter().flat_map(|latent| &latent.waits) {
            call.registers().iter().for_each(|v| each_entity(v, visit));
        }
    }

    /// The host's own timers of this instance.
    pub fn set_event_timers(&mut self, timers: Vec<SavedEventTimer>) {
        if let Some(latent) = &mut self.latent {
            latent.event_timers = timers;
        }
    }

    /// The waiting calls and timers as data. `None` also when a call holds
    /// something that cannot be written down: then none of them is said.
    fn encode_latent(&self, name: &dyn Fn(Entity) -> EntityName) -> Option<SavedLatent> {
        let latent = self.latent.as_ref()?;
        let mut waits = Vec::with_capacity(latent.waits.len());
        for (until, call) in &latent.waits {
            let mut registers = Vec::new();
            for (ty, value) in call.register_types().into_iter().zip(call.registers()) {
                let value = match value {
                    Value::Unit => serde_json::Value::Null,
                    // What a register holds of an object that is not saved is
                    // nothing after the load.
                    value => match value_to_json_with(value, &|held| match held {
                        Held::Entity(entity) => Ok(match name(entity) {
                            EntityName::Named(name) => name.into(),
                            _ => serde_json::Value::Null,
                        }),
                        Held::Component(entity) => {
                            Ok(component_json(name(entity)).unwrap_or(serde_json::Value::Null))
                        }
                    }) {
                        Ok(value) => value,
                        Err(reason) => {
                            tracing::warn!(
                                class = %self.module.name,
                                "Script waits not saved: {reason}"
                            );
                            return None;
                        }
                    },
                };
                registers.push((ty.clone(), value));
            }
            waits.push(SavedWait {
                until: until.clone(),
                frames: call
                    .frame_states()
                    .into_iter()
                    .map(|f| (f.function, f.pc))
                    .collect(),
                registers,
            });
        }
        Some(SavedLatent {
            waits,
            timers: latent.timers.clone(),
            last_timer: latent.last_timer,
            event_timers: latent.event_timers.clone(),
        })
    }

    /// Encode the values, naming entities with `name`. A value that cannot be
    /// encoded is reported and left out; the rest are still saved.
    pub fn encode(&self, name: &dyn Fn(Entity) -> EntityName) -> SavedState {
        let mut variables = Vec::new();
        for (variable, value) in self.module.variables.iter().zip(&self.values) {
            let Some(value) = value else { continue };
            let not_saved = std::cell::Cell::new(false);
            let left_out = || {
                not_saved.set(true);
                Err("it refers to an object that is not saved".to_owned())
            };
            let encoded = value_to_json_with(value, &|held| match held {
                Held::Entity(entity) => match name(entity) {
                    EntityName::Named(name) => Ok(serde_json::Value::String(name)),
                    EntityName::Nothing => Ok(serde_json::Value::Null),
                    EntityName::Part { .. } | EntityName::NotSaved => left_out(),
                },
                Held::Component(entity) => match component_json(name(entity)) {
                    Some(json) => Ok(json),
                    None => left_out(),
                },
            });
            match encoded {
                Ok(value) => variables.push(SavedVariable {
                    id: variable.id.clone(),
                    name: variable.name.clone(),
                    ty: variable.ty.clone(),
                    value,
                }),
                Err(_) if not_saved.get() => {}
                Err(reason) => tracing::warn!(
                    class = %self.module.name,
                    variable = %variable.name,
                    "Script variable not saved: {reason}"
                ),
            }
        }
        SavedState {
            class: self.module.name.clone(),
            class_version: self.module.class_version,
            variables,
            latent: self.encode_latent(name),
        }
    }
}

/// A component reference to what is called `name`; `None` if it is not saved.
fn component_json(name: EntityName) -> Option<serde_json::Value> {
    match name {
        EntityName::Named(object) => Some(serde_json::json!({ "entity": object })),
        EntityName::Part { object, slot, nth } => {
            let mut json = serde_json::json!({ "entity": object, "nth": nth });
            if let Some(slot) = slot {
                json["slot"] = slot.into();
            }
            Some(json)
        }
        EntityName::Nothing => Some(serde_json::Value::Null),
        EntityName::NotSaved => None,
    }
}

impl ScriptRuntime {
    /// Snapshot an instance's persistable variables.
    pub fn save_state(&self, object_id: &str) -> Result<SavedState, RuntimeError> {
        let instance = self
            .instances
            .get(object_id)
            .ok_or_else(|| RuntimeError::UnknownInstance(object_id.to_owned()))?;
        let program = &self
            .classes
            .get(&instance.class)
            .ok_or_else(|| RuntimeError::UnknownClass(instance.class.clone()))?
            .program;
        let module = program.module();
        let mut variables = Vec::new();
        for (index, variable) in module.variables.iter().enumerate() {
            if !is_persistable(&variable.ty) {
                continue;
            }
            let value = program
                .var(&instance.state, index)
                .expect("instances hold every variable");
            let value = value_to_json(value).map_err(|reason| RuntimeError::BadVariable {
                name: variable.name.clone(),
                reason,
            })?;
            variables.push(SavedVariable {
                id: variable.id.clone(),
                name: variable.name.clone(),
                ty: variable.ty.clone(),
                value,
            });
        }
        Ok(SavedState {
            class: instance.class.clone(),
            class_version: module.class_version,
            variables,
            latent: None,
        })
    }

    /// Clone an instance's variables, entity references included, for
    /// [`CapturedState::encode`]. `None` when there is no such instance.
    pub fn capture_state(&self, object_id: &str) -> Option<CapturedState> {
        let instance = self.instances.get(object_id)?;
        let program = &self.classes.get(&instance.class)?.program;
        let module = Arc::clone(program.module());
        let values = module
            .variables
            .iter()
            .enumerate()
            .map(|(index, variable)| {
                (can_save(&variable.ty, true) && !left_out(&module, index, variable))
                    .then(|| program.var(&instance.state, index).cloned())
                    .flatten()
            })
            .collect();
        let latent = (can_wait(&module) && instance.paused.is_empty()).then(|| {
            let timed = instance.waiting.iter().map(|(due, call)| {
                let remaining = (due - self.time).max(0.0);
                (SavedWake::Seconds(remaining), call.clone())
            });
            let blocked = instance.blocked.iter().map(|(wake, call)| {
                let until = match wake {
                    Wake::Frames(count) => SavedWake::Frames(*count),
                    Wake::Until { predicate } => SavedWake::Until(predicate.clone()),
                    Wake::Event { name } => SavedWake::Event(name.clone()),
                };
                (until, call.clone())
            });
            let timers = instance.latent.timers().iter().map(|t| SavedTimer {
                handle: t.handle,
                key: t.key.clone(),
                function: t.function.clone(),
                remaining: t.remaining,
                repeat: t.repeat,
            });
            CapturedLatent {
                waits: timed.chain(blocked).collect(),
                timers: timers.collect(),
                last_timer: instance.latent.last_handle(),
                event_timers: Vec::new(),
            }
        });
        Some(CapturedState {
            module,
            values,
            latent,
        })
    }

    /// Load `saved` into an instance of the same class, migrating it to the
    /// class's current version. Conflicting identities in `saved` (a
    /// repeated id or name) are refused rather than guessed at.
    pub fn restore_state(
        &mut self,
        object_id: &str,
        saved: &SavedState,
    ) -> Result<RestoreReport, RuntimeError> {
        self.restore_state_with(object_id, saved, &|_| None)
    }

    /// [`restore_state`](Self::restore_state), finding the entities `saved`
    /// names with `entity_for`. An entity or component variable `saved` does
    /// not have keeps its current value.
    pub fn restore_state_with(
        &mut self,
        object_id: &str,
        saved: &SavedState,
        entity_for: &dyn Fn(&str) -> Option<Entity>,
    ) -> Result<RestoreReport, RuntimeError> {
        self.restore_state_in(object_id, saved, entity_for, &|object, _, _, _| object)
    }

    /// [`restore_state_with`](Self::restore_state_with), finding the component
    /// instances `saved` names with `part_for`.
    pub fn restore_state_in(
        &mut self,
        object_id: &str,
        saved: &SavedState,
        entity_for: &dyn Fn(&str) -> Option<Entity>,
        part_for: &PartFor<'_>,
    ) -> Result<RestoreReport, RuntimeError> {
        let bad = |reason: String| RuntimeError::State {
            object_id: object_id.to_owned(),
            reason,
        };
        let instance = self
            .instances
            .get(object_id)
            .ok_or_else(|| RuntimeError::UnknownInstance(object_id.to_owned()))?;
        if instance.class != saved.class {
            return Err(bad(format!(
                "the save is of class `{}`, the instance is `{}`",
                saved.class, instance.class
            )));
        }
        let class = self
            .classes
            .get(&instance.class)
            .ok_or_else(|| RuntimeError::UnknownClass(instance.class.clone()))?;

        saved.check_identities().map_err(bad)?;

        let mut report = RestoreReport::default();
        let old_vars: Vec<Variable> = saved
            .variables
            .iter()
            .map(|v| Variable {
                name: v.name.clone(),
                ty: v.ty.clone(),
                default: None,
                id: v.id.clone(),
            })
            .collect();
        let old_values: Vec<Option<Value>> = saved
            .variables
            .iter()
            .map(
                |v| match value_from_json_parts(&v.value, &v.ty, entity_for, part_for) {
                    Ok(value) => Some(value),
                    Err(reason) => {
                        report.unreadable.push((v.name.clone(), reason));
                        None
                    }
                },
            )
            .collect();

        let mut carried = carry_state(
            class,
            object_id,
            &old_vars,
            saved.class_version,
            &old_values,
            &mut World::new(),
        )?;
        // Handles the save does not hold keep what the host bound.
        let program = &class.program;
        for (index, variable) in program.module().variables.iter().enumerate() {
            let kept = !is_persistable(&variable.ty) || left_out(program.module(), index, variable);
            if kept && !saved.holds(variable) {
                if let Some(current) = program.var(&instance.state, index) {
                    let _ = program.set_var(&mut carried.state, index, current.clone());
                }
            }
        }
        // A variable the save simply lacks is "new", but one that is a
        // handle is not interesting to report.
        carried.changes.retain(|c| {
            !(matches!(c.kind, ChangeKind::Defaulted)
                && program
                    .variable(&c.variable)
                    .is_some_and(|i| !is_persistable(&program.module().variables[i].ty)))
        });
        for (index, variable) in program.module().variables.iter().enumerate() {
            if left_out(program.module(), index, variable) {
                if let Some(current) = program.var(&instance.state, index) {
                    let _ = program.set_var(&mut carried.state, index, current.clone());
                }
            }
        }
        carried.changes.retain(|c| {
            !(matches!(c.kind, ChangeKind::Defaulted)
                && program
                    .variable(&c.variable)
                    .is_some_and(|i| left_out(program.module(), i, &program.module().variables[i])))
        });
        // All or nothing: half of what was pending would be worse than what
        // the scripts started afresh.
        let latent = saved.latent.as_ref().and_then(|latent| {
            let calls: Result<Vec<_>, String> = latent
                .waits
                .iter()
                .map(|wait| resumed_call(program, wait, entity_for, part_for))
                .collect();
            match calls {
                Ok(calls) => Some((latent, calls)),
                Err(reason) => {
                    report.unreadable.push(("waiting calls".to_owned(), reason));
                    None
                }
            }
        });
        report.variables_kept = carried.kept;
        report.changes = carried.changes;
        let now = self.time;
        let instance = self.instances.get_mut(object_id).expect("checked above");
        instance.state = carried.state;
        if let Some((latent, calls)) = latent {
            instance.waiting.clear();
            instance.blocked.clear();
            for (until, call) in calls {
                match until {
                    SavedWake::Seconds(seconds) => instance.waiting.push((now + seconds, call)),
                    SavedWake::Frames(count) => {
                        instance.blocked.push((Wake::Frames(count), call));
                    }
                    SavedWake::Until(predicate) => {
                        instance.blocked.push((Wake::Until { predicate }, call));
                    }
                    SavedWake::Event(name) => instance.blocked.push((Wake::Event { name }, call)),
                }
            }
            let timers = latent.timers.iter().map(|t| Timer {
                handle: t.handle,
                key: t.key.clone(),
                function: t.function.clone(),
                remaining: t.remaining,
                repeat: t.repeat,
            });
            instance.latent.restore(timers.collect(), latent.last_timer);
        }
        Ok(report)
    }
}

/// Whether a saved game leaves this variable out: the class said so, or the
/// host binds it (a component slot).
pub(crate) fn left_out(module: &Module, index: usize, variable: &Variable) -> bool {
    variable.name.starts_with("__") || module.unsaved.iter().any(|&i| i as usize == index)
}

/// A saved waiting call, in the class as it is now.
fn resumed_call(
    program: &Program,
    wait: &SavedWait,
    entity_for: &dyn Fn(&str) -> Option<Entity>,
    part_for: &PartFor<'_>,
) -> Result<(SavedWake, Continuation), String> {
    let frames: Vec<FrameState> = wait
        .frames
        .iter()
        .map(|(function, pc)| FrameState {
            function: function.clone(),
            pc: *pc,
        })
        .collect();
    let registers = wait
        .registers
        .iter()
        .map(|(ty, json)| match json {
            serde_json::Value::Null => Ok(None),
            json => value_from_json_parts(json, ty, entity_for, part_for).map(Some),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let call = Continuation::from_parts(program, &frames, registers)?;
    let same_types = call
        .register_types()
        .into_iter()
        .eq(wait.registers.iter().map(|(ty, _)| ty));
    if !same_types {
        return Err("the waiting functions changed their registers".to_owned());
    }
    Ok((wait.until.clone(), call))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use pulsar_scenedb::ComponentRef;
    use pulsar_script_vm::MapKey;

    use super::*;
    use crate::value_from_json;

    /// Wherever in a value an entity is, it is found, and so is the one a
    /// component reference is about.
    #[test]
    fn every_entity_in_a_value_is_found() {
        let mut world = World::new();
        let [plain, part, listed, mapped] = [(); 4].map(|_| world.spawn());
        let entries = BTreeMap::from([(MapKey::Int(1), Value::Entity(mapped))]);
        let value = Value::tuple(vec![
            Value::Entity(plain),
            Value::Component(ComponentRef::of::<u8>(part)),
            Value::list(vec![Value::Entity(listed), Value::Int(3)]),
            Value::Map(Arc::new(entries)),
        ]);
        let mut found = Vec::new();
        each_entity(&value, &mut |entity| found.push(entity));
        assert_eq!(found, [plain, part, listed, mapped]);
    }

    /// NaN and the infinities have no JSON number; they must still save
    /// and load as themselves, alone and inside a collection.
    #[test]
    fn non_finite_floats_round_trip() {
        let same = |a: f64, b: f64| a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan());
        for f in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 1.5, 0.0] {
            let json = value_to_json(&Value::Float(f)).unwrap();
            let Value::Float(back) = value_from_json(&json, &Type::Float).unwrap() else {
                panic!("{f} did not come back as a float");
            };
            assert!(same(f, back), "{f} came back as {back}");
        }

        let list = Value::list(vec![Value::Float(f64::INFINITY), Value::Float(f64::NAN)]);
        let json = value_to_json(&list).unwrap();
        let Value::List(back) = value_from_json(&json, &Type::list(Type::Float)).unwrap() else {
            panic!("not a list");
        };
        assert!(matches!(back[0], Value::Float(f) if f == f64::INFINITY));
        assert!(matches!(back[1], Value::Float(f) if f.is_nan()));

        // A finite number written as a string is still not a float.
        assert!(value_from_json(&serde_json::json!("1.5"), &Type::Float).is_err());
    }
}
