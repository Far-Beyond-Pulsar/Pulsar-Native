//! Which objects a saved game keeps.
//!
//! [`SAVED_BY_DEFAULT`] is the engine's rule and the only place it is
//! written: `true` saves everything that changed since the level loaded
//! except what opts out, `false` saves only what opts in. A
//! [`SaveGameComponent`] on an object (or in a class) says otherwise for that
//! object and everything beneath it. See `docs/public/docs/engine-dev/gameplay/save-games.md`.

use engine_class_derive::{engine_class, register_world_component};
use pulsar_scene_model::attachments;
use pulsar_scene_model::SceneWorldExt;
use pulsar_scenedb::{Entity, World};

use crate::registry::ClassDefinition;

/// Whether an object no [`SaveGameComponent`] speaks for is saved.
pub const SAVED_BY_DEFAULT: bool = true;

/// Component class name of [`SaveGameComponent`].
pub const SAVE_GAME_COMPONENT: &str = "SaveGameComponent";

/// Says whether a saved game keeps this object, and the objects under it that
/// do not say so themselves. Without one, the engine's rule applies.
#[engine_class(category = "Gameplay", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct SaveGameComponent {
    /// Off: a saved game leaves this object out. It comes back as the level
    /// has it, and one spawned in play does not come back.
    #[property]
    pub saved: bool,
}

impl Default for SaveGameComponent {
    // Added to an object to change the rule, so it starts as the other answer.
    fn default() -> Self {
        Self {
            saved: !SAVED_BY_DEFAULT,
        }
    }
}

#[register_world_component]
impl SaveGameComponent {}

/// What `object`'s own component says, if it has an enabled one.
fn own_rule(world: &World, object: Entity) -> Option<bool> {
    attachments::instances(world, object)
        .into_iter()
        .filter(|instance| attachments::is_enabled(world, *instance))
        .find_map(|instance| {
            world
                .get::<SaveGameComponent>(instance)
                .map(|rule| rule.saved)
        })
}

/// Whether a saved game keeps `object`: the nearest [`SaveGameComponent`] on
/// it or above it decides, else [`SAVED_BY_DEFAULT`].
pub fn is_saved(world: &World, object: Entity) -> bool {
    let mut cursor = Some(object);
    while let Some(current) = cursor {
        if let Some(saved) = own_rule(world, current) {
            return saved;
        }
        cursor = world.parent_of(current);
    }
    SAVED_BY_DEFAULT
}

/// What instances of the class `def` say of themselves, if its prefab has a
/// [`SaveGameComponent`].
pub fn class_rule(def: &ClassDefinition) -> Option<bool> {
    def.prefab.components.iter().find_map(|component| {
        record_rule(&component.class_name, component.enabled, &component.data)
    })
}

/// What a component record of a level or a prefab says, if it is an enabled
/// [`SaveGameComponent`].
pub fn record_rule(class_name: &str, enabled: bool, data: &serde_json::Value) -> Option<bool> {
    if !enabled || class_name != SAVE_GAME_COMPONENT {
        return None;
    }
    let saved = data.get("saved").and_then(serde_json::Value::as_bool);
    Some(saved.unwrap_or_else(|| SaveGameComponent::default().saved))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_scene_model::SpawnObject;

    #[test]
    fn the_nearest_component_decides_and_the_default_covers_the_rest() {
        let mut world = World::new();
        let root = world.spawn_object(SpawnObject::new("root")).unwrap();
        let child = world
            .spawn_object(SpawnObject::new("child").with_parent(Some(root)))
            .unwrap();
        let leaf = world
            .spawn_object(SpawnObject::new("leaf").with_parent(Some(child)))
            .unwrap();
        assert_eq!(is_saved(&world, leaf), SAVED_BY_DEFAULT);

        pulsar_world_registry::attach_value(&mut world, root, SaveGameComponent { saved: false })
            .unwrap();
        assert!(!is_saved(&world, root) && !is_saved(&world, leaf));

        let rule = pulsar_world_registry::attach_value(
            &mut world,
            child,
            SaveGameComponent { saved: true },
        )
        .unwrap();
        assert!(is_saved(&world, leaf), "the nearest one decides");
        attachments::set_enabled(&mut world, rule, false);
        assert!(!is_saved(&world, leaf), "a disabled one says nothing");
    }
}
