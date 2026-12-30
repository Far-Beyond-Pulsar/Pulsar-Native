//! What is in something without being under it in the hierarchy.
//!
//! The crew and the loose cargo of a ship are objects of their own, and still
//! go where the ship goes. Whoever divides the world among servers, or sends a
//! thing elsewhere, asks here what goes with it. Whoever owns rooms that move
//! answers through a [`RoomsRegistration`] of its plugin's root, so nobody has
//! to know what kind of room it is.

use pulsar_scenedb::{Entity, World};

/// What an object is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Aboard {
    /// The object whose room it is.
    pub of: Entity,
    /// It is in the doorway: what was in the room is still in it, and what was
    /// not is not.
    pub leaving: bool,
}

/// The rooms of one plugin, as they are in the world that is asked about.
pub trait Rooms {
    /// What `object` itself is in; not what the object it is under is in. A room
    /// in a room is in the outer one, and never the other way round.
    fn around(&self, world: &World, object: Entity) -> Option<Aboard>;

    /// Add every object that is in a room.
    fn all_aboard(&self, world: &World, out: &mut Vec<Entity>);
}

/// A plugin's rooms.
pub struct RoomsRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    /// The rooms there are now; `None`: the world has none, which must be cheap
    /// to find out.
    pub rooms: fn(&World) -> Option<Box<dyn Rooms>>,
}

impl pulsar_plugins::Contribution for RoomsRegistration {
    const CATEGORY: &'static str = "scene.rooms";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(RoomsRegistration);

/// Every plugin's rooms in `world`.
pub fn rooms(world: &World) -> Vec<Box<dyn Rooms>> {
    pulsar_plugins::registered::<RoomsRegistration>()
        .filter_map(|registration| (registration.rooms)(world))
        .collect()
}
