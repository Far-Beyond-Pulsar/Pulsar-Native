//! What moves, and the solid cells it needs around it.
//!
//! A cell that holds something solid ([`super::SolidClassRegistration`]) is in
//! the world where a body is or is going, whether or not anybody looks: a crate
//! at rest far away keeps its floor. Plugins say what moves
//! ([`StreamingBodiesRegistration`]), so the engine names no kind of body.
//!
//! Ground that is still being read is told of as a solid thing that is
//! [coming](SolidSource::coming). Whoever moves bodies holds those that would
//! touch it where they are until it is there, and nobody else waits.

use std::sync::{Arc, Mutex, PoisonError};

use pulsar_scenedb::World;
use pulsar_solids::{
    ColumnArea, PlacedSource, Region, SolidColumns, SolidSource, SolidsRegistration,
};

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
    /// [coming](SolidSource::coming).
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

/// The solid part of a cell that is being read.
struct Awaited(Region);

impl SolidSource for Awaited {
    /// Its things are components with colliders of their own once it is there.
    /// What is out of the world is known by nobody else either.
    fn columns(&self, _: &ColumnArea, _: &mut SolidColumns) -> bool {
        true
    }

    fn changes(&self, _: u64, _: &mut Vec<Region>) -> u64 {
        1
    }

    fn coming(&self) -> Option<Region> {
        Some(self.0)
    }
}

/// What bodies wait for, by the number of its cell, beside the world.
#[derive(Default)]
struct Shared(Mutex<Vec<(usize, Arc<Awaited>)>>);

pulsar_plugins::inventory::submit! {
    SolidsRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "level_streaming.awaited",
        sources: |world, out| {
            let shared = world.extension::<Shared>();
            let awaited = shared.0.lock().unwrap_or_else(PoisonError::into_inner);
            out.extend(awaited.iter().map(|(cell, ground)| PlacedSource {
                id: *cell as u64,
                of: None,
                source: ground.clone(),
            }));
        },
    }
}

/// Bodies wait for the ground of these cells now, and for no other.
pub(super) fn set_awaited(world: &World, cells: Vec<(usize, Region)>) {
    let shared = world.extension::<Shared>();
    let mut awaited = shared.0.lock().unwrap_or_else(PoisonError::into_inner);
    // One that a reader has does not change: it belongs to what else that
    // reader was told in the same tick.
    let ground = |(cell, place): (usize, Region)| {
        let known = awaited
            .iter()
            .find(|(of, ground)| *of == cell && ground.0 == place);
        known
            .cloned()
            .unwrap_or_else(|| (cell, Arc::new(Awaited(place))))
    };
    let now: Vec<_> = cells.into_iter().map(ground).collect();
    *awaited = now;
}

/// For the game, when a level ends: no body waits for its ground any more.
pub fn clear(world: &World) {
    set_awaited(world, Vec::new());
}

#[cfg(test)]
mod tests;
