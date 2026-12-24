//! Play-mode validation for `Movability`: warn when an
//! object authored `Static` or `Stationary` has its `Transform` written.
//!
//! Passes cache what they derive from such an object (shadow pages, ray
//! tracing instances, uploads), so a runtime move is a bug in whatever caused
//! it. [`MotionGate`](pulsar_scene_model::motion::MotionGate) refuses the moves
//! scripts make; this catches the rest (physics, editor tools, native code),
//! which the gate never sees. The editor is allowed to move anything, so the
//! play-mode loop owns a watch and the editor loop does not.

use std::collections::HashSet;

use crate::components::MovabilityReader;
use pulsar_scene_model::Transform;
use pulsar_scenedb::{ChangeRead, ComponentChangeKind, Entity, World};

/// Polls after which an object free to move is asked again: one made fixed while
/// it moves is still found.
const ASK_AGAIN: u32 = 64;

/// Reads `Transform` changes from SceneDB's change journal (its own cursor, so
/// no other reader is affected) and reports each fixed object that moved, once.
pub struct StaticMoveWatch {
    cursor: pulsar_scenedb::ChangeCursor,
    reported: HashSet<Entity>,
    /// By entity index, the object last seen free to move. In a crowd the same
    /// thousands move every tick, and each answer is read off every instance
    /// the object has.
    free: Vec<Option<Entity>>,
    polls: u32,
    scratch: Vec<pulsar_scenedb::ComponentChange>,
}

impl StaticMoveWatch {
    /// Start watching from now: moves made before this call are not reported.
    pub fn new(world: &World) -> Self {
        Self {
            // Coalesced: it only asks which objects moved, so a long shared-write
            // drag cannot overflow the journal.
            cursor: world.open_change_cursor_coalesced::<Transform>(),
            reported: HashSet::new(),
            free: Vec::new(),
            polls: 0,
            scratch: Vec::new(),
        }
    }

    /// Check every `Transform` write since the last poll. Returns the fixed
    /// objects that moved for the first time (each is also logged as a
    /// warning); an object is reported once per watch, not once per frame.
    pub fn poll(&mut self, world: &World) -> Vec<Entity> {
        self.scratch.clear();
        if world.read_changes(&mut self.cursor, &mut self.scratch) == ChangeRead::Overflowed {
            // Entries were evicted unread; nothing to attribute. Carry on from
            // the newest entry rather than guess.
            return Vec::new();
        }
        self.polls += 1;
        if self.polls.is_multiple_of(ASK_AGAIN) {
            self.free.clear();
        }
        let mut moved = Vec::new();
        let authored = MovabilityReader::new();
        for change in &self.scratch {
            if change.kind != ComponentChangeKind::Mutated {
                continue;
            }
            let at = change.entity.index() as usize;
            if self.free.get(at) == Some(&Some(change.entity)) {
                continue;
            }
            // An object is fixed when it, or any of its mesh or light instances,
            // authors a movability that cannot move.
            let fixed = authored.read(world, change.entity);
            let Some(movability) = fixed.filter(|movability| !movability.can_move()) else {
                if self.free.len() <= at {
                    self.free.resize(at + 1, None);
                }
                self.free[at] = Some(change.entity);
                continue;
            };
            if !self.reported.insert(change.entity) {
                continue;
            }
            tracing::warn!(
                entity = ?change.entity,
                ?movability,
                "a {movability:?} object was moved at runtime; passes may have cached its transform \
                 (mark it Movable if it is meant to move)"
            );
            moved.push(change.entity);
        }
        // A despawned entity can be reused; forget it so a later occupant is judged fresh.
        self.reported.retain(|entity| world.is_alive(*entity));
        moved
    }
}

// They place Helio's `Movability` on the object, which only a renderer build reads.
#[cfg(all(test, feature = "gpu"))]
mod tests {
    use super::*;
    use helio::Movability;

    fn object(world: &mut World, movability: Movability) -> Entity {
        let e = world.spawn();
        world.insert(e, Transform::default());
        world.insert(e, movability);
        e
    }

    fn nudge(world: &mut World, e: Entity) {
        world.get_mut::<Transform>(e).unwrap().get_mut().position[0] += 1.0;
    }

    #[test]
    fn fixed_objects_are_reported_once_and_movable_ones_never() {
        let mut world = World::new();
        let fixed = object(&mut world, Movability::Static);
        let stationary = object(&mut world, Movability::Stationary);
        let movable = object(&mut world, Movability::Movable);
        let mut watch = StaticMoveWatch::new(&world);

        assert!(watch.poll(&world).is_empty(), "nothing moved yet");

        nudge(&mut world, fixed);
        nudge(&mut world, stationary);
        nudge(&mut world, movable);
        let mut moved = watch.poll(&world);
        moved.sort_by_key(|e| e.index());
        assert_eq!(moved, vec![fixed, stationary]);

        nudge(&mut world, fixed);
        assert!(watch.poll(&world).is_empty(), "already reported");
    }

    #[test]
    fn reads_and_objects_without_movability_are_ignored() {
        let mut world = World::new();
        let fixed = object(&mut world, Movability::Static);
        let unmarked = world.spawn();
        world.insert(unmarked, Transform::default());
        let mut watch = StaticMoveWatch::new(&world);

        let _ = world.get_mut::<Transform>(fixed).unwrap().load().position; // borrow, no write
        nudge(&mut world, unmarked);
        assert!(watch.poll(&world).is_empty());
    }

    /// An overflowed journal reports nothing it cannot attribute, then the
    /// watch carries on from the newest entry.
    #[test]
    fn an_overflow_skips_the_evicted_moves_and_carries_on() {
        let mut world = World::new();
        let fixed = object(&mut world, Movability::Static);
        let movable = object(&mut world, Movability::Movable);
        let mut watch = StaticMoveWatch::new(&world);

        for _ in 0..=pulsar_scenedb::change_journal::DEFAULT_JOURNAL_CAPACITY {
            nudge(&mut world, movable);
        }
        nudge(&mut world, fixed);
        assert!(
            watch.poll(&world).is_empty(),
            "overflowed: nothing attributed"
        );

        nudge(&mut world, fixed);
        assert_eq!(watch.poll(&world), vec![fixed]);
    }

    #[test]
    fn an_object_made_fixed_while_it_moves_is_found() {
        let mut world = World::new();
        let object = object(&mut world, Movability::Movable);
        let mut watch = StaticMoveWatch::new(&world);
        nudge(&mut world, object);
        assert!(watch.poll(&world).is_empty());
        world.insert(object, Movability::Static);
        let found = (0..ASK_AGAIN).any(|_| {
            nudge(&mut world, object);
            watch.poll(&world) == vec![object]
        });
        assert!(found);
    }

    /// A watch handed a replacement world (a level load) follows the new
    /// world from its next poll on.
    #[test]
    fn a_replaced_world_is_followed_from_the_next_poll() {
        let mut world = World::new();
        object(&mut world, Movability::Static);
        let mut watch = StaticMoveWatch::new(&world);

        let mut replacement = World::new();
        let fixed = object(&mut replacement, Movability::Static);
        assert!(
            watch.poll(&replacement).is_empty(),
            "rebinds to the new world"
        );
        nudge(&mut replacement, fixed);
        assert_eq!(watch.poll(&replacement), vec![fixed]);
    }

    /// A component that authors its object's movability, as a plugin's
    /// (a mesh, a light) does through `MovabilityRegistration`.
    struct AuthoredMovability(crate::components::ObjectMovability);

    inventory::submit! {
        crate::components::MovabilityRegistration {
            origin: pulsar_plugins::engine_origin!(),
            name: "test.authored_movability",
            of: |world, instance| world.get::<AuthoredMovability>(instance).map(|authored| authored.0),
        }
    }

    /// The movability its component instances author fixes an object; one
    /// movable instance does not free it.
    #[test]
    fn an_object_is_fixed_through_its_component_instances() {
        use crate::components::ObjectMovability;
        let mut world = World::new();
        let attach = |world: &mut World, object, movability| {
            let instance = pulsar_scene_model::attachments::spawn_instance(
                world,
                object,
                pulsar_scene_model::NewInstance::new("AuthoredMovability"),
            )
            .unwrap();
            world.insert(instance, AuthoredMovability(movability));
        };
        let object = world.spawn();
        world.insert(object, Transform::default());
        attach(&mut world, object, ObjectMovability::Static);
        attach(&mut world, object, ObjectMovability::Movable);
        let free = world.spawn();
        world.insert(free, Transform::default());
        attach(&mut world, free, ObjectMovability::Movable);
        let mut watch = StaticMoveWatch::new(&world);

        nudge(&mut world, object);
        nudge(&mut world, free);
        assert_eq!(watch.poll(&world), vec![object]);
    }
}
