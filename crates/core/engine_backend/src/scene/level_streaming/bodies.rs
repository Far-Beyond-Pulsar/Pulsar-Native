//! What moves, and the solid cells it needs around it.
//!
//! A cell that holds something solid ([`super::SolidClassRegistration`]) is in
//! the world where a body is or is going, whether or not anybody looks: a crate
//! at rest far away keeps its floor. Plugins say what moves
//! ([`StreamingBodiesRegistration`]), so the engine names no kind of body.
//!
//! Ground that is still being read is told of as solid things that are
//! [coming](SolidSource::all_coming). Whoever moves bodies holds those that would
//! touch it where they are until it is there, and nobody else waits.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pulsar_scenedb::{Entity, World};
use pulsar_solids::{
    ChangeLog, ColumnArea, PlacedSource, Placement, Region, SolidColumns, SolidSource,
    SolidsRegistration,
};

use crate::scene::content::clear_incomplete;

/// Something that falls or walks, and so needs what is solid around it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamingBody {
    /// In the world, metres.
    pub position: [f64; 3],
    /// Metres a second, in the world or over the ground it stands on.
    pub velocity: [f64; 3],
    /// How far its shape goes from `position`, in metres.
    pub radius: f64,
}

/// A plugin's bodies ([`StreamingBody`]).
pub struct StreamingBodiesRegistration {
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    /// Adds the bodies of the world that may move by themselves, those at rest
    /// too. Asked every tick of a streaming level that has something solid.
    /// Whoever moves them holds those still that would touch what is
    /// [coming](SolidSource::all_coming).
    pub bodies: fn(&World, &mut Vec<StreamingBody>),
}

impl pulsar_plugins::Contribution for StreamingBodiesRegistration {
    const CATEGORY: &'static str = "level.streaming_bodies";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(StreamingBodiesRegistration);

/// Every body of `world`.
pub(super) fn bodies_of(world: &World) -> Vec<StreamingBody> {
    profiling::profile_scope!("level_streaming::bodies");
    let mut bodies = Vec::new();
    for registration in pulsar_plugins::registered::<StreamingBodiesRegistration>() {
        (registration.bodies)(world, &mut bodies);
    }
    bodies
}

/// The solid parts of the cells that bodies wait for. A level has one from the
/// first of them, or of its spaces that move, until it ends: whoever keeps ground
/// reads all of it again when a source comes or goes. Before that there is none,
/// since the first source says that what is solid in the level is known.
#[derive(Default)]
struct Awaited(Mutex<State>);

/// A cell that bodies wait for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Awaits {
    pub cell: usize,
    pub place: Region,
    /// The object it goes with, of a cell in a space of its own.
    pub with: Option<Entity>,
}

#[derive(Default)]
struct State {
    /// The level has one.
    is_there: bool,
    places: Vec<Awaits>,
    /// The objects with cells of their own, and where they are.
    spaces: Vec<(Entity, Placement)>,
    changes: ChangeLog,
}

impl Awaited {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl SolidSource for Awaited {
    /// Its things are components with colliders of their own once it is there.
    /// What is out of the world is known by nobody else either.
    fn columns(&self, _: &ColumnArea, _: &mut SolidColumns) -> bool {
        true
    }

    /// Where bodies began to wait, or wait no more.
    fn changes(&self, cursor: u64, out: &mut Vec<Region>) -> u64 {
        self.state().changes.since(cursor, out)
    }

    fn coming(&self) -> Option<Region> {
        let state = self.state();
        let places = state.places.iter().map(|it| it.place);
        places.reduce(|a, b| Region {
            min: a.min.min(b.min),
            max: a.max.max(b.max),
        })
    }

    fn all_coming(&self, out: &mut Vec<Region>) {
        out.extend(self.state().places.iter().map(|it| it.place));
    }

    fn spaces(&self, out: &mut Vec<(Entity, Placement)>) {
        out.extend_from_slice(&self.state().spaces);
    }

    fn comes_with(&self, place: &Region) -> Option<Entity> {
        let state = self.state();
        state.places.iter().find(|it| it.place == *place)?.with
    }
}

/// The world's, beside it.
#[derive(Default)]
struct Shared(Arc<Awaited>);

pulsar_plugins::inventory::submit! {
    SolidsRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "level_streaming.awaited",
        sources: |world, out| {
            let shared = world.extension::<Shared>();
            if shared.0.state().is_there {
                out.push(PlacedSource {
                    id: 0,
                    of: None,
                    source: shared.0.clone(),
                });
            }
        },
    }
}

/// Bodies wait for the ground of these cells now, and for no other. `spaces` are
/// the objects with cells of their own, whether or not one is awaited.
pub(super) fn set_awaited(world: &World, now: &[Awaits], spaces: &[(Entity, Placement)]) {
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

/// For the game, when a level ends: no body waits for its ground any more.
pub fn clear(world: &World) {
    set_awaited(world, &[], &[]);
    world.extension::<Shared>().0.state().is_there = false;
    clear_incomplete(world);
}

#[cfg(test)]
mod tests;
