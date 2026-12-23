//! What a multiplayer server tells its clients about an object.
//!
//! An object is replicated when its class has a replicated variable, or when
//! it has a [`ReplicationComponent`]; the component decides where both speak.
//! What is replicated, and how, is `pulsar_game::net`. See
//! `.agents/MULTIPLAYER_GAME_PLAN.md`.

use engine_class_derive::{engine_class, register_world_component};
use pulsar_reflection::Reflectable;
use pulsar_scene_model::attachments;
use pulsar_scenedb::{Entity, World};
use serde::{Deserialize, Serialize};

/// Which players have an object.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflectable)]
pub enum SeenBy {
    /// Players near it, within the project's relevance radius.
    #[default]
    Nearby,
    /// Every player, wherever they are. For the few objects that matter
    /// everywhere: it costs bytes for everyone.
    Everyone,
}

/// In a multiplayer game, says whether players have this object and who does:
/// where it is, its replicated variables and the replicated properties of its
/// components.
#[engine_class(category = "Gameplay", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct ReplicationComponent {
    /// Off: the server keeps this object to itself, whatever its class says.
    #[property]
    pub replicated: bool,
    /// Which players have it.
    #[property]
    pub seen_by: SeenBy,
}

impl Default for ReplicationComponent {
    // Added to an object to replicate it.
    fn default() -> Self {
        Self {
            replicated: true,
            seen_by: SeenBy::default(),
        }
    }
}

#[register_world_component]
impl ReplicationComponent {}

/// What `object`'s [`ReplicationComponent`] says, if it has an enabled one.
pub fn rule(world: &World, object: Entity) -> Option<ReplicationComponent> {
    attachments::enabled_components_of::<ReplicationComponent>(world, object)
        .into_iter()
        .next()
        .map(|(_, rule)| rule.clone())
}

/// Marks the world of a multiplayer client, on an entity of its own: a copy
/// of the server's, which decides what happens.
#[derive(Clone, Copy, Debug)]
struct MirrorsServer;

/// Make `world` a copy of a server's: [`has_authority`] is false in it.
pub fn mirror_server(world: &mut World) {
    if has_authority(world) {
        let marker = world.spawn();
        world.insert(marker, MirrorsServer);
    }
}

/// Whether this game decides what happens in `world`: a server's or a lone
/// game's does, a multiplayer client's shows what its server decided.
pub fn has_authority(world: &World) -> bool {
    world.query::<&MirrorsServer>().next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_scene_model::{SceneWorldExt, SpawnObject};

    #[test]
    fn a_mirror_decides_nothing() {
        let mut world = World::new();
        assert!(has_authority(&world));
        mirror_server(&mut world);
        mirror_server(&mut world);
        assert!(!has_authority(&world));
        assert_eq!(world.query::<&MirrorsServer>().count(), 1);
    }

    #[test]
    fn an_enabled_component_is_the_rule() {
        let mut world = World::new();
        let object = world.spawn_object(SpawnObject::new("door")).unwrap();
        assert!(rule(&world, object).is_none());
        let component = pulsar_world_registry::attach_value(
            &mut world,
            object,
            ReplicationComponent::default(),
        )
        .unwrap();
        let found = rule(&world, object).expect("it has one");
        assert!(found.replicated && found.seen_by == SeenBy::Nearby);
        attachments::set_enabled(&mut world, component, false);
        assert!(
            rule(&world, object).is_none(),
            "a disabled one says nothing"
        );
    }
}
