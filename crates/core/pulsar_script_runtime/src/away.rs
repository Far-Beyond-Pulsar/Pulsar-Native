//! Putting an instance away and bringing it back.
//!
//! A host that takes an object out of the world for a while (level
//! streaming) puts its instance away: the variables are kept as data and the
//! instance is dropped without `end_play`. When the object returns, the host
//! spawns a new instance and lets it go on from that data: `begin_play` does
//! not run again, and `on_return(away_seconds: float)` runs instead.
//!
//! An instance goes only when nothing would be lost, see
//! [`ScriptRuntime::may_be_put_away`].

use pulsar_scenedb::{Entity, World};
use pulsar_script_vm::{Object, Type, TypeRegistry, Value};
use thiserror::Error;

use crate::state::left_out;
use crate::{
    value_from_json, value_to_json, watched, EntityName, RestoreReport, RuntimeError, SavedState,
    ScriptRuntime,
};

/// The variables the host binds anew for every instance.
const BOUND_PREFIXES: [&str; 2] = ["__slot:", "__component:"];

/// Why an instance stays.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum StaysLoaded {
    #[error("no script of it has begun")]
    NotRunning,
    #[error("its class has a construction script")]
    ConstructionScript,
    #[error("a call of it is waiting")]
    Waiting,
    #[error("a call of it is stopped in the debugger")]
    Paused,
    #[error("a timer of it is running")]
    Timer,
    #[error("an event handler of it is due")]
    HandlerDue,
    #[error("variable `{name}` holds {held}")]
    Variable { name: String, held: &'static str },
}

/// What is kept of an instance that is away.
#[derive(Clone, Debug)]
pub struct AwayState {
    saved: SavedState,
    /// What saved games leave out, but an instance that goes on still needs:
    /// hidden node state and variables the class does not save.
    kept: Vec<(String, Value)>,
}

impl AwayState {
    /// The variables as a saved game holds them.
    pub fn saved(&self) -> &SavedState {
        &self.saved
    }
}

impl ScriptRuntime {
    /// Whether nothing of the instance is pending: no waiting or blocked call,
    /// latent timer, paused call or unheard variable change. `false` for an
    /// unknown instance. The host's own timers and event queue are not seen
    /// here.
    pub fn is_idle(&self, object_id: &str) -> bool {
        self.instances.contains_key(object_id) && self.pending_work(object_id).is_none()
    }

    fn pending_work(&self, object_id: &str) -> Option<StaysLoaded> {
        let instance = self.instances.get(object_id)?;
        if !instance.paused.is_empty() {
            return Some(StaysLoaded::Paused);
        }
        if !instance.waiting.is_empty() || !instance.blocked.is_empty() {
            return Some(StaysLoaded::Waiting);
        }
        if !instance.latent.timers().is_empty() {
            return Some(StaysLoaded::Timer);
        }
        let program = &self.classes.get(&instance.class)?.program;
        let watched = program.module().watched.iter().zip(&instance.seen);
        let changed = watched.into_iter().any(|(watched, seen)| {
            let now = program.var(&instance.state, watched.variable as usize);
            now.is_some_and(|now| !watched::same_value(now, seen))
        });
        changed.then_some(StaysLoaded::HandlerDue)
    }

    /// Whether the instance can go and lose nothing. `name` says what an
    /// entity it holds is found again by.
    pub fn may_be_put_away(
        &self,
        object_id: &str,
        name: &dyn Fn(Entity) -> EntityName,
    ) -> Result<(), StaysLoaded> {
        let instance = self.instances.get(object_id);
        let instance = instance.filter(|i| i.begun);
        let instance = instance.ok_or(StaysLoaded::NotRunning)?;
        let class = self.classes.get(&instance.class);
        let class = class.ok_or(StaysLoaded::NotRunning)?;
        if class.entries.construct.is_some() {
            return Err(StaysLoaded::ConstructionScript);
        }
        if let Some(pending) = self.pending_work(object_id) {
            return Err(pending);
        }
        let module = class.program.module();
        for (index, variable) in module.variables.iter().enumerate() {
            if is_bound(&variable.name) {
                continue;
            }
            let Some(value) = class.program.var(&instance.state, index) else {
                continue;
            };
            // What is kept as it is, not by name, would be a dead handle.
            let by_name = !left_out(module, index, variable);
            if let Some(held) = cannot_keep(value, by_name, name) {
                return Err(StaysLoaded::Variable {
                    name: variable.name.clone(),
                    held,
                });
            }
        }
        Ok(())
    }

    /// Drop the instance without `end_play`, keeping what
    /// [`come_back`](Self::come_back) needs.
    pub fn put_away(
        &mut self,
        object_id: &str,
        name: &dyn Fn(Entity) -> EntityName,
    ) -> Result<AwayState, StaysLoaded> {
        self.may_be_put_away(object_id, name)?;
        let captured = self.capture_state(object_id);
        let saved = captured.ok_or(StaysLoaded::NotRunning)?.encode(name);
        let kept = self.kept_values(object_id);
        self.forget(object_id);
        Ok(AwayState { saved, kept })
    }

    fn kept_values(&self, object_id: &str) -> Vec<(String, Value)> {
        let Some(module) = self.module_of(object_id) else {
            return Vec::new();
        };
        let variables = module.variables.iter().enumerate();
        variables
            .filter(|(index, variable)| {
                !is_bound(&variable.name) && left_out(module, *index, variable)
            })
            .filter_map(|(index, variable)| {
                let value = self.variable_at(object_id, index as u32)?;
                Some((variable.name.clone(), value.clone()))
            })
            .collect()
    }

    /// Let a newly spawned instance go on where the one that was put away
    /// stopped: it gets the variables and counts as begun, so `begin_play`
    /// does not run. Change handlers do not run for what it comes back with.
    /// On an error it is left as spawned.
    pub fn come_back(
        &mut self,
        object_id: &str,
        away: &AwayState,
        entity_for: &dyn Fn(&str) -> Option<Entity>,
    ) -> Result<RestoreReport, RuntimeError> {
        let report = self.restore_state_with(object_id, &away.saved, entity_for)?;
        for (name, value) in &away.kept {
            // A class that changed meanwhile may not have it, or not as this.
            if let Err(error) = self.set_variable(object_id, name, value.clone()) {
                tracing::warn!("{error}");
            }
        }
        self.pending_begin_play.retain(|id| id != object_id);
        let classes = &self.classes;
        if let Some(instance) = self.instances.get_mut(object_id) {
            instance.begun = true;
            if let Some(class) = classes.get(&instance.class) {
                instance.seen = watched::seen(&class.program, &instance.state);
            }
        }
        Ok(report)
    }

    /// Run `on_return(away_seconds)` of an instance, if its class has it.
    pub fn on_return(
        &mut self,
        object_id: &str,
        away_seconds: f64,
        world: &mut World,
    ) -> Result<(), RuntimeError> {
        let class = self.class_of(object_id);
        let class = class.and_then(|class| self.classes.get(class));
        match class.and_then(|class| class.entries.on_return) {
            Some(func) => self
                .call(object_id, func, &[Value::Float(away_seconds)], world)
                .map(drop),
            None => Ok(()),
        }
    }
}

fn is_bound(name: &str) -> bool {
    BOUND_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// What `value` holds that would not come back. `by_name`: it is written down
/// as a saved game holds it, so entities are found again by name and a native
/// value needs a form to be saved in.
fn cannot_keep(
    value: &Value,
    by_name: bool,
    name: &dyn Fn(Entity) -> EntityName,
) -> Option<&'static str> {
    let part = |value: &Value| cannot_keep(value, by_name, name);
    match value {
        Value::Entity(entity) => match name(*entity) {
            EntityName::Nothing => None,
            EntityName::Named(_) if by_name => None,
            _ => Some("an entity that would not be found again"),
        },
        Value::Component(component) => {
            (name(component.entity) != EntityName::Nothing).then_some("a component reference")
        }
        // A type that does not say may hold references.
        Value::Object(object)
            if !TypeRegistry::global().holds_no_references(object.type_name()) =>
        {
            Some("a native value")
        }
        Value::Object(object) if by_name && !written_down(object) => {
            Some("a native value that cannot be saved")
        }
        Value::Object(_) => None,
        Value::List(items) => items.iter().find_map(part),
        Value::Tuple(items) => items.iter().find_map(part),
        // A key is never an entity (`MapKey`).
        Value::Map(entries) => entries.values().find_map(part),
        Value::Unit | Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::Str(_) => None,
    }
}

/// Whether `object` can be written down and read again as it is restored. A
/// type may have no saved form, and a number that is not finite has none.
fn written_down(object: &Object) -> bool {
    let ty = Type::Object(object.type_name().to_owned());
    let json = value_to_json(&Value::Object(object.clone()));
    json.is_ok_and(|json| value_from_json(&json, &ty).is_ok())
}
