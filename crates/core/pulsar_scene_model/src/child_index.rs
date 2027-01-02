//! Every object's children, in order, without scanning the world.
//!
//! The hierarchy is stored once, as each object's [`Parent`] and
//! [`SiblingIndex`]. Finding the children of an object from those alone reads
//! every object, so walking or despawning a level of `n` objects cost `n²`.
//! Each world keeps this index instead: it follows the change journals of the
//! components the hierarchy is made of ([`crate::journal_follower`]) and is
//! never a second source of truth.

use std::collections::BTreeSet;
use std::sync::Mutex;

use pulsar_scenedb::{Entity, World};

use crate::components::{Parent, SiblingIndex, StableId};
use crate::journal_follower::{Behind, JournalFollower};
use crate::spread_map::SpreadMap;

/// An object's place among its siblings: its [`SiblingIndex`], then its entity
/// bits, so the order is total.
type Place = (SiblingIndex, u64);

#[derive(Default)]
struct ChildIndex(Mutex<State>);

#[derive(Default)]
struct State {
    follower: JournalFollower,
    links: Links,
}

#[derive(Default)]
struct Links {
    /// Ordered children by parent; the roots are under `None`. No empty sets.
    children: SpreadMap<Option<Entity>, BTreeSet<Place>>,
    /// Where each object is in `children`.
    of: SpreadMap<Entity, (Option<Entity>, SiblingIndex)>,
}

impl Links {
    /// Make `entity`'s place what the world says.
    fn update(&mut self, world: &World, entity: Entity) {
        let now = world.get::<StableId>(entity).map(|_| {
            (
                world.get::<Parent>(entity).map(|parent| parent.0),
                world
                    .get::<SiblingIndex>(entity)
                    .copied()
                    .unwrap_or_default(),
            )
        });
        let before = match now {
            Some(link) => self.of.insert(entity, link),
            None => self.of.remove(&entity),
        };
        if before == now {
            return;
        }
        if let Some((parent, order)) = before {
            if let Some(siblings) = self.children.get_mut(&parent) {
                siblings.remove(&(order, entity.bits()));
                if siblings.is_empty() {
                    self.children.remove(&parent);
                }
            }
        }
        if let Some((parent, order)) = now {
            self.children
                .get_or_insert_with(parent, BTreeSet::new)
                .insert((order, entity.bits()));
        }
    }

    fn children(&self, parent: Option<Entity>) -> impl DoubleEndedIterator<Item = Entity> + '_ {
        self.children
            .get(&parent)
            .into_iter()
            .flatten()
            .map(|(_, bits)| Entity::from_bits(*bits))
    }
}

/// `read` the world's links, caught up with it. Also whether they were behind.
fn with_links<R>(world: &World, read: impl FnOnce(&Links) -> R) -> (R, bool) {
    let index = world.extension::<ChildIndex>();
    let mut state = index.0.lock().unwrap_or_else(|poison| poison.into_inner());
    let State { follower, links } = &mut *state;
    let was_behind = follower.catch_up(
        world,
        |world| {
            vec![
                world.open_change_cursor::<StableId>(),
                world.open_change_cursor::<Parent>(),
                world.open_change_cursor::<SiblingIndex>(),
            ]
        },
        |behind| match behind {
            Behind::Entities(entities) => entities.for_each(|entity| links.update(world, entity)),
            Behind::Everything => {
                *links = Links::default();
                for (entity, _) in world.query::<&StableId>() {
                    links.update(world, entity);
                }
            }
        },
    );
    (read(links), was_behind)
}

/// Read what changed since the index was last used; whether anything had.
pub(crate) fn follow(world: &World) -> bool {
    with_links(world, |_| ()).1
}

/// The ordered children of `parent`, or the roots for `None`.
pub(crate) fn children_of(world: &World, parent: Option<Entity>) -> Vec<Entity> {
    with_links(world, |links| links.children(parent).collect()).0
}

/// Everything beneath `root` (every object for `None`), depth first: a parent
/// before its children, siblings in order.
pub(crate) fn descendants_of(world: &World, root: Option<Entity>) -> Vec<Entity> {
    with_links(world, |links| {
        let mut found = Vec::new();
        let mut next: Vec<Entity> = links.children(root).rev().collect();
        while let Some(entity) = next.pop() {
            found.push(entity);
            next.extend(links.children(Some(entity)).rev());
        }
        found
    })
    .0
}

/// How many objects are beneath `root`, not counting what is beneath an object
/// that `stop` holds for (that object itself counts).
pub(crate) fn count_beneath(world: &World, root: Entity, stop: impl Fn(Entity) -> bool) -> u32 {
    with_links(world, |links| {
        let mut count = 0;
        let mut next: Vec<Entity> = links.children(Some(root)).collect();
        while let Some(entity) = next.pop() {
            count += 1;
            if !stop(entity) {
                next.extend(links.children(Some(entity)));
            }
        }
        count
    })
    .0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world_ext::{SceneWorldExt, SpawnObject};

    fn object(world: &mut World, parent: Option<Entity>) -> Entity {
        world
            .spawn_object(SpawnObject::new("o").with_parent(parent))
            .unwrap()
    }

    /// The definition the index must agree with: one scan of the world.
    fn scanned(world: &World, parent: Option<Entity>) -> Vec<Entity> {
        let mut children: Vec<Place> = world
            .query::<&StableId>()
            .map(|(entity, _)| entity)
            .filter(|entity| world.get::<Parent>(*entity).map(|p| p.0) == parent)
            .map(|entity| {
                let order = world.get::<SiblingIndex>(entity).copied();
                (order.unwrap_or_default(), entity.bits())
            })
            .collect();
        children.sort();
        children
            .into_iter()
            .map(|(_, bits)| Entity::from_bits(bits))
            .collect()
    }

    #[test]
    fn agrees_with_a_scan_after_any_edit() {
        let mut world = World::new();
        let mut objects: Vec<Entity> = Vec::new();
        // A small xorshift: the same edits every run.
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut random = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % below.max(1) as u64) as usize
        };
        for step in 0..3000 {
            let pick = objects.get(random(objects.len())).copied();
            let other = objects.get(random(objects.len())).copied();
            match (random(10), pick) {
                (0..=3, _) | (_, None) => objects.push(object(&mut world, pick)),
                (4..=5, Some(entity)) => {
                    // A cycle is refused and changes nothing.
                    let _ = world.reparent(entity, other);
                }
                (6, Some(entity)) => {
                    world.move_sibling_up(entity);
                }
                (7, Some(entity)) => {
                    // Written past the helpers, as a level load does.
                    world.insert(entity, SiblingIndex(random(50) as u64));
                }
                (8, Some(entity)) if random(8) == 0 => {
                    world.despawn_tree(entity);
                    objects.retain(|object| world.is_alive(*object));
                }
                (_, Some(entity)) => {
                    let _ = world.reparent(entity, None);
                }
            }
            if step % 7 == 0 {
                assert_eq!(world.children_of(None), scanned(&world, None));
                for &object in &objects {
                    assert_eq!(
                        world.children_of(Some(object)),
                        scanned(&world, Some(object)),
                        "step {step}"
                    );
                }
            }
        }
        assert_eq!(world.descendants_of(None).len(), objects.len());
    }

    #[test]
    fn an_object_that_stops_being_one_leaves_its_parent() {
        let mut world = World::new();
        let parent = object(&mut world, None);
        let child = object(&mut world, Some(parent));
        assert_eq!(world.children_of(Some(parent)), vec![child]);
        world.remove::<StableId>(child);
        assert!(world.children_of(Some(parent)).is_empty());
    }

    #[test]
    fn children_of_a_despawned_parent_are_still_found() {
        let mut world = World::new();
        let parent = object(&mut world, None);
        let child = object(&mut world, Some(parent));
        world.despawn(parent);
        assert_eq!(world.children_of(Some(parent)), vec![child]);
        assert!(world.children_of(None).is_empty());
    }

    #[test]
    fn descendants_are_depth_first_in_sibling_order() {
        let mut world = World::new();
        let a = object(&mut world, None);
        let b = object(&mut world, None);
        let a1 = object(&mut world, Some(a));
        let a2 = object(&mut world, Some(a));
        let a1x = object(&mut world, Some(a1));
        assert_eq!(world.descendants_of(None), vec![a, a1, a1x, a2, b]);
        assert_eq!(world.descendants_of(Some(a)), vec![a1, a1x, a2]);
        world.move_sibling_up(a2);
        assert_eq!(world.descendants_of(Some(a)), vec![a2, a1, a1x]);
    }

    #[test]
    fn rebuilds_after_more_changes_than_the_journal_holds() {
        let mut world = World::new();
        let root = object(&mut world, None);
        assert!(world.children_of(Some(root)).is_empty());
        let count = pulsar_scenedb::change_journal::DEFAULT_JOURNAL_CAPACITY + 10;
        let children: Vec<Entity> = (0..count).map(|_| object(&mut world, Some(root))).collect();
        assert_eq!(world.children_of(Some(root)), children);
        world.despawn_tree(root);
        assert!(world.descendants_of(None).is_empty());
        assert_eq!(world.query::<&StableId>().count(), 0);
    }
}
