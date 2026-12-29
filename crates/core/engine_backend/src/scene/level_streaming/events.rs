//! Which cells came and went, for plugins with data of their own beside them.

use pulsar_scenedb::stream::ChunkId;
use pulsar_scenedb::World;
use pulsar_world_registry::SessionScope;

/// A cell. Compare it and hash it; what it is made of may change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CellId(pub(super) ChunkId);

/// A cell and where it is.
#[derive(Clone, Debug, PartialEq)]
pub struct CellInfo {
    pub id: CellId,
    /// The stable id of the rigid frame it goes with, in whose axes `min` and
    /// `max` are; `None` for the level itself.
    pub frame: Option<String>,
    /// Around everything in it, in metres.
    pub min: [f64; 3],
    pub max: [f64; 3],
}

/// What changed in one tick. A cell that came and went in it is not in here, nor
/// is one that went and came back, although its objects are other entities then:
/// a layer that is unloaded and turned on again does that.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CellChanges {
    /// Every object is in the world with its components. Their meshes and
    /// textures may still be loading.
    pub loaded: Vec<CellInfo>,
    /// Taken out. What play changed of it may still be in the world.
    pub unloaded: Vec<CellInfo>,
    /// Could not be read.
    pub failed: Vec<CellInfo>,
}

impl CellChanges {
    pub fn is_empty(&self) -> bool {
        self.loaded.is_empty() && self.unloaded.is_empty() && self.failed.is_empty()
    }
}

/// A plugin is told which cells of a streaming level came and went: at most
/// once a tick, after they did, and once more when the level ends. To know what
/// is near, follow [`super::sources::streaming_sources`] in its place: a level
/// that does not stream has no cells.
pub struct CellEventsRegistration {
    /// The plugin that registers it.
    pub origin: &'static str,
    /// Stable id within the plugin; they run in the order of their names.
    pub name: &'static str,
    /// The world is not to be written here: that is not play's doing, and a
    /// save would take it for that.
    pub changed: fn(&World, &mut SessionScope, &CellChanges),
}

impl pulsar_plugins::Contribution for CellEventsRegistration {
    const CATEGORY: &'static str = "level.cell_events";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(CellEventsRegistration);

/// Tell every plugin that asked.
pub fn tell(world: &World, scope: &mut SessionScope, changes: &CellChanges) {
    if changes.is_empty() {
        return;
    }
    let mut hooks: Vec<_> = pulsar_plugins::registered::<CellEventsRegistration>().collect();
    hooks.sort_by_key(|hook| hook.name);
    for hook in hooks {
        (hook.changed)(world, scope, changes);
    }
}
