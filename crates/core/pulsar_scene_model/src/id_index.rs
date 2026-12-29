//! Finding an entity by its id without scanning the world.
//!
//! Loading, saving and editing all look objects and component instances up by
//! id. A scan per lookup makes a load of `n` objects cost `n²`, so each world
//! keeps an index per id type. The world's components stay the only source of
//! truth: an index follows the change journal of the component that holds the
//! id ([`crate::journal_follower`]).

use std::borrow::Borrow;
use std::hash::Hash;
use std::marker::PhantomData;
use std::sync::Mutex;

use pulsar_scenedb::{Component, Entity, World};

use crate::journal_follower::{Behind, JournalFollower};
use crate::spread_map::SpreadMap;

/// A component that identifies its entity.
pub(crate) trait Identifies: Component {
    type Id: Clone + Eq + Hash + Send + Sync + 'static;
    fn id(&self) -> &Self::Id;
}

pub(crate) struct IdIndex<C: Identifies> {
    state: Mutex<(JournalFollower, Ids<C::Id>)>,
    component: PhantomData<fn() -> C>,
}

impl<C: Identifies> Default for IdIndex<C> {
    fn default() -> Self {
        Self {
            state: Mutex::new((JournalFollower::default(), Ids::default())),
            component: PhantomData,
        }
    }
}

/// Which entity has an id, both ways.
pub(crate) struct Ids<K> {
    /// Ids are unique by contract; the list only exceeds one entry while an id
    /// moves between entities.
    by_id: SpreadMap<K, Vec<Entity>>,
    id_of: SpreadMap<Entity, K>,
}

impl<K> Default for Ids<K> {
    fn default() -> Self {
        Self {
            by_id: SpreadMap::default(),
            id_of: SpreadMap::default(),
        }
    }
}

impl<K: Clone + Eq + Hash> Ids<K> {
    pub(crate) fn forget(&mut self, entity: Entity) {
        let Some(id) = self.id_of.remove(&entity) else {
            return;
        };
        if let Some(holders) = self.by_id.get_mut(&id) {
            holders.retain(|holder| *holder != entity);
            if holders.is_empty() {
                self.by_id.remove(&id);
            }
        }
    }

    pub(crate) fn remember(&mut self, entity: Entity, id: &K) {
        if self.id_of.get(&entity) == Some(id) {
            return;
        }
        self.forget(entity);
        self.id_of.insert(entity, id.clone());
        self.by_id
            .get_or_insert_with(id.clone(), Vec::new)
            .push(entity);
    }

    /// The entity that has had `id` the longest.
    pub(crate) fn first<Q>(&self, id: &Q) -> Option<Entity>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        self.by_id.get(id)?.first().copied()
    }
}

impl<C: Identifies> IdIndex<C> {
    /// `read` the ids, caught up with the world. Also whether they were behind.
    fn with_ids<R>(&self, world: &World, read: impl FnOnce(&Ids<C::Id>) -> R) -> (R, bool) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (follower, ids) = &mut *state;
        let was_behind = follower.catch_up(
            world,
            |world| vec![world.open_change_cursor::<C>()],
            |behind| match behind {
                Behind::Entities(entities) => {
                    for entity in entities {
                        match world.get::<C>(entity) {
                            Some(value) => ids.remember(entity, value.id()),
                            None => ids.forget(entity),
                        }
                    }
                }
                Behind::Everything => {
                    *ids = Ids::default();
                    for (entity, value) in world.query::<&C>() {
                        ids.remember(entity, value.id());
                    }
                }
            },
        );
        (read(ids), was_behind)
    }
}

/// The entity whose `C` holds `id`.
pub(crate) fn find<C, Q>(world: &World, id: &Q) -> Option<Entity>
where
    C: Identifies,
    C::Id: Borrow<Q>,
    Q: Eq + Hash + ?Sized,
{
    let index = world.extension::<IdIndex<C>>();
    index.with_ids(world, |ids| ids.first(id)).0
}

/// Read what changed since the index was last used; whether anything had.
pub(crate) fn follow<C: Identifies>(world: &World) -> bool {
    world.extension::<IdIndex<C>>().with_ids(world, |_| ()).1
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tag(String);

    impl Identifies for Tag {
        type Id = String;
        fn id(&self) -> &String {
            &self.0
        }
    }

    fn named(world: &mut World, id: &str) -> Entity {
        let entity = world.spawn();
        world.insert(entity, Tag(id.to_string()));
        entity
    }

    #[test]
    fn follows_inserts_renames_removals_and_despawns() {
        let mut world = World::new();
        let a = named(&mut world, "a");
        assert_eq!(find::<Tag, str>(&world, "a"), Some(a), "built from a scan");

        let b = world.spawn_bundle((Tag("b".into()),));
        assert_eq!(find::<Tag, str>(&world, "b"), Some(b), "a bundle spawn");

        world.get_mut::<Tag>(a).unwrap().0 = "renamed".into();
        assert_eq!(find::<Tag, str>(&world, "a"), None);
        assert_eq!(find::<Tag, str>(&world, "renamed"), Some(a));

        world.insert(b, Tag("again".into()));
        assert_eq!(find::<Tag, str>(&world, "b"), None);
        assert_eq!(find::<Tag, str>(&world, "again"), Some(b));

        world.remove::<Tag>(b);
        assert_eq!(find::<Tag, str>(&world, "again"), None);
        world.despawn(a);
        assert_eq!(find::<Tag, str>(&world, "renamed"), None);
    }

    #[test]
    fn rebuilds_after_more_changes_than_the_journal_holds() {
        let mut world = World::new();
        let first = named(&mut world, "first");
        assert_eq!(find::<Tag, str>(&world, "first"), Some(first));
        let count = pulsar_scenedb::change_journal::DEFAULT_JOURNAL_CAPACITY + 10;
        let mut last = first;
        for i in 0..count {
            last = named(&mut world, &i.to_string());
        }
        assert_eq!(
            find::<Tag, str>(&world, &(count - 1).to_string()),
            Some(last)
        );
        assert_eq!(find::<Tag, str>(&world, "first"), Some(first));
        assert_eq!(find::<Tag, str>(&world, "missing"), None);
    }

    #[test]
    fn an_id_held_twice_survives_one_holder_leaving() {
        let mut world = World::new();
        let a = named(&mut world, "x");
        assert_eq!(find::<Tag, str>(&world, "x"), Some(a));
        let b = named(&mut world, "x");
        assert_eq!(find::<Tag, str>(&world, "x"), Some(a));
        world.despawn(a);
        assert_eq!(find::<Tag, str>(&world, "x"), Some(b));
    }

    #[test]
    fn worlds_do_not_share_an_index() {
        let mut one = World::new();
        let two = World::new();
        let a = named(&mut one, "a");
        assert_eq!(find::<Tag, str>(&one, "a"), Some(a));
        assert_eq!(find::<Tag, str>(&two, "a"), None);
    }
}
