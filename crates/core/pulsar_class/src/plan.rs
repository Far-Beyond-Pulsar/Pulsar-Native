//! Which prefab component goes where when a class is instantiated.
//!
//! SceneDB keeps one component per type per entity, so:
//!
//! - the first copy of each component type goes on the instance root;
//! - a second copy of a type already on the root, or a component that
//!   carries its own transform (`__transform` in its data), goes on its own
//!   child object. A child whose prefab parent (`__parent_index`) is also a
//!   child is nested under it.
//!
//! Every planned component carries its slot id, recorded as typed
//! provenance on the component instance it becomes. The editor needs it to
//! save per-slot overrides; placement resolves it into handles
//! ([`crate::world::ClassPlacement`]). Values come from the class's
//! [`crate::template::ClassTemplate`], not from here.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::component::ClassInstance;
use crate::overrides::split_meta;
use crate::registry::ClassDefinition;
use crate::{NAME_KEY, PARENT_INDEX_KEY, REMOVED_KEY, SAME_OBJECT_KEY, TRANSFORM_KEY};

/// A component's local transform relative to the instance root.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocalTransform {
    #[serde(default)]
    pub position: [f64; 3],
    /// Euler degrees, the editor's convention.
    #[serde(default)]
    pub rotation: [f32; 3],
    #[serde(default = "one")]
    pub scale: [f32; 3],
}

fn one() -> [f32; 3] {
    [1.0; 3]
}

impl Default for LocalTransform {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        }
    }
}

impl LocalTransform {
    pub fn from_value(value: &Value) -> Self {
        serde_json::from_value(value.clone()).unwrap_or_default()
    }

    pub fn to_value(self) -> Value {
        json!({ "position": self.position, "rotation": self.rotation, "scale": self.scale })
    }
}

/// One component to create: the slot's class default (from the class's
/// [`crate::template::ClassTemplate`]) with `overrides` applied.
#[derive(Clone, Debug, PartialEq)]
pub struct PlannedComponent {
    pub slot_id: String,
    pub class_name: String,
    pub enabled: bool,
    /// The instance's override diff for this slot, if any.
    pub overrides: Option<Value>,
}

/// A component placed on its own child object.
#[derive(Clone, Debug, PartialEq)]
pub struct PlannedChild {
    pub component: PlannedComponent,
    /// The other components on the same object ([`SAME_OBJECT_KEY`]).
    pub with: Vec<PlannedComponent>,
    /// The object's name; the component's class name when `None`.
    pub name: Option<String>,
    /// Slot of the child this one nests under; `None` = the root.
    pub parent_slot: Option<String>,
    pub local: LocalTransform,
}

impl PlannedChild {
    /// Every component of the object, the one its id is made from first.
    pub fn components(&self) -> impl Iterator<Item = &PlannedComponent> {
        std::iter::once(&self.component).chain(&self.with)
    }
}

/// The instantiation of one class instance.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InstancePlan {
    pub root: Vec<PlannedComponent>,
    pub children: Vec<PlannedChild>,
    /// Slots the instance removed (override `{"__removed": true}`).
    pub removed: Vec<String>,
}

impl InstancePlan {
    /// Default data of every slot (without the instance's overrides), as
    /// the override diff compares against.
    pub fn slot_ids(&self) -> impl Iterator<Item = &str> {
        self.root.iter().map(|c| c.slot_id.as_str()).chain(
            self.children
                .iter()
                .flat_map(PlannedChild::components)
                .map(|c| c.slot_id.as_str()),
        )
    }

    pub fn component(&self, slot_id: &str) -> Option<&PlannedComponent> {
        self.root.iter().find(|c| c.slot_id == slot_id).or_else(|| {
            self.children
                .iter()
                .flat_map(PlannedChild::components)
                .find(|c| c.slot_id == slot_id)
        })
    }
}

/// Whether a slot override marks the slot as removed.
pub fn is_removed_override(value: &Value) -> bool {
    value.get(REMOVED_KEY).and_then(Value::as_bool) == Some(true)
}

/// Slot defaults of `def` (no overrides applied), normalized, without
/// metadata: the cached template's, what override diffs are taken against.
pub fn slot_default(def: &ClassDefinition, slot_id: &str) -> Option<Value> {
    crate::template::template(def)
        .slot(slot_id)
        .map(|slot| slot.default_data.clone())
}

/// Rewrite `instance`'s override keys that name a replaced slot id to the
/// slot's current UUID (`def.slot_aliases`). A key that is neither a
/// current slot nor a known alias is kept (the slot may come back) and
/// reported. An override of a property its class has renamed or removed is
/// rewritten too. Returns whether anything was rewritten.
pub fn migrate_slot_keys(def: &ClassDefinition, instance: &mut ClassInstance) -> bool {
    let current: HashSet<&str> = def
        .prefab
        .components
        .iter()
        .map(|c| c.slot_id.as_str())
        .collect();
    let stale: Vec<String> = instance
        .component_overrides
        .keys()
        .filter(|key| !current.contains(key.as_str()))
        .cloned()
        .collect();
    let mut rewritten = false;
    for old in stale {
        let target = def
            .slot_aliases
            .get(&old)
            .filter(|new| current.contains(new.as_str()));
        match target {
            // Never overwrite an override already stored under the new id.
            Some(new) if !instance.component_overrides.contains_key(new) => {
                if let Some(value) = instance.component_overrides.remove(&old) {
                    instance.component_overrides.insert(new.clone(), value);
                    rewritten = true;
                }
            }
            _ => tracing::warn!(
                class = %def.name,
                slot = %old,
                "Instance override names a slot this class does not have; kept as-is"
            ),
        }
    }
    // Overrides name properties: take the class's renames and removals.
    for component in &def.prefab.components {
        let Some(class) = pulsar_world_registry::world_component(&component.class_name) else {
            continue;
        };
        if let Some(patch) = instance.component_overrides.get_mut(&component.slot_id) {
            rewritten |= class.schema.rename_fields(patch);
        }
    }
    rewritten
}

/// Plan the components of `instance` from the current class definition.
pub fn plan_instance(def: &ClassDefinition, instance: &ClassInstance) -> InstancePlan {
    let mut plan = InstancePlan::default();
    let mut root_classes: HashSet<String> = HashSet::new();
    // Slot of the child entity each prefab index became, if it did.
    let mut child_slot_of_index: Vec<Option<String>> =
        Vec::with_capacity(def.prefab.components.len());
    // Slot named by `SAME_OBJECT_KEY` → the child that stands for it.
    let mut shared: HashMap<String, usize> = HashMap::new();

    for component in &def.prefab.components {
        let slot_id = component.slot_id.clone();
        let override_value = instance.component_overrides.get(&slot_id);
        if override_value.is_some_and(is_removed_override) {
            plan.removed.push(slot_id);
            child_slot_of_index.push(None);
            continue;
        }

        let (meta, _) = split_meta(&component.data);
        let same_object = meta.get(SAME_OBJECT_KEY).and_then(Value::as_str);
        if let Some(&host) = same_object.and_then(|slot| shared.get(slot)) {
            let child = &mut plan.children[host];
            child.with.push(PlannedComponent {
                slot_id: slot_id.clone(),
                class_name: component.class_name.clone(),
                enabled: component.enabled,
                overrides: override_value.cloned(),
            });
            child_slot_of_index.push(Some(child.component.slot_id.clone()));
            continue;
        }

        let transform = meta
            .get(TRANSFORM_KEY)
            .map(LocalTransform::from_value)
            .or_else(|| {
                override_value
                    .and_then(|o| o.get(TRANSFORM_KEY))
                    .map(LocalTransform::from_value)
            });
        let parent_index = meta
            .get(PARENT_INDEX_KEY)
            .and_then(Value::as_u64)
            .map(|p| p as usize);
        let parent_child_slot = parent_index
            .and_then(|p| child_slot_of_index.get(p).cloned())
            .flatten();

        let is_child = transform.is_some()
            || parent_child_slot.is_some()
            || root_classes.contains(&component.class_name);

        let overrides = override_value.cloned();
        if is_child {
            let local = transform.unwrap_or_default();
            // A component whose host the instance removed hosts the others.
            let host = same_object.unwrap_or(&slot_id);
            shared.insert(host.to_string(), plan.children.len());
            plan.children.push(PlannedChild {
                component: PlannedComponent {
                    slot_id: slot_id.clone(),
                    class_name: component.class_name.clone(),
                    enabled: component.enabled,
                    overrides,
                },
                with: Vec::new(),
                name: meta
                    .get(NAME_KEY)
                    .and_then(Value::as_str)
                    .map(str::to_string),
                parent_slot: parent_child_slot,
                local,
            });
            child_slot_of_index.push(Some(slot_id));
        } else {
            root_classes.insert(component.class_name.clone());
            plan.root.push(PlannedComponent {
                slot_id,
                class_name: component.class_name.clone(),
                enabled: component.enabled,
                overrides,
            });
            child_slot_of_index.push(None);
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefab::{PrefabAsset, PrefabComponent};

    /// Slot ids are UUIDs in real prefabs; readable ones keep these tests
    /// legible (planning never inspects the id's shape).
    fn comp(slot: &str, class: &str, data: Value) -> PrefabComponent {
        PrefabComponent {
            slot_id: slot.into(),
            class_name: class.into(),
            enabled: true,
            data,
        }
    }

    fn def(components: Vec<PrefabComponent>) -> ClassDefinition {
        let prefab = PrefabAsset {
            components,
            ..Default::default()
        };
        ClassDefinition {
            name: "Test".into(),
            prefab,
            ..Default::default()
        }
    }

    #[test]
    fn duplicates_and_transformed_components_become_children() {
        let def = def(vec![
            comp("A_0", "A", json!({"v": 1})),
            comp("B_0", "B", json!({"v": 2})),
            comp("A_1", "A", json!({"v": 3})),
            comp(
                "C_0",
                "C",
                json!({"v": 4, "__transform": {"position": [1.0, 0.0, 0.0]}}),
            ),
            comp("D_0", "D", json!({"v": 5, "__parent_index": 3})),
        ]);
        let plan = plan_instance(&def, &ClassInstance::default());
        let root: Vec<_> = plan.root.iter().map(|c| c.slot_id.as_str()).collect();
        assert_eq!(root, ["A_0", "B_0"]);
        let children: Vec<_> = plan
            .children
            .iter()
            .map(|c| (c.component.slot_id.as_str(), c.parent_slot.as_deref()))
            .collect();
        assert_eq!(
            children,
            [("A_1", None), ("C_0", None), ("D_0", Some("C_0"))]
        );
        assert_eq!(plan.children[1].local.position, [1.0, 0.0, 0.0]);
    }

    #[test]
    fn overrides_apply_and_removed_slots_are_skipped() {
        let def = def(vec![
            comp("A_0", "A", json!({"v": 1, "w": 2})),
            comp("B_0", "B", json!({"v": 2})),
        ]);
        let mut instance = ClassInstance::default();
        instance
            .component_overrides
            .insert("A_0".into(), json!({"w": 9}));
        instance
            .component_overrides
            .insert("B_0".into(), json!({"__removed": true}));
        let plan = plan_instance(&def, &instance);
        assert_eq!(plan.root.len(), 1);
        assert_eq!(plan.root[0].overrides, Some(json!({"w": 9})));
        // The template applies it to the slot default.
        match crate::template::ClassTemplate::build(def.clone())
            .slot_value("A_0", plan.root[0].overrides.as_ref())
        {
            Some(pulsar_world_registry::InstanceValue::Unresolved(unresolved)) => {
                assert_eq!(unresolved.data, json!({"v": 1, "w": 9}))
            }
            _ => panic!("`A` is not registered: an unresolved payload"),
        }
        assert_eq!(plan.removed, ["B_0"]);
    }

    #[test]
    fn overrides_under_replaced_ids_move_to_the_new_slot() {
        let mut def = def(vec![comp("uuid-a", "A", json!({"v": 1}))]);
        def.slot_aliases.insert("A_0".into(), "uuid-a".into());
        let mut instance = ClassInstance::default();
        instance
            .component_overrides
            .insert("A_0".into(), json!({"v": 5}));
        instance
            .component_overrides
            .insert("Gone_9".into(), json!({"v": 7}));

        assert!(migrate_slot_keys(&def, &mut instance));
        assert_eq!(instance.component_overrides["uuid-a"], json!({"v": 5}));
        assert!(!instance.component_overrides.contains_key("A_0"));
        // Unknown keys are kept, not dropped.
        assert_eq!(instance.component_overrides["Gone_9"], json!({"v": 7}));
        // And the override now applies.
        assert_eq!(
            plan_instance(&def, &instance).root[0].overrides,
            Some(json!({"v": 5}))
        );
        // Idempotent.
        assert!(!migrate_slot_keys(&def, &mut instance));
    }

    #[test]
    fn an_override_already_under_the_new_id_wins() {
        let mut def = def(vec![comp("uuid-a", "A", json!({"v": 1}))]);
        def.slot_aliases.insert("A_0".into(), "uuid-a".into());
        let mut instance = ClassInstance::default();
        instance
            .component_overrides
            .insert("A_0".into(), json!({"v": 5}));
        instance
            .component_overrides
            .insert("uuid-a".into(), json!({"v": 6}));
        assert!(!migrate_slot_keys(&def, &mut instance));
        assert_eq!(instance.component_overrides["uuid-a"], json!({"v": 6}));
    }
}
