//! Ground that a world is still reading, which things that move wait for.
//!
//! Whoever reads a level in parts says here which boxes are on their way
//! ([`set`]). `pulsar_solids` gives them to whoever moves things as a source of
//! solid things that are coming, so neither side depends on the other.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pulsar_scenedb::{Entity, World};

use crate::{ChangeLog, Placement, Region};

/// A cell that is waited for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Awaits {
    /// The same for the same cell, wherever it is.
    pub cell: usize,
    pub place: Region,
    /// The object it goes with, of a cell in a space of its own.
    pub with: Option<Entity>,
}

/// The cells of one world that are waited for. A world has one from the first
/// of them, or of its spaces that move, until it is [cleared](clear): whoever
/// keeps ground reads all of it again when a source comes or goes. Before that
/// there is none, since the first source says that what is solid in the level
/// is known.
#[derive(Default)]
pub struct ComingGround(Mutex<State>);

#[derive(Default)]
struct State {
    /// The level has one.
    is_there: bool,
    places: Vec<Awaits>,
    /// The objects with cells of their own, and where they are.
    spaces: Vec<(Entity, Placement)>,
    changes: ChangeLog,
}

impl ComingGround {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Where something began to wait, or waits no more.
    pub fn changes(&self, cursor: u64, out: &mut Vec<Region>) -> u64 {
        self.state().changes.since(cursor, out)
    }

    /// Adds every box that is waited for.
    pub fn places(&self, out: &mut Vec<Region>) {
        out.extend(self.state().places.iter().map(|it| it.place));
    }

    /// The box around all of them.
    pub fn bounds(&self) -> Option<Region> {
        let state = self.state();
        let places = state.places.iter().map(|it| it.place);
        places.reduce(|a, b| Region {
            min: a.min.min(b.min),
            max: a.max.max(b.max),
        })
    }

    /// Adds the objects with cells of their own, and where they are.
    pub fn spaces(&self, out: &mut Vec<(Entity, Placement)>) {
        out.extend_from_slice(&self.state().spaces);
    }

    /// The object the box `place` goes with.
    pub fn comes_with(&self, place: &Region) -> Option<Entity> {
        let state = self.state();
        state.places.iter().find(|it| it.place == *place)?.with
    }
}

/// The world's, beside it.
#[derive(Default)]
struct Shared(Arc<ComingGround>);

/// The coming ground of `world`, if it has one. It is the same allocation for
/// as long as the world lives.
pub fn ground(world: &World) -> Option<Arc<ComingGround>> {
    let shared = world.extension::<Shared>();
    let is_there = shared.0.state().is_there;
    is_there.then(|| Arc::clone(&shared.0))
}

/// These cells are waited for now, and no other. `spaces` are the objects with
/// cells of their own, whether or not one is awaited.
pub fn set(world: &World, now: &[Awaits], spaces: &[(Entity, Placement)]) {
    let shared = world.extension::<Shared>();
    let state = &mut *shared.0.state();
    state.is_there |= !(now.is_empty() && spaces.is_empty());
    state.spaces.clear();
    state.spaces.extend_from_slice(spaces);
    if state.places == now {
        return;
    }
    // A cell that goes with its space is the same one, wherever that is.
    let other = |cell: usize, of: &[Awaits]| of.iter().all(|it| it.cell != cell);
    for it in &state.places {
        if other(it.cell, now) {
            state.changes.push(it.place);
        }
    }
    for it in now {
        if other(it.cell, &state.places) {
            state.changes.push(it.place);
        }
    }
    state.places.clear();
    state.places.extend_from_slice(now);
}

/// Nothing is waited for any more, and the world has no coming ground.
pub fn clear(world: &World) {
    set(world, &[], &[]);
    world.extension::<Shared>().0.state().is_there = false;
}
