//! Construction hooks: a class's script shaping the instance's components as
//! it is built, wherever it is built (a level in the editor, a game, a spawn).
//!
//! What a hook sets is the class's doing, not an edit of the instance. The
//! values each slot has right after the hook are kept on the root
//! ([`Baseline`]); the instance's own overrides are written on top, and saving
//! diffs the live values against the baseline, so only hand edits are saved
//! and the hook runs afresh on the next load.
//!
//! This crate does not run scripts: the script runtime registers a
//! [`ConstructionHook`].

use std::collections::HashMap;

use pulsar_scenedb::{Entity, World};
use serde_json::Value;

use crate::component::ClassInstance;
use crate::overrides::{apply, split_meta};
use crate::registry::{ClassDefinition, ClassEntry};

/// Runs a class's construction on a freshly built instance.
pub struct ConstructionHook {
    /// Whether the class has a construction to run. It looks only at the
    /// class's id, name and folder, and may read and keep the class's module.
    pub applies: fn(&ClassDefinition) -> bool,
    /// Runs it on the instance at the given root, with the instance's
    /// variable values. The components are at their class defaults.
    pub run: fn(&mut World, Entity, &ClassDefinition, &ClassInstance),
}

inventory::collect!(ConstructionHook);

/// The hook that constructs `def`'s instances, when one does.
pub(crate) fn hook_for(def: &ClassDefinition) -> Option<&'static ConstructionHook> {
    inventory::iter::<ConstructionHook>().find(|hook| (hook.applies)(def))
}

/// Let the hooks read a class's module before an instance of it is built, so
/// that building reads no file. Call off the UI thread.
pub fn read_ahead(entry: &ClassEntry) {
    hook_for(&ClassDefinition {
        id: entry.id.clone(),
        name: entry.name.clone(),
        dir: entry.dir.clone(),
        ..Default::default()
    });
}

/// Whether instances of `def` are shaped by a construction hook, so a change
/// of a variable needs them built again.
pub fn is_constructed(def: &ClassDefinition) -> bool {
    hook_for(def).is_some()
}

/// On a class instance root: each slot's component data right after
/// construction, before the instance's overrides.
#[derive(Clone, Debug, Default)]
pub struct Baseline(HashMap<String, Value>);

/// What slot `slot_id` of the instance at `root` held after construction.
/// `None` for an instance no hook constructed: its class default holds.
pub fn baseline<'a>(world: &'a World, root: Entity, slot_id: &str) -> Option<&'a Value> {
    world.get::<Baseline>(root)?.0.get(slot_id)
}

/// Records the constructed values and writes the instance's overrides on them.
pub(crate) fn settle(world: &mut World, root: Entity, instance: &ClassInstance) {
    let mut held = Baseline::default();
    for (slot, location) in crate::world::slot_map(world, root) {
        let Some(mut record) =
            pulsar_world_registry::instance_record(world, location.instance, None)
        else {
            continue;
        };
        let (_, mut data) = split_meta(&record.data);
        held.0.insert(slot.clone(), data.clone());
        let Some(patch) = instance.component_overrides.get(&slot) else {
            continue;
        };
        let (_, patch) = split_meta(patch);
        if patch.as_object().is_some_and(|map| map.is_empty()) {
            continue;
        }
        apply(&mut data, &patch);
        record.data = data;
        if let Err(error) =
            pulsar_world_registry::write_record_value(world, location.instance, &record)
        {
            tracing::warn!(slot = %slot, "Instance override not applied after construction: {error}");
        }
    }
    world.insert(root, held);
}
