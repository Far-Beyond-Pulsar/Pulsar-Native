//! Running the functions of variables that changed (`Module::watched`).
//!
//! What is compared is the value itself, once a tick, so it does not matter
//! who wrote it: the instance's script, another one, a loaded save, or the
//! server of a multiplayer game. The first comparison is with what the
//! instance started from, so a door that joined open runs the function too.

use pulsar_scenedb::World;
use pulsar_script_vm::{FuncId, Instance, Program, Value};

use crate::{RuntimeError, ScriptRuntime};

/// The watched variables of `state` as they are now.
pub(crate) fn seen(program: &Program, state: &Instance) -> Vec<Value> {
    let watched = &program.module().watched;
    let value = |variable| program.var(state, variable as usize).cloned();
    watched
        .iter()
        .map(|watched| value(watched.variable).unwrap_or(Value::Unit))
        .collect()
}

/// Whether a value is still the same. Unlike in a script, NaN is itself.
pub fn same_value(a: &Value, b: &Value) -> bool {
    let all = |a: &[Value], b: &[Value]| {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_value(a, b))
    };
    match (a, b) {
        (Value::Float(a), Value::Float(b)) => a == b || (a.is_nan() && b.is_nan()),
        (Value::List(a), Value::List(b)) => std::sync::Arc::ptr_eq(a, b) || all(a, b),
        (Value::Tuple(a), Value::Tuple(b)) => all(a, b),
        (Value::Map(a), Value::Map(b)) => {
            let same = |((ka, a), (kb, b))| ka == kb && same_value(a, b);
            a.len() == b.len() && a.iter().zip(b.iter()).all(same)
        }
        (a, b) => a == b,
    }
}

impl ScriptRuntime {
    /// Run the functions of the watched variables that changed since the last
    /// call, on every instance that has begun, in spawn order. One that
    /// changes a variable is heard of in the next call.
    pub fn run_change_handlers(&mut self, world: &mut World) -> Vec<RuntimeError> {
        let mut due: Vec<(String, FuncId)> = Vec::new();
        for (id, instance) in &mut self.instances {
            if instance.seen.is_empty() || !instance.begun {
                continue;
            }
            let Some(class) = self.classes.get(&instance.class) else {
                continue;
            };
            let program = &class.program;
            for (watched, seen) in program.module().watched.iter().zip(&mut instance.seen) {
                match program.var(&instance.state, watched.variable as usize) {
                    Some(now) if !same_value(now, seen) => {
                        *seen = now.clone();
                        due.push((id.clone(), FuncId(watched.handler)));
                    }
                    _ => {}
                }
            }
        }
        due.iter()
            .filter_map(|(id, function)| self.call(id, *function, &[], world).err())
            .inspect(|error| tracing::warn!("{error}"))
            .collect()
    }
}
