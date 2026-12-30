//! Placed class instances follow their class in every world (SceneDB#84).
//!
//! A placed class is a root entity with a `ClassInstance` component and the
//! children built from the class (see `pulsar_class::world`). When a class
//! asset changes (an [`AssetUpdated`](pulsar_events::AssetUpdated) of kind
//! Blueprint), every instance of it is rebuilt from the new definition,
//! keeping the instance's overrides. This lives here, beside the other asset
//! reloads, so a game loop's world and a headless one follow class edits as
//! the editor's does: [`super::reload_updated_asset`] calls it.
//!
//! The editor wraps these with its object ids and its UI bookkeeping
//! (`ui_level_editor::scene_edit::classes`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use pulsar_class::world as class_world;
use pulsar_class::{ClassInstance, ClassRegistry, ClassTemplate};
use pulsar_scenedb::{Entity, World};

use super::{attachments, SceneWorldExt, StableId};

/// The current project's classes (scanned from `src/classes`). Empty when
/// no project is open.
pub fn project_class_registry() -> ClassRegistry {
    let root = engine_state::get_project_path()
        .map(PathBuf::from)
        .or_else(|| {
            fallback_project_root()
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone()
        });
    match root {
        Some(root) => ClassRegistry::scan(&root),
        None => ClassRegistry::default(),
    }
}

/// Project root used by [`project_class_registry`] when no engine context
/// has one (command-line tools, tests).
fn fallback_project_root() -> &'static Mutex<Option<PathBuf>> {
    static ROOT: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
    ROOT.get_or_init(Default::default)
}

/// Set the project root [`project_class_registry`] falls back to when the
/// engine context has none.
pub fn set_fallback_project_root(root: Option<PathBuf>) {
    *fallback_project_root()
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = root;
}

/// The registry for a class directory: every class of the project it
/// lives in (`<project>/src/classes/<Name>` or a `<Name>.class/` folder
/// anywhere in the project), else just its parent directory's classes.
pub fn registry_for_class_dir(class_dir: &Path) -> ClassRegistry {
    if let Some(root) = pulsar_class::project_root_of_class_dir(class_dir) {
        let registry = ClassRegistry::scan(&root);
        if registry
            .entries()
            .iter()
            .any(|e| same_dir(&e.dir, class_dir))
        {
            return registry;
        }
    }
    match class_dir.parent() {
        Some(parent) => {
            let mut dirs: Vec<PathBuf> = engine_fs::virtual_fs::list_dir(parent)
                .map(|entries| {
                    entries
                        .into_iter()
                        .map(|e| parent.join(&e.name))
                        .filter(|p| pulsar_class::registry::is_class_dir(p))
                        .collect()
                })
                .unwrap_or_default();
            if !dirs.iter().any(|d| same_dir(d, class_dir))
                && pulsar_class::registry::is_class_dir(class_dir)
            {
                dirs.push(class_dir.to_path_buf());
            }
            ClassRegistry::from_dirs(dirs)
        }
        None => ClassRegistry::default(),
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a == b
        || matches!((engine_fs::virtual_fs::canonicalize(a), engine_fs::virtual_fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

// ── Rebuilding ──────────────────────────────────────────────────────────────

/// `root` and its generated children.
pub fn instance_entities(world: &World, root: Entity) -> Vec<Entity> {
    std::iter::once(root)
        .chain(class_world::generated_children(world, root))
        .collect()
}

/// Rebuild the instance at `root` from its class's current definition,
/// keeping its overrides: generated children are removed and recreated.
/// Returns `root` and its new children, or `None` when the class cannot be
/// resolved.
pub fn rebuild_class_instance(
    world: &mut World,
    root: Entity,
    registry: &ClassRegistry,
) -> Option<Vec<Entity>> {
    let instance = class_world::class_instance_of(world, root)?;
    let def = registry.definition_for(&instance)?;
    rebuild_class_instance_from(world, root, &pulsar_class::template(&def))
}

/// [`rebuild_class_instance`] from a template already in memory, which reads
/// no file. `None` when `root` is not a class instance.
pub fn rebuild_class_instance_from(
    world: &mut World,
    root: Entity,
    template: &Arc<ClassTemplate>,
) -> Option<Vec<Entity>> {
    let instance = class_world::class_instance_of(world, root)?;
    let def = &template.def;
    // What the slot components hold beyond their data survives the rebuild.
    let held = CarriedSlots::of(world, root);
    for child in class_world::generated_children(world, root)
        .into_iter()
        .rev()
    {
        // Despawning the tree detaches its component instances, and despawn
        // clears each entity's GPU rows.
        world.despawn_tree(child);
    }
    if instance.class != def.id {
        let mut fixed = instance;
        fixed.class = def.id.clone();
        fixed.class_name = def.name.clone();
        class_world::store_class_instance(world, root, &fixed);
    }
    class_world::expand_from_template(world, root, template);
    let rebuilt = instance_entities(world, root);
    held.carry_into(world, &rebuilt);
    Some(rebuilt)
}

/// What a class instance's slot components hold beyond their data (`carry_over`), by slot, taken
/// before the instance is torn down: by a rebuild, or by an undo history that keeps a placed class
/// without its generated children.
#[derive(Clone, Default)]
pub struct CarriedSlots(std::sync::Arc<[(String, pulsar_world_registry::CarriedValue)]>);

impl std::fmt::Debug for CarriedSlots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(
                self.0
                    .iter()
                    .map(|(slot, value)| (slot, value.class_name())),
            )
            .finish()
    }
}

impl CarriedSlots {
    /// The values of the instance rooted at `root` and its generated children.
    pub fn of(world: &World, root: Entity) -> Self {
        // A class placed under itself is a generated child with the same slot
        // ids. The root's own come first and are the only ones built again, so
        // another object's value must not land on them.
        let mut slots = std::collections::HashSet::new();
        Self(
            instance_entities(world, root)
                .into_iter()
                .flat_map(|object| attachments::instances(world, object))
                .filter_map(|component| {
                    let slot = class_world::instance_slot_id(world, component)?.to_string();
                    let value = pulsar_world_registry::CarriedValue::of(world, component)?;
                    slots.insert(slot.clone()).then_some((slot, value))
                })
                .collect(),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Hands each value to the component of its slot among `objects` (a built instance).
    pub fn carry_into(&self, world: &mut World, objects: &[Entity]) {
        for (slot, value) in self.0.iter() {
            let found = objects
                .iter()
                .flat_map(|object| attachments::instances(world, *object))
                .find(|component| {
                    class_world::instance_slot_id(world, *component)
                        .is_some_and(|id| id == slot.as_str())
                        && attachments::meta(world, *component)
                            .is_some_and(|meta| meta.class_name == value.class_name())
                });
            if let Some(component) = found {
                value.carry_into(world, component);
            }
        }
    }
}

/// The class instance roots in `world`.
pub fn class_roots(world: &World) -> Vec<Entity> {
    world
        .query::<&StableId>()
        .map(|(entity, _)| entity)
        .filter(|entity| class_world::is_class_root(world, *entity))
        .collect()
}

/// Whether `event` names the class `instance` refers to (by GUID, else by
/// class directory name).
pub fn event_names_class(
    event: &pulsar_events::AssetUpdated,
    instance: &ClassInstance,
    registry: &ClassRegistry,
) -> bool {
    if let Some(id) = &event.id {
        if instance.class.as_str() == id {
            return true;
        }
    }
    let Some(dir_name) = event
        .path
        .as_ref()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
    else {
        return false;
    };
    registry
        .resolve(instance)
        .map(|entry| entry.name == dir_name)
        .unwrap_or(instance.class_name == dir_name)
}

/// Rebuild every instance in `world` of `template`'s class from `template`,
/// keeping each instance's overrides (current edits included), for who has
/// the class's new definition in memory. Returns the rebuilt entities.
pub fn rebuild_instances_of(world: &mut World, template: &Arc<ClassTemplate>) -> Vec<Entity> {
    let matching: Vec<Entity> = class_roots(world)
        .into_iter()
        .filter(|&root| {
            class_world::class_instance_of(world, root)
                .is_some_and(|instance| instance.class == template.def.id)
        })
        .collect();
    for &root in &matching {
        fold_live_overrides(world, root);
    }
    matching
        .into_iter()
        .filter_map(|root| rebuild_class_instance_from(world, root, template))
        .flatten()
        .collect()
}

/// Store the live values of the instance at `root` as its overrides, diffed
/// against the definition it was built from.
fn fold_live_overrides(world: &mut World, root: Entity) {
    if let Some(built_from) = class_world::built_definition(world, root) {
        let current = class_world::collect_overrides(world, root, built_from);
        class_world::store_class_instance(world, root, &current);
    }
}

/// Rebuild every instance in `world` of the class a Blueprint asset update
/// names from the class's new definition, keeping each instance's
/// overrides (current edits included). Returns the rebuilt entities (roots
/// and their generated children). Events for other asset kinds are ignored.
pub fn reload_class_instances(
    world: &mut World,
    event: &pulsar_events::AssetUpdated,
) -> Vec<Entity> {
    if event.kind != pulsar_events::AssetKind::Blueprint {
        return Vec::new();
    }
    let registry = match &event.path {
        Some(dir) if engine_fs::virtual_fs::is_dir(dir) => registry_for_class_dir(dir),
        _ => project_class_registry(),
    };
    // First fold every matching instance's live values into its overrides,
    // diffed against the definition it was built from (the new one would
    // turn every value it did not override into one); only then rebuild,
    // which records the new definition as the one built from. Slot ids are
    // stable across class edits, so the overrides apply to the new one.
    let mut matching = Vec::new();
    for root in class_roots(world) {
        let Some(stored) = class_world::class_instance_of(world, root) else {
            continue;
        };
        if !event_names_class(event, &stored, &registry) {
            continue;
        }
        if registry.resolve(&stored).is_none() {
            continue;
        }
        fold_live_overrides(world, root);
        matching.push(root);
    }
    let mut touched = Vec::new();
    for root in matching {
        if let Some(entities) = rebuild_class_instance(world, root, &registry) {
            touched.extend(entities);
        }
    }
    touched
}
