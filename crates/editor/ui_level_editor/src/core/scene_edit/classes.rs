//! Placed class instances in the editor.
//!
//! A placed class is a root object with a `ClassInstance` component, the
//! class's prefab components, and generated child objects for components
//! that need their own entity (see `pulsar_class::plan`). This module wraps
//! `pulsar_class::world` with the editor's object ids and provides the data
//! side of the details panel: which values an instance overrides, and
//! reverting them to the class default.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use engine_backend::scene::{SceneWorldExt, SpawnObject, TransformValue};
use pulsar_class::world as class_world;
use pulsar_class::{
    ClassDefinition, ClassInstance, ClassRegistry, ClassTemplate, ClassVariables, Misfit,
    OverridePlace,
};
use pulsar_scenedb::{Entity, World};
use serde_json::Value;

use super::{ObjectId, ObjectType, Transform};

// The registries live in the engine, which rebuilds instances on class
// updates in every world (SceneDB#84).
use engine_backend::scene::classes::{class_roots, rebuild_class_instance_from};
pub use engine_backend::scene::classes::{
    project_class_registry as project_registry, registry_for_class_dir, set_fallback_project_root,
};

/// The registry to resolve a legacy `script_asset` path with: the classes
/// next to it when that directory exists here, else the current project's.
pub fn registry_for_script_asset(script_asset: &str) -> ClassRegistry {
    let path = Path::new(script_asset.trim().trim_end_matches(['/', '\\']));
    if engine_fs::virtual_fs::is_dir(path) {
        let registry = registry_for_class_dir(path);
        if registry.resolve_script_asset(script_asset).is_some() {
            return registry;
        }
    }
    project_registry()
}

fn entity(world: &World, id: &str) -> Option<Entity> {
    world.entity_for(id)
}

fn id_of(world: &World, entity: Entity) -> Option<ObjectId> {
    world.stable_id_of(entity).map(str::to_string)
}

/// The ids of `root` and its generated children.
fn instance_object_ids(world: &World, root: Entity) -> Vec<ObjectId> {
    std::iter::once(root)
        .chain(class_world::generated_children(world, root))
        .filter_map(|e| id_of(world, e))
        .collect()
}

// ── Placement ──────────────────────────────────────────────────────────────

/// Place a new instance of `def`. Returns the root id followed by the ids of
/// its generated children, or `None` when the root could not be spawned.
pub fn instantiate_class(
    world: &mut World,
    def: &ClassDefinition,
    instance: ClassInstance,
    name: Option<String>,
    transform: &Transform,
    parent: Option<&str>,
) -> Option<Vec<ObjectId>> {
    instantiate_template(
        world,
        &pulsar_class::template(def),
        instance,
        name,
        transform,
        parent,
    )
}

/// [`instantiate_class`] from an already built template, which reads no file.
pub fn instantiate_template(
    world: &mut World,
    template: &Arc<ClassTemplate>,
    instance: ClassInstance,
    name: Option<String>,
    transform: &Transform,
    parent: Option<&str>,
) -> Option<Vec<ObjectId>> {
    profiling::profile_scope!("scene_edit::instantiate_class");
    let def = &template.def;
    let parent_entity = match parent {
        Some(parent_id) => Some(entity(world, parent_id)?),
        None => None,
    };
    let transform = match super::objects::validate_transform(transform) {
        Ok(transform) => transform,
        Err(reason) => {
            tracing::error!(class = %def.name, "Could not place class: {reason}");
            return None;
        }
    };
    let spawn = SpawnObject {
        stable_id: None,
        name: name.unwrap_or_else(|| def.name.clone()),
        parent: parent_entity,
        transform: TransformValue::from(&transform),
        visibility: Default::default(),
        object_type: ObjectType::Blueprint,
    };
    let root = match class_world::instantiate_template(world, template, instance, spawn) {
        Ok(placement) => placement.root(),
        Err(error) => {
            tracing::error!(class = %def.name, "Could not place class: {error}");
            return None;
        }
    };
    Some(instance_object_ids(world, root))
}

/// Place an instance of the class in `class_dir` (a content-browser or
/// viewport drop).
pub fn instantiate_class_dir(
    world: &mut World,
    class_dir: &Path,
    transform: &Transform,
    parent: Option<&str>,
) -> Result<Vec<ObjectId>, String> {
    let def = class_dir_definition(class_dir)?;
    instantiate_class(
        world,
        &def,
        ClassInstance::default(),
        None,
        transform,
        parent,
    )
    .ok_or_else(|| "Could not place the class".to_string())
}

fn class_dir_definition(class_dir: &Path) -> Result<ClassDefinition, String> {
    let registry = registry_for_class_dir(class_dir);
    registry
        .resolve_script_asset(&class_dir.display().to_string())
        .ok_or_else(|| format!("Not a class directory: {}", class_dir.display()))?
        .load_definition()
}

/// Read the class in `class_dir` to place it later
/// ([`instantiate_template`]). Scans the project and reads the class's files:
/// call it off the UI thread.
pub fn read_class_dir(class_dir: &Path) -> Result<HeldClass, String> {
    // Counted before reading: a change made meanwhile retires what was read.
    let as_of = class_changes();
    if !pulsar_class::registry::is_class_dir(class_dir) {
        return Err(format!("Not a class directory: {}", class_dir.display()));
    }
    let def = class_dir_definition(class_dir)?;
    Ok(HeldClass::new(pulsar_class::template(&def), as_of))
}

/// Duplicate the class instance at `id`: a fresh instance of the same class
/// with the source's current overrides, at the source's transform and
/// parent, plus copies of any components the user added to the root.
/// Returns the new root id, or `None` when the class cannot be resolved (the
/// caller then falls back to a plain copy, which still keeps the class link).
pub fn duplicate_instance(world: &mut World, id: &str) -> Option<ObjectId> {
    // From the definition the source was built from; the project is only
    // scanned for a source that was never built.
    let built = entity(world, id).and_then(|root| built_template(world, root));
    match built {
        Some(template) => {
            let instance = folded_built_instance(world, id)?;
            duplicate_from(world, id, &template, instance)
        }
        None => duplicate_instance_with(world, id, &project_registry()),
    }
}

/// [`duplicate_instance`] with an explicit class registry.
pub fn duplicate_instance_with(
    world: &mut World,
    id: &str,
    registry: &ClassRegistry,
) -> Option<ObjectId> {
    let instance = current_overrides(world, id, registry)?;
    let def = registry.definition_for(&instance)?;
    duplicate_from(world, id, &pulsar_class::template(&def), instance)
}

fn duplicate_from(
    world: &mut World,
    id: &str,
    template: &Arc<ClassTemplate>,
    instance: ClassInstance,
) -> Option<ObjectId> {
    let source = super::objects::get_object(world, id)?;
    let source_root = entity(world, id)?;
    let ids = instantiate_template(
        world,
        template,
        instance,
        Some(format!("{} (Copy)", source.name)),
        &source.transform,
        source.parent.as_deref(),
    )?;
    let root_id = ids.first()?.clone();
    // The components the user added to the source (not built from the
    // class): copies of their values.
    let root = entity(world, &root_id)?;
    let added = |world: &World, instance: Entity| {
        engine_backend::scene::attachments::meta(world, instance).is_some_and(|meta| {
            meta.class_name != pulsar_class::CLASS_INSTANCE && meta.class_slot.is_none()
        })
    };
    if let Err(error) =
        pulsar_world_registry::duplicate_instances(world, source_root, root, added, false)
    {
        tracing::error!("Could not copy the added components of '{id}': {error}");
    }
    Some(root_id)
}

/// Rebuild the instance at `root_id` from the current class definition,
/// keeping its overrides: generated children are removed and recreated.
/// Returns the ids touched, or `None` when the class cannot be resolved.
pub fn rebuild_instance(
    world: &mut World,
    root_id: &str,
    registry: &ClassRegistry,
) -> Option<Vec<ObjectId>> {
    let root = entity(world, root_id)?;
    let rebuilt = engine_backend::scene::classes::rebuild_class_instance(world, root, registry)?;
    Some(
        rebuilt
            .into_iter()
            .filter_map(|e| id_of(world, e))
            .collect(),
    )
}

/// Rebuild every class instance in the world (after a level load). Returns
/// the ids of instances whose class could not be found; they keep their
/// `ClassInstance` data untouched.
pub fn rebuild_all_instances(world: &mut World, registry: &ClassRegistry) -> Vec<ObjectId> {
    let roots: Vec<ObjectId> = world
        .query::<&engine_backend::scene::StableId>()
        .map(|(e, id)| (e, id.0.clone()))
        .filter(|(e, _)| class_world::is_class_root(world, *e))
        .map(|(_, id)| id)
        .collect();
    let mut unresolved = Vec::new();
    for id in roots {
        if rebuild_instance(world, &id, registry).is_none() {
            tracing::warn!(object = %id, "Placed class not found in this project; kept unresolved");
            unresolved.push(id);
        }
    }
    unresolved
}

/// Whether `id` is a generated child of a class instance (it is rebuilt from
/// the class and not saved on its own).
pub fn is_generated_child(world: &World, id: &str) -> bool {
    entity(world, id).is_some_and(|e| class_world::is_generated_child(world, e))
}

/// Whether `id` is a class instance root.
pub fn is_class_root(world: &World, id: &str) -> bool {
    entity(world, id).is_some_and(|e| class_world::is_class_root(world, e))
}

/// The `ClassInstance` of `id`, if it is a class root.
pub fn class_instance(world: &World, id: &str) -> Option<ClassInstance> {
    class_world::class_instance_of(world, entity(world, id)?)
}

/// Re-place the generated children of `root_id` after its transform
/// changed. Returns the ids moved.
pub fn relayout_children(world: &World, root_id: &str) -> Vec<ObjectId> {
    let Some(root) = entity(world, root_id) else {
        return Vec::new();
    };
    if !class_world::is_class_root(world, root) {
        return Vec::new();
    }
    class_world::relayout_generated_children(world, root)
        .into_iter()
        .filter_map(|e| id_of(world, e))
        .collect()
}

/// The instance's `ClassInstance` with overrides recomputed from its live
/// components (what saving writes). `None` when `id` is not a class root or
/// its class cannot be resolved.
pub fn current_overrides(
    world: &World,
    id: &str,
    registry: &ClassRegistry,
) -> Option<ClassInstance> {
    let root = entity(world, id)?;
    let instance = class_world::class_instance_of(world, root)?;
    let def = registry.definition_for(&instance)?;
    Some(class_world::collect_overrides(world, root, &def))
}

// ── Details panel data ─────────────────────────────────────────────────────

/// One script variable of a placed class.
#[derive(Clone, Debug, PartialEq)]
pub struct ClassVariableView {
    pub name: String,
    /// How the details panel edits it.
    pub kind: pulsar_class::VariableKind,
    pub default: Value,
    /// The instance value (the override, or the default).
    pub value: Value,
    pub overridden: bool,
}

/// One overridden property of a prefab slot.
#[derive(Clone, Debug, PartialEq)]
pub struct OverriddenProperty {
    /// Dot-separated path into the component data (`intensity.intensity`).
    pub path: String,
    pub default: Value,
    pub value: Value,
}

/// One prefab component slot of a placed class.
#[derive(Clone, Debug, PartialEq)]
pub struct ClassSlotView {
    pub slot_id: String,
    pub class_name: String,
    /// Object holding the component (the root or a generated child);
    /// `None` when the instance removed the slot.
    pub object_id: Option<ObjectId>,
    pub removed: bool,
    pub overridden: Vec<OverriddenProperty>,
}

/// An override that does not fit the class, with what could take it.
#[derive(Clone, Debug, PartialEq)]
pub struct ConflictView {
    pub place: OverridePlace,
    pub misfit: Misfit,
    pub value: Value,
    /// The component's class, for an override of one property.
    pub class_name: Option<String>,
    /// Where it could go: a variable or slot id, and how it is called.
    pub targets: Vec<(String, String)>,
}

/// What the details panel shows for a class instance.
#[derive(Clone, Debug, PartialEq)]
pub struct ClassInstanceView {
    pub class_name: String,
    pub class_id: String,
    /// `false` when the class is missing from the project.
    pub resolved: bool,
    pub variables: Vec<ClassVariableView>,
    pub slots: Vec<ClassSlotView>,
    /// The overrides that are not used, because they do not fit the class.
    pub conflicts: Vec<ConflictView>,
}

// The instance's own definition: what it was last built from, held by the
// world and kept current by `apply_class_asset_update`. Reading it asks the
// disk nothing, which looking the class up in the project registry does (a
// scan of every class folder, then the class's files).

/// The definition the class root at `id` was built from. `None` when `id` is
/// not a class root or its class was never resolved.
pub fn built_definition_of<'a>(world: &'a World, id: &str) -> Option<&'a ClassDefinition> {
    let root = entity(world, id)?;
    class_world::class_instance_of(world, root)?;
    class_world::built_definition(world, root)
}

/// [`class_instance_view`] from the definition the instance was built from and
/// the class's `variables` (`ClassDefinition::class_variables`, which reads the
/// compiled module: the caller reads it off the UI thread). `None` when `id`
/// has no built definition.
pub fn built_instance_view(
    world: &World,
    id: &str,
    variables: &ClassVariables,
) -> Option<ClassInstanceView> {
    let def = built_definition_of(world, id)?;
    Some(view_of(world, entity(world, id)?, def, variables))
}

/// Build the details-panel view of the instance at `id`.
pub fn class_instance_view(
    world: &World,
    id: &str,
    registry: &ClassRegistry,
) -> Option<ClassInstanceView> {
    let root = entity(world, id)?;
    let stored = class_world::class_instance_of(world, root)?;
    let found = registry
        .definition_for(&stored)
        .map(|def| (def.class_variables(), def));
    class_instance_view_of(world, id, found.as_ref().map(|(vars, def)| (def, vars)))
}

/// [`class_instance_view`] from a definition and variables already read:
/// `None` for a class that is not in the project. Reads no file.
pub fn class_instance_view_of(
    world: &World,
    id: &str,
    found: Option<(&ClassDefinition, &ClassVariables)>,
) -> Option<ClassInstanceView> {
    let root = entity(world, id)?;
    let stored = class_world::class_instance_of(world, root)?;
    let Some((def, class_variables)) = found else {
        return Some(ClassInstanceView {
            class_name: stored.class_name.clone(),
            class_id: stored.class.to_string(),
            resolved: false,
            variables: stored
                .variable_overrides
                .iter()
                .map(|(name, value)| ClassVariableView {
                    name: name.clone(),
                    kind: pulsar_class::VariableKind::Other("unresolved".into()),
                    default: Value::Null,
                    value: value.clone(),
                    overridden: true,
                })
                .collect(),
            slots: Vec::new(),
            conflicts: Vec::new(),
        });
    };
    Some(view_of(world, root, def, class_variables))
}

fn view_of(
    world: &World,
    root: Entity,
    def: &ClassDefinition,
    class_variables: &ClassVariables,
) -> ClassInstanceView {
    let current = class_world::collect_overrides(world, root, def);
    let slots_at = class_world::slot_map(world, root);
    let conflicts = conflicts_of(def, &current, class_variables);
    let is_conflict = |place: &OverridePlace| conflicts.iter().any(|it| &it.place == place);

    let mut variables: Vec<ClassVariableView> = class_variables
        .list
        .iter()
        .cloned()
        .map(|var| {
            let over = current
                .variable_overrides
                .get(&var.name)
                .map(|v| var.kind.coerce(Some(v)));
            ClassVariableView {
                value: over.clone().unwrap_or_else(|| var.default.clone()),
                overridden: over.is_some(),
                name: var.name,
                kind: var.kind,
                default: var.default,
            }
        })
        .collect();
    for (name, value) in &current.variable_overrides {
        if !variables.iter().any(|v| &v.name == name)
            && !is_conflict(&OverridePlace::Variable(name.clone()))
        {
            // The class may have no such variable; it is not compiled, so
            // nobody knows.
            variables.push(ClassVariableView {
                name: name.clone(),
                kind: pulsar_class::VariableKind::Other("removed".into()),
                default: Value::Null,
                value: value.clone(),
                overridden: true,
            });
        }
    }

    let slots = def
        .prefab
        .components
        .iter()
        .map(|component| {
            let slot = &component.slot_id;
            let removed = class_world::slot_removed(&current, slot);
            let default = pulsar_class::construction::baseline(world, root, slot)
                .cloned()
                .or_else(|| pulsar_class::plan::slot_default(def, slot))
                .unwrap_or(Value::Null);
            let overridden = match current.component_overrides.get(slot) {
                Some(diff) if !removed => pulsar_class::overrides::leaf_paths(diff)
                    .into_iter()
                    .filter(|(path, _)| {
                        !is_conflict(&OverridePlace::Slot {
                            slot_id: slot.clone(),
                            path: Some(path.clone()),
                        })
                    })
                    .map(|(path, value)| OverriddenProperty {
                        default: pulsar_class::overrides::get_path(&default, &path)
                            .cloned()
                            .unwrap_or(Value::Null),
                        path,
                        value,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            ClassSlotView {
                slot_id: slot.clone(),
                class_name: component.class_name.clone(),
                object_id: slots_at.get(slot).and_then(|loc| id_of(world, loc.entity)),
                removed,
                overridden,
            }
        })
        .collect();

    ClassInstanceView {
        class_name: def.name.clone(),
        class_id: def.id.to_string(),
        resolved: true,
        variables,
        slots,
        conflicts,
    }
}

fn conflicts_of(
    def: &ClassDefinition,
    current: &ClassInstance,
    variables: &ClassVariables,
) -> Vec<ConflictView> {
    let components = || def.prefab.components.iter();
    let template = pulsar_class::template(def);
    let label = |slot_id: &String| {
        let component = components().find(|it| &it.slot_id == slot_id)?;
        let name = component.data.get(pulsar_class::NAME_KEY);
        Some(match name.and_then(Value::as_str) {
            Some(name) => format!("{} ({name})", component.class_name),
            None => component.class_name.clone(),
        })
    };
    pulsar_class::conflicts(&template, current, variables)
        .into_iter()
        .map(|conflict| {
            let of_slot = match &conflict.place {
                OverridePlace::Slot { slot_id, .. } => Some(slot_id),
                OverridePlace::Variable(_) => None,
            };
            let targets = conflict.targets.into_iter().map(|target| {
                let shown = of_slot.and_then(|_| label(&target));
                let shown = shown.unwrap_or_else(|| target.clone());
                (target, shown)
            });
            ConflictView {
                class_name: of_slot
                    .and_then(|slot| template.slot(slot))
                    .map(|slot| slot.class_name.clone()),
                targets: targets.collect(),
                misfit: conflict.misfit,
                value: conflict.value,
                place: conflict.place,
            }
        })
        .collect()
}

/// Set a script variable on the instance at `id` (stored as an override
/// only when it differs from the class default). Returns whether `id` is a
/// class instance.
pub fn set_variable(
    world: &mut World,
    id: &str,
    name: &str,
    value: Value,
    registry: &ClassRegistry,
) -> bool {
    let Some(root) = entity(world, id) else {
        return false;
    };
    let Some(stored) = class_world::class_instance_of(world, root) else {
        return false;
    };
    let def = registry.definition_for(&stored);
    let mut instance = match &def {
        // Building it again starts from the overrides: keep unsaved edits.
        Some(def) => class_world::collect_overrides(world, root, def),
        None => stored,
    };
    instance.variable_overrides.insert(name.to_string(), value);
    if let Some(def) = &def {
        instance.variable_overrides = pulsar_class::overrides::prune_variable_overrides(
            &def.prefab.variable_defaults(),
            &instance.variable_overrides,
        );
    }
    class_world::store_class_instance(world, root, &instance);
    if def.is_some_and(|def| pulsar_class::construction::is_constructed(&def)) {
        rebuild_instance(world, id, registry);
    }
    true
}

/// [`set_variable`] against the definition the instance was built from. `None`,
/// with nothing changed, when it has none: use [`set_variable`] then.
pub fn set_variable_built(world: &mut World, id: &str, name: &str, value: Value) -> Option<bool> {
    let root = entity(world, id)?;
    let mut instance = class_world::class_instance_of(world, root)?;
    let defaults = class_world::built_definition(world, root)?
        .prefab
        .variable_defaults();
    instance.variable_overrides.insert(name.to_string(), value);
    instance.variable_overrides =
        pulsar_class::overrides::prune_variable_overrides(&defaults, &instance.variable_overrides);
    class_world::store_class_instance(world, root, &instance);
    Some(true)
}

/// Revert a script variable of the instance at `id` to the class default.
pub fn revert_variable(world: &mut World, id: &str, name: &str, registry: &ClassRegistry) -> bool {
    let Some(root) = entity(world, id) else {
        return false;
    };
    let Some(stored) = class_world::class_instance_of(world, root) else {
        return false;
    };
    if !stored.variable_overrides.contains_key(name) {
        return false;
    }
    let def = registry.definition_for(&stored);
    let mut instance = match &def {
        Some(def) => class_world::collect_overrides(world, root, def),
        None => stored,
    };
    instance.variable_overrides.remove(name);
    class_world::store_class_instance(world, root, &instance);
    if def.is_some_and(|def| pulsar_class::construction::is_constructed(&def)) {
        rebuild_instance(world, id, registry);
    }
    true
}

/// Revert one property (dot path) of a slot's component to the class
/// default, or the whole slot when `path` is `None` (which also restores a
/// removed slot). Returns whether anything changed.
pub fn revert_slot(
    world: &mut World,
    id: &str,
    slot_id: &str,
    path: Option<&str>,
    registry: &ClassRegistry,
) -> bool {
    let template = entity(world, id)
        .and_then(|root| class_world::class_instance_of(world, root))
        .and_then(|stored| registry.definition_for(&stored))
        .map(|def| pulsar_class::template(&def));
    match template {
        Some(template) => revert_slot_in(world, id, slot_id, path, &template),
        None => false,
    }
}

/// [`revert_slot`] against the definition the instance was built from. `None`,
/// with nothing changed, when it has none: use [`revert_slot`] then.
pub fn revert_slot_built(
    world: &mut World,
    id: &str,
    slot_id: &str,
    path: Option<&str>,
) -> Option<bool> {
    let template = built_template(world, entity(world, id)?)?;
    Some(revert_slot_in(world, id, slot_id, path, &template))
}

fn revert_slot_in(
    world: &mut World,
    id: &str,
    slot_id: &str,
    path: Option<&str>,
    template: &Arc<ClassTemplate>,
) -> bool {
    let Some(root) = entity(world, id) else {
        return false;
    };
    if class_world::class_instance_of(world, root).is_none() {
        return false;
    }
    let def = &template.def;
    // Start from the live overrides so unsaved edits are not lost.
    let mut instance = class_world::collect_overrides(world, root, def);
    let changed = match (path, instance.component_overrides.get_mut(slot_id)) {
        (_, None) => false,
        (None, Some(_)) => instance.component_overrides.remove(slot_id).is_some(),
        (Some(path), Some(diff)) => {
            let removed = pulsar_class::overrides::remove_path(diff, path);
            if diff.as_object().is_some_and(|m| m.is_empty()) {
                instance.component_overrides.remove(slot_id);
            }
            removed
        }
    };
    if !changed {
        return false;
    }
    class_world::store_class_instance(world, root, &instance);
    rebuild_class_instance_from(world, root, template).is_some()
}

/// Give the override at `place` of the instance at `id`, which does not fit
/// its class, to `target` ([`pulsar_class::move_override`]). Returns whether it
/// moved. Reads no file.
pub fn move_override(world: &mut World, id: &str, place: &OverridePlace, target: &str) -> bool {
    let Some(root) = entity(world, id) else {
        return false;
    };
    let Some(template) = built_template(world, root) else {
        return false;
    };
    let mut instance = class_world::collect_overrides(world, root, &template.def);
    if !pulsar_class::move_override(&template, &mut instance, place, target) {
        return false;
    }
    class_world::store_class_instance(world, root, &instance);
    let of_slot = matches!(place, OverridePlace::Slot { .. });
    if of_slot || pulsar_class::construction::is_constructed(&template.def) {
        rebuild_class_instance_from(world, root, &template);
    }
    true
}

/// Revert every override of the instance at `id` (variables and prefab slots)
/// against the definition it was built from. `None`, with nothing changed,
/// when it has none; otherwise whether anything was overridden.
pub fn reset_overrides_built(world: &mut World, id: &str) -> Option<bool> {
    let root = entity(world, id)?;
    class_world::class_instance_of(world, root)?;
    let template = built_template(world, root)?;
    let mut instance = class_world::collect_overrides(world, root, &template.def);
    let variables = !instance.variable_overrides.is_empty();
    instance.variable_overrides.clear();
    let mut slots = false;
    for component in &template.def.prefab.components {
        slots |= instance
            .component_overrides
            .remove(&component.slot_id)
            .is_some();
    }
    if !(variables || slots) {
        return Some(false);
    }
    class_world::store_class_instance(world, root, &instance);
    if slots {
        rebuild_class_instance_from(world, root, &template);
    }
    Some(true)
}

// ── Definitions already in memory ───────────────────────────────────────────

/// The template the instance at `root` was built from.
pub fn built_template(world: &World, root: Entity) -> Option<Arc<ClassTemplate>> {
    world
        .get::<class_world::BuiltFrom>(root)
        .map(|built| Arc::clone(&built.0))
}

/// The class's current definition for the instance `instance` at `root`,
/// without reading a file: what `root` was built from, else what another
/// instance of the class was, else `held` if the class has not changed since
/// it was taken. `None` when only the disk knows.
pub fn current_template(
    world: &World,
    root: Entity,
    instance: &ClassInstance,
    held: Option<&HeldClass>,
) -> Option<Arc<ClassTemplate>> {
    let of_class = |template: &Arc<ClassTemplate>| template.def.id == instance.class;
    built_template(world, root)
        .filter(of_class)
        .or_else(|| {
            class_roots(world)
                .into_iter()
                .filter_map(|other| built_template(world, other))
                .find(of_class)
        })
        .or_else(|| {
            held.and_then(HeldClass::current)
                .filter(|template| of_class(template))
                .cloned()
        })
}

/// A class template kept apart from any instance (by undo history, or read
/// ahead of a placement), with when it was current.
#[derive(Clone)]
pub struct HeldClass {
    template: Arc<ClassTemplate>,
    as_of: u64,
}

impl HeldClass {
    /// `template`, current at `as_of` ([`class_changes`]).
    pub fn new(template: Arc<ClassTemplate>, as_of: u64) -> Self {
        Self { template, as_of }
    }

    /// The template as it was read.
    pub fn template(&self) -> &Arc<ClassTemplate> {
        &self.template
    }

    /// The template, unless its class was updated since.
    pub fn current(&self) -> Option<&Arc<ClassTemplate>> {
        (!class_changed_since(&self.template.def, self.as_of)).then_some(&self.template)
    }
}

impl std::fmt::Debug for HeldClass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeldClass")
            .field("class", &self.template.def.name)
            .field("as_of", &self.as_of)
            .finish()
    }
}

/// The class updates announced so far: how many, and when each asset (its id
/// and path, as the event names it) was last updated.
#[derive(Default)]
struct ClassChanges {
    count: u64,
    last: HashMap<(Option<String>, Option<PathBuf>), u64>,
}

static CLASS_CHANGES: LazyLock<Mutex<ClassChanges>> = LazyLock::new(Default::default);

fn class_change_log() -> std::sync::MutexGuard<'static, ClassChanges> {
    CLASS_CHANGES.lock().unwrap_or_else(|p| p.into_inner())
}

/// How many class updates have been announced.
pub fn class_changes() -> u64 {
    class_change_log().count
}

fn note_class_change(event: &plugin_editor_api::AssetUpdated) {
    if event.kind != plugin_editor_api::AssetKind::Blueprint {
        return;
    }
    let mut log = class_change_log();
    log.count += 1;
    let at = log.count;
    log.last.insert((event.id.clone(), event.path.clone()), at);
}

fn class_changed_since(def: &ClassDefinition, since: u64) -> bool {
    class_change_log().last.iter().any(|((id, path), at)| {
        *at > since
            && ((id.is_none() && path.is_none())
                || id.as_deref() == Some(def.id.as_str())
                || path.as_deref() == Some(def.dir.as_path()))
    })
}

// ── Per-property class defaults (details panel) ─────────────────────────────

static CLASS_DEFS_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Bumped whenever class definitions were reloaded (an asset update); panels
/// caching class defaults compare it to know when to re-read them.
pub fn class_defs_generation() -> u64 {
    CLASS_DEFS_GENERATION.load(std::sync::atomic::Ordering::Relaxed)
}

fn bump_class_defs_generation() {
    CLASS_DEFS_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// The class instance root `id` belongs to: itself when it is a root, its
/// root when it is a generated child.
pub fn class_root_of(world: &World, id: &str) -> Option<Entity> {
    let mut current = entity(world, id)?;
    let mut visited = std::collections::HashSet::new();
    loop {
        // Generated-child ancestry is normally a tree, but malformed or
        // partially restored hierarchy data must not hang editor callers.
        if !visited.insert(current) {
            return None;
        }
        if class_world::is_class_root(world, current) {
            return Some(current);
        }
        if !class_world::is_generated_child(world, current) {
            return None;
        }
        current = world.parent_of(current)?;
    }
}

/// Class default of one component built from a class slot, read from the
/// class's cached template (decoded once per class definition).
pub struct SlotDefault {
    pub slot_id: String,
    pub class_name: String,
    template: std::sync::Arc<pulsar_class::ClassTemplate>,
}

impl SlotDefault {
    /// The slot's default data, normalized to the component's shape (what
    /// override diffs are taken against).
    pub fn data(&self) -> Value {
        self.template
            .slot(&self.slot_id)
            .map(|slot| slot.default_data.clone())
            .unwrap_or(Value::Null)
    }

    /// The default as a reflected value, for per-property reads.
    pub fn instance(&self) -> Option<&dyn pulsar_reflection::EngineClass> {
        let slot = self.template.slot(&self.slot_id)?;
        let value = slot.value.as_ref().ok()?;
        pulsar_world_registry::value_engine_class(&slot.class_name, value.as_ref())
    }

    /// The class default of property `prop_name` (typed, as the property's
    /// getter returns it).
    pub fn property(&self, prop_name: &str) -> Option<Box<dyn std::any::Any>> {
        self.template.default_property(&self.slot_id, prop_name)
    }
}

/// For object `id`, the class defaults of its components that were built
/// from a class slot, keyed by component index. Empty for objects that are
/// not part of a resolved class instance.
pub fn slot_defaults(
    world: &World,
    id: &str,
    registry: &ClassRegistry,
) -> std::collections::HashMap<usize, SlotDefault> {
    let definition = class_root_of(world, id)
        .and_then(|root| class_world::class_instance_of(world, root))
        .and_then(|instance| registry.definition_for(&instance));
    match definition {
        Some(definition) => slot_defaults_of(world, id, &definition),
        None => Default::default(),
    }
}

/// [`slot_defaults`] from a definition already read. Reads no file.
pub fn slot_defaults_of(
    world: &World,
    id: &str,
    definition: &ClassDefinition,
) -> std::collections::HashMap<usize, SlotDefault> {
    slot_defaults_from(world, id, &pulsar_class::template(definition))
}

/// [`slot_defaults`] from the template the instance was built from, without the
/// disk. `None` for a class instance that has none: use [`slot_defaults`].
pub fn built_slot_defaults(
    world: &World,
    id: &str,
) -> Option<std::collections::HashMap<usize, SlotDefault>> {
    let Some(root) = class_root_of(world, id) else {
        return Some(Default::default());
    };
    let built = world.get::<class_world::BuiltFrom>(root)?;
    Some(slot_defaults_from(world, id, &built.0))
}

fn slot_defaults_from(
    world: &World,
    id: &str,
    template: &std::sync::Arc<pulsar_class::ClassTemplate>,
) -> std::collections::HashMap<usize, SlotDefault> {
    let mut out = std::collections::HashMap::new();
    let Some(object) = entity(world, id) else {
        return out;
    };
    for (index, component) in engine_backend::scene::attachments::instances(world, object)
        .into_iter()
        .enumerate()
    {
        let Some(slot) = class_world::instance_slot_id(world, component) else {
            continue;
        };
        let Some(slot_template) = template.slot(slot) else {
            continue;
        };
        out.insert(
            index,
            SlotDefault {
                slot_id: slot.to_string(),
                class_name: slot_template.class_name.clone(),
                template: std::sync::Arc::clone(template),
            },
        );
    }
    out
}

/// What property `prop_name` of `id`'s component at `index` goes back to when
/// it is reset: the class slot's default for a component built from one, else
/// what the component class declares (`pulsar_reflection::PropertyDefaults`).
pub fn default_of_property(
    world: &World,
    id: &str,
    index: usize,
    class_name: &str,
    prop_name: &str,
) -> Option<Box<dyn std::any::Any>> {
    // Only objects a class placed have slot defaults. The registry, a scan of
    // the project's class folders, only for an instance that was never built.
    if class_root_of(world, id).is_some() {
        let mut slots = built_slot_defaults(world, id)
            .unwrap_or_else(|| slot_defaults(world, id, &project_registry()));
        let slot = slots.remove(&index);
        if let Some(slot) = slot.filter(|slot| slot.class_name == class_name) {
            return slot.property(prop_name);
        }
    }
    pulsar_reflection::REGISTRY
        .create_instance(class_name)?
        .property_default(prop_name)
}

/// Whether a property value equals its default (both serialized
/// through the reflection registry; float noise tolerated).
pub fn property_equals_default(current: &dyn std::any::Any, default: &dyn std::any::Any) -> bool {
    let registry = &pulsar_reflection::RUNTIME_TYPE_REGISTRY;
    match (
        registry.serialize_json_for_any(current),
        registry.serialize_json_for_any(default),
    ) {
        (Ok(a), Ok(b)) => pulsar_class::overrides::values_equal(&a, &b),
        _ => true,
    }
}

// ── Asset updates: class edits reach placed instances ───────────────────────

/// Rebuild every placed instance of the class an asset update names from
/// the class's new definition, keeping each instance's overrides (current
/// edits included); see `engine_backend::scene::classes`, which does the
/// same for game and headless worlds. Returns the ids of the rebuilt objects
/// (roots and their generated children) and tells the details panel to
/// re-read class defaults. Events for other asset kinds are ignored.
pub fn apply_class_asset_update(
    world: &mut World,
    event: &plugin_editor_api::AssetUpdated,
) -> Vec<ObjectId> {
    // Placed or not: what undo history holds of this class is now old.
    note_class_change(event);
    let touched: Vec<ObjectId> =
        engine_backend::scene::classes::reload_class_instances(world, event)
            .into_iter()
            .filter_map(|e| id_of(world, e))
            .collect();
    if !touched.is_empty() {
        bump_class_defs_generation();
    }
    touched
}

/// The instance at `root_id`'s `ClassInstance` with its live edits folded
/// into the overrides, diffed against the definition it was built from (or
/// the class's current one when that is unknown). What undo stores for a
/// placed class: its class and overrides, never its built
/// components, so a restore rebuilds from whatever the class is now.
pub fn folded_class_instance(
    world: &World,
    root_id: &str,
    registry: &ClassRegistry,
) -> Option<ClassInstance> {
    if let Some(folded) = folded_built_instance(world, root_id) {
        return Some(folded);
    }
    let root = entity(world, root_id)?;
    let instance = class_world::class_instance_of(world, root)?;
    let def = registry.definition_for(&instance)?;
    Some(class_world::collect_overrides(world, root, &def))
}

/// [`folded_class_instance`] for an instance that has the definition it was
/// built from, which needs no class registry.
pub fn folded_built_instance(world: &World, root_id: &str) -> Option<ClassInstance> {
    let def = built_definition_of(world, root_id)?;
    Some(class_world::collect_overrides(
        world,
        entity(world, root_id)?,
        def,
    ))
}
