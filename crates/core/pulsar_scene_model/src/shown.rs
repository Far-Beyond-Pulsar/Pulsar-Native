//! Whether each object is shown: an object is shown when neither it nor any
//! parent of it is hidden ([`Visibility::visible`]).
//!
//! This is the one place the rule is applied. Each object keeps its own flag
//! (levels, undo, saved games and shared sessions read and write only that);
//! what follows from the flags and the hierarchy is derived here, and every
//! reader asks [`is_shown`]. Like the child index, the derivation is kept per
//! world and follows the change journals of [`Visibility`] and [`Parent`]
//! ([`crate::journal_follower`]): it does work only when one of them changed,
//! and then only for what lies under the change, so a level of many objects
//! costs nothing while nothing is hidden or moved in the tree.
//!
//! The renderer reads the result as a GPU row. [`publish`] writes it as the
//! [`NotShown`] marker, whose registration mirrors it
//! (`ObjectHidden`); a host publishes before it flushes
//! the mirror.
//!
//! [`veil`] keeps objects from being drawn and changes nothing else: everyone
//! but the renderer goes on as if they were shown. [`set_aside`] is the same
//! for a view of the editor, which owns its own list: the two never undo each
//! other.
//!
//! A reader that follows change journals watches `Visibility` and `Parent`
//! (the causes) and asks [`is_shown`] again for what depends on them.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, PoisonError};

use pulsar_scenedb::{Entity, World};

use crate::attachments::object_of;
use crate::components::{NotShown, Parent, Visibility};
use crate::journal_follower::{Behind, JournalFollower};

#[derive(Default)]
struct Shown(Mutex<State>);

#[derive(Default)]
struct State {
    follower: JournalFollower,
    tree: Tree,
}

/// The hierarchy and flags as last read, and what follows from them. Objects
/// with no parent, no children and no hidden flag are in none of these.
#[derive(Default)]
struct Tree {
    parents: HashMap<Entity, Entity>,
    children: HashMap<Entity, HashSet<Entity>>,
    /// Hidden by their own flag.
    own: HashSet<Entity>,
    /// Hidden by their own flag or a parent's.
    hidden: HashSet<Entity>,
    /// Not drawn, whatever their flags say ([`veil`]).
    veiled: HashSet<Entity>,
    /// Not drawn while a view of the editor leaves them out ([`set_aside`]).
    aside: HashSet<Entity>,
    /// Whose `hidden`, `veiled` or `aside` changed since the last [`publish`].
    unpublished: HashSet<Entity>,
}

impl Tree {
    /// Take in `entity`'s flag and parent; whether either differs from the
    /// last read. A dead entity has neither.
    fn read(&mut self, world: &World, entity: Entity) -> bool {
        let own = world
            .get::<Visibility>(entity)
            .is_some_and(|visibility| !visibility.visible);
        let own_changed = if own {
            self.own.insert(entity)
        } else {
            self.own.remove(&entity)
        };
        let parent = world.get::<Parent>(entity).map(|parent| parent.0);
        let before = match parent {
            Some(parent) => self.parents.insert(entity, parent),
            None => self.parents.remove(&entity),
        };
        if before != parent {
            if let Some(before) = before {
                if let Some(siblings) = self.children.get_mut(&before) {
                    siblings.remove(&entity);
                    if siblings.is_empty() {
                        self.children.remove(&before);
                    }
                }
            }
            if let Some(parent) = parent {
                self.children.entry(parent).or_default().insert(entity);
            }
        }
        own_changed || before != parent
    }

    /// `roots` and everything under them, each once.
    fn subtrees(&self, roots: Vec<Entity>) -> Vec<Entity> {
        let mut found = roots;
        let mut seen: HashSet<Entity> = found.iter().copied().collect();
        let mut next = 0;
        while next < found.len() {
            if let Some(children) = self.children.get(&found[next]) {
                for &child in children {
                    if seen.insert(child) {
                        found.push(child);
                    }
                }
            }
            next += 1;
        }
        found
    }

    /// Work out `hidden` again for `affected`, each from its parent. Every
    /// object outside `affected` is already right. No recursion, so a deep
    /// hierarchy is no different from a wide one.
    fn settle(&mut self, affected: &[Entity]) {
        let mut pending: HashSet<Entity> = affected.iter().copied().collect();
        let mut chain = Vec::new();
        let mut seen = HashSet::new();
        for &start in affected {
            if !pending.contains(&start) {
                continue;
            }
            chain.clear();
            seen.clear();
            // Up to the nearest ancestor that is already right.
            let mut at = Some(start);
            while let Some(entity) =
                at.filter(|entity| pending.contains(entity) && seen.insert(*entity))
            {
                chain.push(entity);
                at = self.parents.get(&entity).copied();
            }
            // (`at` in `seen` is a parent cycle, which no edit can make.)
            let mut hidden =
                at.is_some_and(|above| !seen.contains(&above) && self.hidden.contains(&above));
            for &entity in chain.iter().rev() {
                pending.remove(&entity);
                hidden |= self.own.contains(&entity);
                let changed = if hidden {
                    self.hidden.insert(entity)
                } else {
                    self.hidden.remove(&entity)
                };
                if changed {
                    self.unpublished.insert(entity);
                }
            }
        }
    }

    /// Read the whole world again.
    fn rebuild(&mut self, world: &World) {
        let before = std::mem::take(self);
        self.unpublished = before.unpublished;
        self.veiled = before.veiled;
        self.aside = before.aside;
        // What was or is marked, to be compared again when publishing.
        self.unpublished.extend(before.hidden);
        self.unpublished
            .extend(world.query::<&NotShown>().map(|(entity, _)| entity));
        for (entity, _) in world.query::<&Visibility>() {
            self.read(world, entity);
        }
        for (entity, _) in world.query::<&Parent>() {
            self.read(world, entity);
        }
        let affected: Vec<Entity> = self
            .own
            .iter()
            .chain(self.parents.keys())
            .copied()
            .collect();
        self.settle(&affected);
    }
}

/// `read` the world's tree, caught up with it.
fn with_tree<R>(world: &World, read: impl FnOnce(&mut Tree) -> R) -> R {
    let shown = world.extension::<Shown>();
    let mut state = shown.0.lock().unwrap_or_else(PoisonError::into_inner);
    let State { follower, tree } = &mut *state;
    follower.catch_up(
        world,
        |world| {
            vec![
                world.open_change_cursor::<Visibility>(),
                world.open_change_cursor::<Parent>(),
            ]
        },
        |behind| match behind {
            Behind::Entities(entities) => {
                let changed: Vec<Entity> = entities
                    .filter(|entity| tree.read(world, *entity))
                    .collect();
                if !changed.is_empty() {
                    let affected = tree.subtrees(changed);
                    tree.settle(&affected);
                }
            }
            Behind::Everything => tree.rebuild(world),
        },
    );
    read(tree)
}

/// Whether `entity` is shown: an object, or a component instance, which is
/// shown with its object.
pub fn is_shown(world: &World, entity: Entity) -> bool {
    let object = object_of(world, entity);
    with_tree(world, |tree| !tree.hidden.contains(&object))
}

/// Do not draw `these` objects any more, and `those` again, from the same frame
/// on: something else stands for them, or they for it. What is under them is
/// drawn as before. It is no change of the level, so nothing saves, undoes or
/// sends it. Whoever veils an object that goes away says so with `those`.
pub fn veil(world: &World, these: &[Entity], those: &[Entity]) {
    with_tree(world, |tree| {
        let new = these.iter().filter(|it| tree.veiled.insert(**it));
        tree.unpublished.extend(new);
        let gone = those.iter().filter(|it| tree.veiled.remove(it));
        tree.unpublished.extend(gone);
    });
}

/// Leave `these` objects out of the picture from the next frame on, in place
/// of the ones left out before: none draws them all again. Like [`veil`] it is
/// no change of the level, and what is under them is drawn as before.
pub fn set_aside(world: &World, these: &[Entity]) {
    with_tree(world, |tree| {
        let these: HashSet<Entity> = these.iter().copied().collect();
        let changed: Vec<Entity> = tree.aside.symmetric_difference(&these).copied().collect();
        tree.unpublished.extend(changed);
        tree.aside = these;
    });
}

/// Whether `entity` is left out of the picture ([`set_aside`]), so that a
/// click in the picture must not find it.
pub fn is_aside(world: &World, entity: Entity) -> bool {
    with_tree(world, |tree| tree.aside.contains(&entity))
}

/// Whether [`publish`] has anything to write. Needs only a shared borrow, so
/// a host takes the write lock only when something changed.
pub fn unpublished(world: &World) -> bool {
    with_tree(world, |tree| !tree.unpublished.is_empty())
}

/// Mark the objects that are not shown ([`NotShown`]) and unmark those that
/// are again, writing only what changed since the last call.
pub fn publish(world: &mut World) {
    let changed: Vec<(Entity, bool)> = with_tree(world, |tree| {
        let (hidden, veiled, aside) = (&tree.hidden, &tree.veiled, &tree.aside);
        let is_marked = |entity| {
            hidden.contains(&entity) || veiled.contains(&entity) || aside.contains(&entity)
        };
        tree.unpublished
            .drain()
            .map(|entity| (entity, is_marked(entity)))
            .collect()
    });
    for (entity, hidden) in changed {
        if !world.is_alive(entity) || world.get::<NotShown>(entity).is_some() == hidden {
            continue;
        }
        if hidden {
            world.insert(entity, NotShown(1));
        } else {
            world.remove::<NotShown>(entity);
        }
    }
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

    fn set(world: &mut World, entity: Entity, visible: bool) {
        world.get_mut::<Visibility>(entity).unwrap().visible = visible;
    }

    fn shown(world: &World, entities: &[Entity]) -> Vec<bool> {
        entities.iter().map(|&e| world.is_shown(e)).collect()
    }

    fn marked(world: &mut World, entities: &[Entity]) -> Vec<bool> {
        publish(world);
        entities
            .iter()
            .map(|&e| world.get::<NotShown>(e).is_some())
            .collect()
    }

    #[test]
    fn a_veiled_object_is_not_drawn_and_counts_as_shown() {
        let mut world = World::new();
        let one = object(&mut world, None);
        let below = object(&mut world, Some(one));
        veil(&world, &[one], &[]);
        assert!(unpublished(&world));
        assert_eq!(marked(&mut world, &[one, below]), [true, false]);
        assert_eq!(shown(&world, &[one, below]), [true, true]);
        // Shown again, but hidden meanwhile.
        set(&mut world, one, false);
        veil(&world, &[below], &[one]);
        assert_eq!(marked(&mut world, &[one, below]), [true, true]);
        set(&mut world, one, true);
        assert_eq!(marked(&mut world, &[one, below]), [false, true]);
    }

    #[test]
    fn a_hidden_parent_hides_everything_under_it_and_flags_are_kept() {
        let mut world = World::new();
        let root = object(&mut world, None);
        let child = object(&mut world, Some(root));
        let grandchild = object(&mut world, Some(child));
        let other = object(&mut world, None);
        let all = [root, child, grandchild, other];
        assert_eq!(shown(&world, &all), [true; 4]);
        assert_eq!(marked(&mut world, &all), [false; 4]);

        set(&mut world, root, false);
        assert_eq!(shown(&world, &all), [false, false, false, true]);
        assert_eq!(marked(&mut world, &all), [true, true, true, false]);
        assert!(
            world.get::<Visibility>(child).unwrap().visible,
            "its own flag"
        );

        set(&mut world, root, true);
        assert_eq!(shown(&world, &all), [true; 4]);
        assert_eq!(marked(&mut world, &all), [false; 4]);
    }

    #[test]
    fn nested_hidden_objects_stay_hidden_until_each_is_shown() {
        let mut world = World::new();
        let root = object(&mut world, None);
        let child = object(&mut world, Some(root));
        let grandchild = object(&mut world, Some(child));
        let all = [root, child, grandchild];
        set(&mut world, child, false);
        set(&mut world, root, false);
        assert_eq!(shown(&world, &all), [false; 3]);
        set(&mut world, root, true);
        assert_eq!(shown(&world, &all), [true, false, false]);
        assert_eq!(marked(&mut world, &all), [false, true, true]);
        set(&mut world, child, true);
        assert_eq!(shown(&world, &all), [true; 3]);
    }

    #[test]
    fn reparenting_moves_a_subtree_in_and_out_of_hiding() {
        let mut world = World::new();
        let hidden = object(&mut world, None);
        let open = object(&mut world, None);
        let child = object(&mut world, Some(open));
        let grandchild = object(&mut world, Some(child));
        let moved = [child, grandchild];
        set(&mut world, hidden, false);
        assert_eq!(shown(&world, &moved), [true; 2]);

        world.reparent(child, Some(hidden)).unwrap();
        assert_eq!(shown(&world, &moved), [false; 2]);
        assert_eq!(marked(&mut world, &moved), [true; 2]);

        world.reparent(child, Some(open)).unwrap();
        assert_eq!(shown(&world, &moved), [true; 2]);
        world.reparent(child, Some(hidden)).unwrap();
        world.reparent(child, None).unwrap();
        assert_eq!(shown(&world, &moved), [true; 2]);
        assert_eq!(marked(&mut world, &moved), [false; 2]);
    }

    #[test]
    fn an_object_spawned_under_a_hidden_parent_is_hidden() {
        let mut world = World::new();
        let root = object(&mut world, None);
        set(&mut world, root, false);
        publish(&mut world);
        let child = object(&mut world, Some(root));
        assert!(!world.is_shown(child));
        assert!(unpublished(&world));
        assert_eq!(marked(&mut world, &[child]), [true]);
        assert!(!unpublished(&world));
    }

    #[test]
    fn despawning_a_hidden_parent_shows_what_is_left() {
        let mut world = World::new();
        let root = object(&mut world, None);
        let child = object(&mut world, Some(root));
        set(&mut world, root, false);
        assert_eq!(marked(&mut world, &[child]), [true]);
        world.despawn(root);
        assert!(world.is_shown(child));
        assert_eq!(marked(&mut world, &[child]), [false]);
    }

    #[test]
    fn a_component_instance_is_shown_with_its_object() {
        let mut world = World::new();
        let root = object(&mut world, None);
        let child = object(&mut world, Some(root));
        let instance = world.spawn();
        world.insert(
            instance,
            crate::attachments::ComponentOwner::new(child, true),
        );
        set(&mut world, root, false);
        assert!(!world.is_shown(instance));
    }

    #[test]
    fn locking_an_object_changes_nothing_shown() {
        let mut world = World::new();
        let root = object(&mut world, None);
        object(&mut world, Some(root));
        publish(&mut world);
        world.get_mut::<Visibility>(root).unwrap().locked = true;
        assert!(!unpublished(&world));
    }

    #[test]
    fn a_deep_hierarchy_needs_no_recursion() {
        let mut world = World::new();
        let root = object(&mut world, None);
        let mut leaf = root;
        for _ in 0..100_000 {
            leaf = object(&mut world, Some(leaf));
        }
        set(&mut world, root, false);
        assert!(!world.is_shown(leaf));
        set(&mut world, root, true);
        assert!(world.is_shown(leaf));
    }

    #[test]
    fn agrees_with_walking_the_parents_after_any_edit() {
        let mut world = World::new();
        let mut objects: Vec<Entity> = Vec::new();
        // A small xorshift: the same edits every run.
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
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
                (0..=2, _) | (_, None) => objects.push(object(&mut world, pick)),
                (3..=5, Some(entity)) => {
                    let visible = random(3) != 0;
                    set(&mut world, entity, visible);
                }
                (6..=7, Some(entity)) => {
                    // A cycle is refused and changes nothing.
                    let _ = world.reparent(entity, other);
                }
                (8, Some(entity)) if random(8) == 0 => {
                    world.despawn_tree(entity);
                    objects.retain(|object| world.is_alive(*object));
                }
                (_, Some(entity)) => {
                    let _ = world.reparent(entity, None);
                }
            }
            if step % 7 != 0 {
                continue;
            }
            publish(&mut world);
            for &entity in &objects {
                let mut at = Some(entity);
                let mut expected = true;
                while let Some(object) = at {
                    expected &= world.get::<Visibility>(object).unwrap().visible;
                    at = world.parent_of(object);
                }
                assert_eq!(world.is_shown(entity), expected, "step {step}");
                assert_eq!(
                    world.get::<NotShown>(entity).is_none(),
                    expected,
                    "step {step}"
                );
            }
        }
    }

    #[test]
    fn rebuilds_after_more_changes_than_the_journal_holds() {
        let mut world = World::new();
        let root = object(&mut world, None);
        set(&mut world, root, false);
        publish(&mut world);
        let count = pulsar_scenedb::change_journal::DEFAULT_JOURNAL_CAPACITY + 10;
        let children: Vec<Entity> = (0..count).map(|_| object(&mut world, Some(root))).collect();
        assert!(marked(&mut world, &children).iter().all(|&hidden| hidden));
        set(&mut world, root, true);
        for _ in 0..count {
            set(&mut world, root, true);
        }
        assert!(marked(&mut world, &children).iter().all(|&hidden| !hidden));
    }

    #[test]
    fn what_is_left_out_is_not_drawn_and_a_veil_does_not_bring_it_back() {
        let mut world = World::new();
        let a = object(&mut world, None);
        let b = object(&mut world, None);
        set_aside(&world, &[a, b]);
        assert_eq!(marked(&mut world, &[a, b]), [true, true]);
        assert!(is_aside(&world, a) && world.is_shown(a));
        // Another owner's veil and unveil leave the list alone.
        veil(&world, &[a], &[]);
        veil(&world, &[], &[a]);
        assert_eq!(marked(&mut world, &[a, b]), [true, true]);
        set_aside(&world, &[b]);
        assert_eq!(marked(&mut world, &[a, b]), [false, true]);
        set_aside(&world, &[]);
        assert_eq!(marked(&mut world, &[a, b]), [false, false]);
    }
}
