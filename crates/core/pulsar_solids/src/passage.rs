//! Going through a passage.
//!
//! What moves things (physics) finds the passage a move went through
//! ([`entered`](crate::entered)) and puts the mover where it comes out. It then
//! tells whoever registered a [`CrossingRegistration`] ([`crossed`]): a
//! character turns its view, a portal tells its scripts.

use pulsar_events::EventHub;
use pulsar_scenedb::{Entity, World};

use crate::Passage;

/// Something that went through a passage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Crossing {
    /// The object that went through.
    pub traveller: Entity,
    pub passage: Passage,
}

/// What a plugin does when something went through a passage.
pub struct CrossingRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    /// Asked on the game thread, after the traveller was moved.
    pub crossed: fn(&mut World, &EventHub, &Crossing),
}

impl pulsar_plugins::Contribution for CrossingRegistration {
    const CATEGORY: &'static str = "scene.crossings";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(CrossingRegistration);

/// Tells every registered plugin of `crossing`.
pub fn crossed(world: &mut World, events: &EventHub, crossing: &Crossing) {
    for registration in pulsar_plugins::registered::<CrossingRegistration>() {
        (registration.crossed)(world, events, crossing);
    }
}
