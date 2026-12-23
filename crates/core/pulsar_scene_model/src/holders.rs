//! The entities that have a component, without scanning the world.
//!
//! A reader that only wants to know who has a marker (the selection proxies,
//! the objects with selected sub-objects) asks [`holders`]. Each world keeps
//! the set per component type and follows that component's change journal
//! ([`crate::journal_follower`]): the world is scanned when the set is first
//! asked for, and after that only what was written is looked at.

use std::collections::BTreeSet;
use std::marker::PhantomData;
use std::sync::{Mutex, PoisonError};

use pulsar_scenedb::{Component, Entity, World};

use crate::journal_follower::{Behind, JournalFollower};

struct Holders<T> {
    state: Mutex<State>,
    component: PhantomData<fn() -> T>,
}

impl<T> Default for Holders<T> {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            component: PhantomData,
        }
    }
}

#[derive(Default)]
struct State {
    follower: JournalFollower,
    /// Entity bits, so the order does not depend on the order of writes.
    entities: BTreeSet<u64>,
}

/// Every entity of `world` that has a `T`, in entity order.
pub fn holders<T: Component>(world: &World) -> Vec<Entity> {
    let index = world.extension::<Holders<T>>();
    let mut state = index.state.lock().unwrap_or_else(PoisonError::into_inner);
    let State { follower, entities } = &mut *state;
    follower.catch_up(
        world,
        |world| vec![world.open_change_cursor::<T>()],
        |behind| match behind {
            Behind::Entities(changed) => changed.for_each(|entity| {
                if world.get::<T>(entity).is_some() {
                    entities.insert(entity.bits());
                } else {
                    entities.remove(&entity.bits());
                }
            }),
            Behind::Everything => {
                *entities = world
                    .query::<&T>()
                    .map(|(entity, _)| entity.bits())
                    .collect();
            }
        },
    );
    entities.iter().copied().map(Entity::from_bits).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy)]
    struct Marker;

    #[test]
    fn follows_inserts_removals_and_despawns() {
        let mut world = World::new();
        let before = world.spawn();
        world.insert(before, Marker);
        assert_eq!(holders::<Marker>(&world), vec![before]);

        let after = world.spawn();
        world.insert(after, Marker);
        world.spawn();
        let mut both = vec![before, after];
        both.sort_by_key(|entity| entity.bits());
        assert_eq!(holders::<Marker>(&world), both);

        world.remove::<Marker>(before);
        assert_eq!(holders::<Marker>(&world), vec![after]);
        world.despawn(after);
        assert!(holders::<Marker>(&world).is_empty());
    }
}
