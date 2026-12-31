//! Which placed classes level streaming may take out of the world.
//!
//! An object of a class acts, seen or not, so it stays in the world wherever
//! the players are. A [`LevelStreamingComponent`] on the root of a class, or
//! on one placed instance, says that it may leave while they are far away: its
//! script is put away with its variables, and goes on where it was when the
//! object comes back. See `docs/public/docs/engine-dev/scene-data/level-streaming.md`.

use engine_class_derive::{engine_class, register_world_component};
use pulsar_scene_model::attachments;
use pulsar_scenedb::{Entity, World};

/// Component class name of [`LevelStreamingComponent`].
pub const LEVEL_STREAMING_COMPONENT: &str = "LevelStreamingComponent";

/// Says whether an object of a class leaves the world with its script while
/// the players are far away, in a level that streams. Without one it stays.
/// While it is away the object hears no events and its `tick` does not run.
/// When it comes back it has the variables it left with: `begin_play` does not
/// run again, and `on_return` runs with the seconds it was away.
#[engine_class(category = "Gameplay", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct LevelStreamingComponent {
    /// On: the object leaves the world while the players are far away and comes
    /// back as it was. It misses the events sent meanwhile. `begin_play` does
    /// not run again when it comes back, but `on_return` does.
    #[property]
    pub leaves_when_far: bool,
}

impl Default for LevelStreamingComponent {
    // Added to an object to change the rule, so it starts as the other answer.
    fn default() -> Self {
        Self {
            leaves_when_far: true,
        }
    }
}

#[register_world_component]
impl LevelStreamingComponent {}

/// Whether `object` itself says that it leaves the world while the players are
/// far away. A disabled component says nothing.
pub fn leaves_when_far(world: &World, object: Entity) -> bool {
    attachments::instances(world, object)
        .into_iter()
        .filter(|instance| attachments::is_enabled(world, *instance))
        .find_map(|instance| world.get::<LevelStreamingComponent>(instance))
        .is_some_and(|rule| rule.leaves_when_far)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_scene_model::{SceneWorldExt, SpawnObject};

    #[test]
    fn an_object_stays_unless_its_enabled_component_says_otherwise() {
        let mut world = World::new();
        let door = world.spawn_object(SpawnObject::new("door")).unwrap();
        assert!(!leaves_when_far(&world, door));

        let rule = LevelStreamingComponent::default();
        let rule = pulsar_world_registry::attach_value(&mut world, door, rule).unwrap();
        assert!(leaves_when_far(&world, door));
        attachments::set_enabled(&mut world, rule, false);
        assert!(
            !leaves_when_far(&world, door),
            "a disabled one says nothing"
        );

        let stays = LevelStreamingComponent {
            leaves_when_far: false,
        };
        attachments::set_enabled(&mut world, rule, true);
        world.insert(rule, stays);
        assert!(!leaves_when_far(&world, door));
    }
}
