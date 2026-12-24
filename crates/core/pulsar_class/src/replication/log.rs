//! What a component keeps that grows without end, like the edits of a
//! terrain: too much to say again whenever it does, so players are told what
//! is new, in order, wherever they are. Who joins late is told all of it.
//!
//! The component's crate says what is new and takes it in; how it travels is
//! `pulsar_game::net`'s.

use std::any::Any;

use pulsar_scenedb::{Entity, World};

/// Most bytes one piece of a log has.
pub const MAX_PIECE: usize = 48 * 1024;

/// What was told of the logs of one kind, as their crate remembers it.
/// `None`: nothing yet.
pub type Told = Option<Box<dyn Any + Send + Sync>>;

/// The logs of one kind of component.
pub struct ReplicatedLogRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// The class of the component.
    pub class: &'static str,
    /// Hand `say` what the logs in the world have that was not told, piece by
    /// piece with the component it is of, and note in `told` that it is.
    /// Players have the level, so what it came with need not be said. Asked
    /// at every send, so it does no work while nothing is new.
    pub news: fn(&World, told: &mut Told, say: &mut dyn FnMut(Entity, Vec<u8>)),
    /// Take in a piece on a player's machine. They come in the order they
    /// were said.
    pub hear: fn(&mut World, Entity, piece: &[u8]) -> Result<(), String>,
}

impl pulsar_plugins::Contribution for ReplicatedLogRegistration {
    const CATEGORY: &'static str = "class.replicated_logs";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.class.to_string()
    }
}

pulsar_plugins::registration!(ReplicatedLogRegistration);

/// Every kind of log there is.
pub fn logs() -> impl Iterator<Item = &'static ReplicatedLogRegistration> {
    pulsar_plugins::registered::<ReplicatedLogRegistration>().into_iter()
}
