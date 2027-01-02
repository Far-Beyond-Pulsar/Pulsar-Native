//! What moves, and the solid cells it needs around it.
//!
//! A cell that holds something solid ([`super::SolidClassRegistration`]) is in
//! the world where a body is or is going, whether or not anybody looks: a crate
//! at rest far away keeps its floor. Plugins say what moves
//! ([`StreamingBodiesRegistration`]), so the engine names no kind of body.
//!
//! Ground that is still being read is told of as solid things that are
//! coming ([`pulsar_places::coming`]). Whoever moves bodies holds those that
//! would touch it where they are until it is there, and nobody else waits.

use pulsar_places::{coming, Placement};
use pulsar_scenedb::{Entity, World};

pub(super) use pulsar_places::coming::Awaits;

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
    /// Whoever moves them holds those still that would touch what is coming
    /// ([`pulsar_places::coming`]).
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

/// Bodies wait for the ground of these cells now, and for no other. `spaces` are
/// the objects with cells of their own, whether or not one is awaited.
pub(super) fn set_awaited(world: &World, now: &[Awaits], spaces: &[(Entity, Placement)]) {
    coming::set(world, now, spaces);
}

/// For the game, when a level ends: no body waits for its ground any more.
pub fn clear(world: &World) {
    coming::clear(world);
    clear_incomplete(world);
}

#[cfg(test)]
mod tests;
