//! How many objects are drawn through each rigid frame.
//!
//! The allocator asks only while there are more spaces than slots. An answer
//! is kept until the hierarchy or a frame mark changes, because it is asked
//! again every frame.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use pulsar_scenedb::{Entity, World};

use super::RigidFrame;
use crate::components::{Parent, StableId};
use crate::journal_follower::JournalFollower;

#[derive(Default)]
struct MemberSizes(Mutex<State>);

#[derive(Default)]
struct State {
    follower: JournalFollower,
    sizes: HashMap<Entity, u32>,
}

/// The sizes of one world's rigid frames, as the world is now.
pub(super) struct Sizes<'a> {
    world: &'a World,
    cache: std::sync::Arc<MemberSizes>,
}

impl<'a> Sizes<'a> {
    pub(super) fn of(world: &'a World) -> Self {
        let cache = world.extension::<MemberSizes>();
        {
            let mut state = lock(&cache);
            let State { follower, sizes } = &mut *state;
            let changed = follower.catch_up(
                world,
                |world| {
                    vec![
                        world.open_change_cursor::<StableId>(),
                        world.open_change_cursor::<Parent>(),
                        world.open_change_cursor::<RigidFrame>(),
                    ]
                },
                |_| {},
            );
            if changed {
                sizes.clear();
            }
        }
        Self { world, cache }
    }

    /// `frame` and what is beneath it, down to the next rigid frames: what is
    /// in a nested frame counts for that one.
    pub(super) fn get(&mut self, frame: Entity) -> u32 {
        let world = self.world;
        *lock(&self.cache).sizes.entry(frame).or_insert_with(|| {
            let nested = |entity| world.get::<RigidFrame>(entity).is_some();
            1 + crate::child_index::count_beneath(world, frame, nested)
        })
    }
}

fn lock(cache: &MemberSizes) -> MutexGuard<'_, State> {
    cache.0.lock().unwrap_or_else(|poison| poison.into_inner())
}
