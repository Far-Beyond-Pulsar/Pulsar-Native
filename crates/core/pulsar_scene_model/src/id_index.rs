//! Finding an entity by its id without scanning the world.
//!
//! Loading, saving and editing all look objects and component instances up by
//! id. A scan per lookup makes a load of `n` objects cost `n²`, so each world
//! keeps an index per id type. The world's components stay the only source of
//! truth: an index follows the change journal of the component that holds the
//! id, catches up inside each lookup, and rebuilds itself from a scan whenever
//! the journal says it missed something (a new index, or more changes between
//! two lookups than the journal holds).

use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::Hash;
use std::marker::PhantomData;
use std::sync::Mutex;

use pulsar_scenedb::change_journal::{
    ChangeCursor, ChangeRead, ComponentChange, ComponentChangeKind,
};
use pulsar_scenedb::{Component, Entity, World};

/// A component that identifies its entity.
pub(crate) trait Identifies: Component {
    type Id: Clone + Eq + Hash + Send + Sync + 'static;
    fn id(&self) -> &Self::Id;
}

pub(crate) struct IdIndex<C: Identifies> {
    state: Mutex<State<C::Id>>,
    component: PhantomData<fn() -> C>,
}

impl<C: Identifies> Default for IdIndex<C> {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                cursor: None,
                changes: Vec::new(),
                by_id: HashMap::new(),
                id_of: HashMap::new(),
            }),
            component: PhantomData,
        }
    }
}

struct State<K> {
    cursor: Option<ChangeCursor>,
    changes: Vec<ComponentChange>,
    /// Ids are unique by contract; the list only exceeds one entry while an id
    /// moves between entities.
    by_id: HashMap<K, Vec<Entity>>,
    id_of: HashMap<Entity, K>,
}

impl<K: Clone + Eq + Hash> State<K> {
    fn forget(&mut self, entity: Entity) {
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

    fn remember(&mut self, entity: Entity, id: &K) {
        if self.id_of.get(&entity) == Some(id) {
            return;
        }
        self.forget(entity);
        self.id_of.insert(entity, id.clone());
        self.by_id.entry(id.clone()).or_default().push(entity);
    }
}

impl<C: Identifies> IdIndex<C> {
    fn find<Q>(&self, world: &World, id: &Q) -> Option<Entity>
    where
        C::Id: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        self.catch_up(world, &mut state);
        state
            .by_id
            .get(id)
            .and_then(|holders| holders.first().copied())
    }

    fn catch_up(&self, world: &World, state: &mut State<C::Id>) {
        let mut changes = std::mem::take(&mut state.changes);
        let complete = match &mut state.cursor {
            Some(cursor) => world.read_changes(cursor, &mut changes) == ChangeRead::Complete,
            None => {
                state.cursor = Some(world.open_change_cursor::<C>());
                false
            }
        };
        if complete {
            for change in changes.drain(..) {
                match (change.kind, world.get::<C>(change.entity)) {
                    (ComponentChangeKind::Removed, _) | (_, None) => state.forget(change.entity),
                    (_, Some(value)) => state.remember(change.entity, value.id()),
                }
            }
        } else {
            changes.clear();
            state.by_id.clear();
            state.id_of.clear();
            for (entity, value) in world.query::<&C>() {
                state.remember(entity, value.id());
            }
        }
        state.changes = changes;
    }
}

/// The entity whose `C` holds `id`.
pub(crate) fn find<C, Q>(world: &World, id: &Q) -> Option<Entity>
where
    C: Identifies,
    C::Id: Borrow<Q>,
    Q: Eq + Hash + ?Sized,
{
    world.extension::<IdIndex<C>>().find(world, id)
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
