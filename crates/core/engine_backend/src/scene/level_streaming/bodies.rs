//! What moves, and the solid cells it needs around it.
//!
//! A cell that holds something solid ([`super::SolidClassRegistration`]) is in
//! the world where a body is or is going, whether or not anybody looks: a crate
//! at rest far away keeps its floor. Plugins say what moves
//! ([`StreamingBodiesRegistration`]), so the engine names no kind of body.

use pulsar_scenedb::stream::Body;
use pulsar_scenedb::World;

use super::grid::LEVEL;

/// Something that falls or walks, and so needs what is solid around it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamingBody {
    /// In the world, metres.
    pub position: [f64; 3],
    /// Metres a second.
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

/// Every body of `world`, for the grid.
pub(super) fn bodies_of(world: &World) -> Vec<Body> {
    profiling::profile_scope!("level_streaming::bodies");
    let mut bodies = Vec::new();
    for registration in pulsar_plugins::registered::<StreamingBodiesRegistration>() {
        (registration.bodies)(world, &mut bodies);
    }
    let body = |body: StreamingBody| Body {
        frame: LEVEL,
        position: body.position,
        velocity: body.velocity,
        radius: body.radius,
    };
    bodies.into_iter().map(body).collect()
}
