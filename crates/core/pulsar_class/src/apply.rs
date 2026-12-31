//! Applying a placed instance's overrides to its class.
//!
//! [`plan`] turns some or all of an instance's overrides into a
//! [`DefaultsChange`]: the class's components and variable defaults before and
//! after. [`DefaultsChange::reversed`] is the change that takes it back.
//!
//! A change is applied value by value, and only where the class still holds
//! what the change started from, so it never overwrites an edit made to the
//! class since. The class editor applies the same change to the copy it has
//! open, unsaved edits included.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::component::ClassInstance;
use crate::overrides::{apply, get_path, is_meta_key, remove_path};
use crate::plan::is_removed_override;
use crate::prefab::{BlueprintClassRef, PrefabAsset, PrefabComponent};
use crate::registry::ClassDefinition;

/// Which of an instance's overrides to apply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApplySelection {
    /// Every variable and component override.
    All,
    /// One script variable.
    Variable(String),
    /// One property (dot path) of a slot's component, or with no path the
    /// whole slot, which for a slot the instance removed removes it from the
    /// class.
    Slot {
        slot_id: String,
        path: Option<String>,
    },
}

/// One variable default before and after, as `prefab.json` stores it (`None`:
/// the class gives none).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VariableChange {
    pub name: String,
    pub from: Option<Value>,
    pub to: Option<Value>,
}

/// A change to a class's defaults.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DefaultsChange {
    /// The class's components before the change.
    pub from: Vec<PrefabComponent>,
    /// And after it.
    pub to: Vec<PrefabComponent>,
    pub variables: Vec<VariableChange>,
}

/// Why a change could not be applied.
const CHANGED_SINCE: &str = "The class was changed since, so it is left as it is";

impl DefaultsChange {
    /// Whether it changes nothing.
    pub fn is_empty(&self) -> bool {
        self.from == self.to && self.variables.is_empty()
    }

    /// Whether it takes a component out of the class or puts one back.
    pub fn changes_slots(&self) -> bool {
        !same_slots(&self.from, &self.to)
    }

    /// The change that takes this one back.
    pub fn reversed(&self) -> Self {
        Self {
            from: self.to.clone(),
            to: self.from.clone(),
            variables: self
                .variables
                .iter()
                .map(|v| VariableChange {
                    name: v.name.clone(),
                    from: v.to.clone(),
                    to: v.from.clone(),
                })
                .collect(),
        }
    }

    /// Apply the component part to `components`. Nothing changes on `Err`.
    pub fn apply_to_components(&self, components: &mut Vec<PrefabComponent>) -> Result<(), String> {
        if self.from == self.to {
            return Ok(());
        }
        if *components == self.from {
            *components = self.to.clone();
            return Ok(());
        }
        // Removing a component renumbers the parents of others, so it is
        // only done to the list it was planned against.
        if self.changes_slots() {
            return Err(CHANGED_SINCE.to_string());
        }
        let mut next = components.clone();
        for (from, to) in self.from.iter().zip(&self.to).filter(|(a, b)| a != b) {
            let current = next
                .iter_mut()
                .find(|c| c.slot_id == from.slot_id && c.class_name == from.class_name)
                .ok_or(CHANGED_SINCE)?;
            merge_data(&mut current.data, &from.data, &to.data)?;
        }
        *components = next;
        Ok(())
    }

    /// Apply the whole change to `prefab`. Nothing changes on `Err`.
    pub fn apply_to_prefab(&self, prefab: &mut PrefabAsset) -> Result<(), String> {
        let mut defaults = prefab.variable_defaults();
        for variable in &self.variables {
            if defaults.get(&variable.name) != variable.from.as_ref() {
                return Err(CHANGED_SINCE.to_string());
            }
            match &variable.to {
                Some(value) => defaults.insert(variable.name.clone(), value.clone()),
                None => defaults.remove(&variable.name),
            };
        }
        self.apply_to_components(&mut prefab.components)?;
        if !self.variables.is_empty() {
            prefab
                .blueprint_class
                .get_or_insert_with(BlueprintClassRef::default)
                .variable_defaults = defaults;
        }
        Ok(())
    }

    /// Apply the change to `<dir>/prefab.json`. Reads and writes the file.
    pub fn write(&self, dir: &Path) -> Result<(), String> {
        let (mut prefab, _) = PrefabAsset::load_and_repair(dir)?;
        self.apply_to_prefab(&mut prefab)?;
        prefab.save_to_dir(dir)
    }
}

fn same_slots(a: &[PrefabComponent], b: &[PrefabComponent]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.slot_id == b.slot_id)
}

/// Make every key `from` and `to` differ in hold what `to` does, where
/// `current` still holds what `from` does.
fn merge_data(current: &mut Value, from: &Value, to: &Value) -> Result<(), String> {
    let empty = Map::new();
    let from = from.as_object().unwrap_or(&empty);
    let to = to.as_object().unwrap_or(&empty);
    if !current.is_object() {
        *current = Value::Object(Map::new());
    }
    let Some(current) = current.as_object_mut() else {
        return Ok(());
    };
    let keys: BTreeSet<&String> = from.keys().chain(to.keys()).collect();
    for key in keys {
        let (before, after) = (from.get(key), to.get(key));
        if before == after {
            continue;
        }
        if current.get(key) != before {
            return Err(CHANGED_SINCE.to_string());
        }
        match after {
            Some(value) => current.insert(key.clone(), value.clone()),
            None => current.remove(key),
        };
    }
    Ok(())
}

/// What [`plan`] made.
#[derive(Clone, Debug)]
pub struct ApplyPlan {
    pub change: DefaultsChange,
    /// The variables and slots the change takes over from the instance.
    pub variables: Vec<String>,
    pub slots: BTreeMap<String, Option<Vec<String>>>,
}

impl ApplyPlan {
    /// Take what the class now holds out of `instance`'s overrides.
    pub fn strip(&self, instance: &mut ClassInstance) {
        for name in &self.variables {
            instance.variable_overrides.remove(name);
        }
        for (slot, paths) in &self.slots {
            match paths {
                None => {
                    instance.component_overrides.remove(slot);
                }
                Some(paths) => {
                    let Some(diff) = instance.component_overrides.get_mut(slot) else {
                        continue;
                    };
                    for path in paths {
                        remove_path(diff, path);
                    }
                    if diff.as_object().is_some_and(Map::is_empty) {
                        instance.component_overrides.remove(slot);
                    }
                }
            }
        }
    }

    /// Whether `instance` has its own value for something the change sets, so
    /// that it does not follow the class there.
    pub fn is_overridden_by(&self, instance: &ClassInstance) -> bool {
        self.variables
            .iter()
            .any(|name| instance.variable_overrides.contains_key(name))
            || self.slots.iter().any(|(slot, paths)| {
                let Some(diff) = instance.component_overrides.get(slot) else {
                    return false;
                };
                match paths {
                    None => true,
                    Some(paths) => paths.iter().any(|path| get_path(diff, path).is_some()),
                }
            })
    }
}

/// The change that makes `selection` of `instance`'s overrides the defaults of
/// `def`. `instance` holds the live overrides ([`crate::world::collect_overrides`])
/// and `variables` names the script variables the class has.
pub fn plan(
    def: &ClassDefinition,
    instance: &ClassInstance,
    variables: &[String],
    selection: &ApplySelection,
) -> Result<ApplyPlan, String> {
    let mut change = DefaultsChange {
        from: def.prefab.components.clone(),
        ..Default::default()
    };
    let mut taken_variables = Vec::new();
    let mut taken_slots = BTreeMap::new();

    let defaults = def.prefab.variable_defaults();
    for (name, value) in &instance.variable_overrides {
        let wanted = match selection {
            ApplySelection::All => true,
            ApplySelection::Variable(wanted) => wanted == name,
            ApplySelection::Slot { .. } => false,
        };
        // An override of a variable the class no longer has stays put.
        if !wanted || !variables.contains(name) {
            continue;
        }
        let stored = match value {
            Value::String(text) => Value::String(text.clone()),
            other => Value::String(other.to_string()),
        };
        change.variables.push(VariableChange {
            name: name.clone(),
            from: defaults.get(name).cloned(),
            to: Some(stored),
        });
        taken_variables.push(name.clone());
    }

    let template = crate::template::template(def);
    let mut prefab = def.prefab.clone();
    let mut removed = Vec::new();
    for component in &mut prefab.components {
        let slot_id = component.slot_id.clone();
        let Some(diff) = instance.component_overrides.get(&slot_id) else {
            continue;
        };
        let only_path = match selection {
            ApplySelection::All => None,
            ApplySelection::Slot {
                slot_id: wanted,
                path,
            } if *wanted == slot_id => path.clone(),
            _ => continue,
        };
        if is_removed_override(diff) {
            removed.push(slot_id.clone());
            taken_slots.insert(slot_id, None);
            continue;
        }
        let paths: Vec<String> = match only_path {
            Some(path) if get_path(diff, &path).is_some() => vec![path],
            Some(_) => continue,
            // What does not fit the class stays on the instance.
            None => crate::conflicts::fitting_paths(&template, &slot_id, diff),
        };
        if paths.is_empty() {
            continue;
        }
        let Some(slot) = template.slot(&slot_id) else {
            continue;
        };
        // The class default with just the applied values on it.
        let mut merged = slot.default_data.clone();
        for path in &paths {
            if let Some(value) = get_path(diff, path) {
                apply(&mut merged, &at_path(path, value.clone()));
            }
        }
        let layout = crate::template::layout(&component.class_name);
        for path in &paths {
            let parts: Vec<&str> = path.split('.').collect();
            // The property the path is, or is inside of.
            let property = (1..=parts.len().min(2))
                .rev()
                .find_map(|n| layout.at(&parts[..n]).map(|name| (name, &parts[..n])));
            match property {
                Some((name, at)) => {
                    if let Some(value) = get_path(&merged, &at.join(".")) {
                        layout.set_value_in(&mut component.data, name, value.clone());
                    }
                }
                None => {
                    if let Some(value) = get_path(&merged, path) {
                        if !component.data.is_object() {
                            component.data = Value::Object(Map::new());
                        }
                        apply(&mut component.data, &at_path(path, value.clone()));
                    }
                }
            }
        }
        if paths.iter().any(|path| !path.split('.').any(is_meta_key)) {
            taken_slots.insert(slot_id, Some(paths));
        }
    }
    for slot_id in removed {
        if let Some(index) = prefab.components.iter().position(|c| c.slot_id == slot_id) {
            prefab.remove_component(index);
        }
    }
    change.to = prefab.components;

    if taken_variables.is_empty() && taken_slots.is_empty() {
        return Err("There is nothing here that differs from the class".to_string());
    }
    Ok(ApplyPlan {
        change,
        variables: taken_variables,
        slots: taken_slots,
    })
}

/// `value` nested at dot `path`.
fn at_path(path: &str, value: Value) -> Value {
    path.rsplit('.').fold(value, |inner, key| {
        let mut map = Map::new();
        map.insert(key.to_string(), inner);
        Value::Object(map)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn component(slot: &str, data: Value) -> PrefabComponent {
        PrefabComponent {
            slot_id: slot.into(),
            class_name: "Unregistered".into(),
            enabled: true,
            data,
        }
    }

    fn definition(components: Vec<PrefabComponent>) -> ClassDefinition {
        let mut prefab = PrefabAsset {
            components,
            ..Default::default()
        };
        prefab.blueprint_class = Some(BlueprintClassRef {
            class_path: String::new(),
            variable_defaults: [("speed".to_string(), json!("1.0"))].into(),
        });
        ClassDefinition {
            name: "Test".into(),
            prefab,
            ..Default::default()
        }
    }

    fn instance() -> ClassInstance {
        let mut instance = ClassInstance::default();
        instance
            .variable_overrides
            .insert("speed".into(), json!(3.0));
        instance
            .component_overrides
            .insert("a".into(), json!({"x": 5, "y": 6}));
        instance
    }

    #[test]
    fn one_property_is_applied_and_taken_back() {
        let def = definition(vec![component("a", json!({"x": 1, "y": 2}))]);
        let selection = ApplySelection::Slot {
            slot_id: "a".into(),
            path: Some("x".into()),
        };
        let plan = plan(&def, &instance(), &["speed".into()], &selection).unwrap();
        let mut prefab = def.prefab.clone();
        plan.change.apply_to_prefab(&mut prefab).unwrap();
        assert_eq!(prefab.components[0].data, json!({"x": 5, "y": 2}));
        assert_eq!(prefab.variable_defaults()["speed"], json!("1.0"));

        let mut left = instance();
        plan.strip(&mut left);
        assert_eq!(left.component_overrides["a"], json!({"y": 6}));
        assert!(left.variable_overrides.contains_key("speed"));

        plan.change.reversed().apply_to_prefab(&mut prefab).unwrap();
        assert_eq!(prefab.components, def.prefab.components);
    }

    #[test]
    fn everything_is_applied_with_a_removed_component() {
        let def = definition(vec![
            component("a", json!({"x": 1, "y": 2})),
            component("b", json!({})),
        ]);
        let mut live = instance();
        live.component_overrides
            .insert("b".into(), json!({"__removed": true}));
        let plan = plan(&def, &live, &["speed".into()], &ApplySelection::All).unwrap();
        let mut prefab = def.prefab.clone();
        plan.change.apply_to_prefab(&mut prefab).unwrap();
        assert_eq!(prefab.components.len(), 1);
        assert_eq!(prefab.variable_defaults()["speed"], json!("3.0"));
        plan.strip(&mut live);
        assert!(live.component_overrides.is_empty() && live.variable_overrides.is_empty());

        plan.change.reversed().apply_to_prefab(&mut prefab).unwrap();
        assert_eq!(prefab.components, def.prefab.components);
        assert_eq!(prefab.variable_defaults()["speed"], json!("1.0"));
    }

    #[test]
    fn a_value_changed_since_is_left_alone() {
        let def = definition(vec![component("a", json!({"x": 1, "y": 2}))]);
        let plan = plan(&def, &instance(), &[], &ApplySelection::All).unwrap();
        // Another property changed since: the change still applies.
        let mut components = vec![component("a", json!({"x": 1, "y": 2, "z": 3}))];
        plan.change.apply_to_components(&mut components).unwrap();
        assert_eq!(components[0].data, json!({"x": 5, "y": 6, "z": 3}));
        // One of the same ones: nothing does.
        let mut components = vec![component("a", json!({"x": 9, "y": 2}))];
        assert!(plan.change.apply_to_components(&mut components).is_err());
        assert_eq!(components[0].data, json!({"x": 9, "y": 2}));
    }

    #[test]
    fn nothing_overridden_is_refused() {
        let def = definition(vec![component("a", json!({}))]);
        let empty = ClassInstance::default();
        assert!(plan(&def, &empty, &[], &ApplySelection::All).is_err());
    }
}
