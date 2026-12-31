//! Overrides that no longer fit their class.
//!
//! A placed instance keeps its overrides when its class changes. When the
//! class loses a component, a property or a script variable, or gives one
//! another type, an override can be left with nothing to apply to. The engine
//! then uses the class's own value. [`conflicts`] finds such overrides, and
//! [`move_override`] gives the value to another part of the class.
//! [`crate::world::collect_overrides`] keeps them, so saving loses none.

use std::collections::BTreeSet;

use pulsar_world_registry::InstanceValue;
use serde_json::{Map, Value};

use crate::component::ClassInstance;
use crate::overrides::{get_path, leaf_paths, remove_path};
use crate::plan::is_removed_override;
use crate::registry::{ClassVariable, ClassVariables};
use crate::template::ClassTemplate;

/// Where an instance keeps an override.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum OverridePlace {
    /// A script variable, by name.
    Variable(String),
    /// A slot's component: one property (dot path), or all of it.
    Slot {
        slot_id: String,
        path: Option<String>,
    },
}

/// Why an override does not fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Misfit {
    VariableGone,
    /// The variable has another type now.
    VariableType,
    ComponentGone,
    PropertyGone,
    /// The property does not take the value.
    PropertyType,
}

/// An override that is not used, because it does not fit the class.
#[derive(Clone, Debug, PartialEq)]
pub struct Conflict {
    pub place: OverridePlace,
    pub misfit: Misfit,
    pub value: Value,
    /// What of the class could take the value instead and has no override of
    /// its own: names of variables, or slot ids.
    pub targets: Vec<String>,
}

/// The overrides of `instance` that do not fit the class of `template`.
pub fn conflicts(
    template: &ClassTemplate,
    instance: &ClassInstance,
    variables: &ClassVariables,
) -> Vec<Conflict> {
    let mut found = Vec::new();
    // Without the compiled class nobody knows which variables it has.
    if variables.compiled {
        for (name, value) in &instance.variable_overrides {
            let known = |it: &&ClassVariable| &it.name == name || it.id.as_ref() == Some(name);
            let misfit = match variables.list.iter().find(known) {
                None => Misfit::VariableGone,
                Some(variable) if !variable.kind.fits(value) => Misfit::VariableType,
                Some(_) => continue,
            };
            let place = OverridePlace::Variable(name.clone());
            found.push(Conflict {
                targets: variables_for(instance, variables, value),
                place,
                misfit,
                value: value.clone(),
            });
        }
    }
    for (slot_id, patch) in &instance.component_overrides {
        if template.slot(slot_id).is_none() {
            // The component it removed is gone from the class as well.
            if is_removed_override(patch) {
                continue;
            }
            let place = OverridePlace::Slot {
                slot_id: slot_id.clone(),
                path: None,
            };
            found.push(Conflict {
                targets: slots_for(template, instance, patch),
                place,
                misfit: Misfit::ComponentGone,
                value: patch.clone(),
            });
            continue;
        }
        found.extend(property_conflicts(template, slot_id, patch));
    }
    found
}

/// Give the override at `place`, a variable or a whole slot, to `target`, one
/// of the [targets](Conflict::targets) of its conflict. Whether a variable
/// takes the value is the caller's to know. Returns whether it moved: nothing
/// that has an override of its own is written over.
pub fn move_override(
    template: &ClassTemplate,
    instance: &mut ClassInstance,
    place: &OverridePlace,
    target: &str,
) -> bool {
    let (overrides, from) = match place {
        OverridePlace::Variable(name) => (&mut instance.variable_overrides, name),
        // One property has nowhere to go: its component's own `renamed` marks
        // move it.
        OverridePlace::Slot { path: Some(_), .. } => return false,
        OverridePlace::Slot { slot_id, .. } => {
            let takes = instance
                .component_overrides
                .get(slot_id)
                .is_some_and(|patch| takes(template, target, patch));
            if !takes {
                return false;
            }
            (&mut instance.component_overrides, slot_id)
        }
    };
    if overrides.contains_key(target) {
        return false;
    }
    let Some(value) = overrides.remove(from) else {
        return false;
    };
    overrides.insert(target.to_string(), value);
    true
}

/// The variables that take `value` and have no override.
fn variables_for(
    instance: &ClassInstance,
    variables: &ClassVariables,
    value: &Value,
) -> Vec<String> {
    let list = variables.list.iter();
    list.filter(|it| !instance.variable_overrides.contains_key(&it.name) && it.kind.fits(value))
        .map(|it| it.name.clone())
        .collect()
}

/// The slots whose component takes `patch` and has no override.
fn slots_for(template: &ClassTemplate, instance: &ClassInstance, patch: &Value) -> Vec<String> {
    let slots = template.def.prefab.components.iter().map(|it| &it.slot_id);
    slots
        .filter(|slot| !instance.component_overrides.contains_key(*slot))
        .filter(|slot| takes(template, slot, patch))
        .cloned()
        .collect()
}

fn takes(template: &ClassTemplate, slot_id: &str, patch: &Value) -> bool {
    taken(template, slot_id, patch).is_some()
        && property_conflicts(template, slot_id, patch).is_empty()
}

/// The properties `patch` sets that `slot_id`'s component takes.
pub(crate) fn fitting_paths(template: &ClassTemplate, slot_id: &str, patch: &Value) -> Vec<String> {
    let misfits: Vec<Option<String>> = property_conflicts(template, slot_id, patch)
        .into_iter()
        .filter_map(|conflict| match conflict.place {
            OverridePlace::Slot { path, .. } => Some(path),
            OverridePlace::Variable(_) => None,
        })
        .collect();
    if misfits.contains(&None) {
        return Vec::new();
    }
    let paths = leaf_paths(patch).into_iter().map(|(path, _)| Some(path));
    paths
        .filter(|path| !misfits.contains(path))
        .flatten()
        .collect()
}

/// The parts of `patch` that the component of `slot_id` does not take.
fn property_conflicts(template: &ClassTemplate, slot_id: &str, patch: &Value) -> Vec<Conflict> {
    if is_removed_override(patch) {
        return Vec::new();
    }
    let conflict = |misfit, path, value| Conflict {
        place: OverridePlace::Slot {
            slot_id: slot_id.to_string(),
            path,
        },
        misfit,
        value,
        targets: Vec::new(),
    };
    let leaves = leaf_paths(patch);
    match taken(template, slot_id, patch) {
        // A component that this build does not have.
        None => Vec::new(),
        Some(Ok(data)) => leaves
            .into_iter()
            .filter(|(path, _)| get_path(&data, path).is_none())
            .map(|(path, value)| conflict(Misfit::PropertyGone, Some(path), value))
            .collect(),
        Some(Err(())) => {
            let refused: Vec<Conflict> = leaves
                .into_iter()
                .filter(|(path, value)| {
                    let one = at_path(path, value.clone());
                    matches!(taken(template, slot_id, &one), Some(Err(())))
                })
                .map(|(path, value)| conflict(Misfit::PropertyType, Some(path), value))
                .collect();
            if refused.is_empty() {
                // Each fits, and all of them together do not.
                vec![conflict(Misfit::PropertyType, None, patch.clone())]
            } else {
                refused
            }
        }
    }
}

/// The data of `slot_id`'s component with `patch` on it, or `Err` when it does
/// not take it. `None` when the class's own component has no value here.
fn taken(template: &ClassTemplate, slot_id: &str, patch: &Value) -> Option<Result<Value, ()>> {
    let slot = template.slot(slot_id)?;
    slot.value.as_ref().ok()?;
    Some(match template.slot_value(slot_id, Some(patch))? {
        InstanceValue::Unresolved(_) => Err(()),
        InstanceValue::Value(value) => {
            pulsar_world_registry::value_engine_class(&slot.class_name, value.as_ref())?
                .to_json()
                .map_err(|_| ())
        }
    })
}

/// A diff that sets `value` at `path` alone.
fn at_path(path: &str, value: Value) -> Value {
    path.rsplit('.').fold(value, |inner, key| {
        Value::Object(Map::from_iter([(key.to_string(), inner)]))
    })
}

/// Put the parts of `stored` that `slot_id`'s component has no property for
/// back into `diff`, the diff of the live component, which cannot show them.
pub(crate) fn keep_unplaced(
    template: impl FnOnce() -> std::sync::Arc<ClassTemplate>,
    slot_id: &str,
    stored: &Value,
    live: &Value,
    diff: Option<Value>,
) -> Option<Value> {
    // Nearly always none, and then nothing is built.
    let missing: BTreeSet<String> = leaf_paths(stored)
        .into_iter()
        .map(|(path, _)| path)
        .filter(|path| !path.is_empty() && get_path(live, path).is_none())
        .collect();
    if missing.is_empty() || is_removed_override(stored) {
        return diff;
    }
    let mut kept = stored.clone();
    let gone: BTreeSet<String> = property_conflicts(&template(), slot_id, stored)
        .into_iter()
        .filter(|conflict| conflict.misfit == Misfit::PropertyGone)
        .filter_map(|conflict| match conflict.place {
            OverridePlace::Slot { path, .. } => path,
            OverridePlace::Variable(_) => None,
        })
        // One the instance took out itself, such as an entry of a map, is not
        // among the gone ones.
        .filter(|path| missing.contains(path))
        .collect();
    if gone.is_empty() {
        return diff;
    }
    for (path, _) in leaf_paths(stored) {
        if !gone.contains(&path) {
            remove_path(&mut kept, &path);
        }
    }
    let mut diff = diff.unwrap_or_else(|| Value::Object(Map::new()));
    crate::overrides::apply(&mut diff, &kept);
    Some(diff)
}
