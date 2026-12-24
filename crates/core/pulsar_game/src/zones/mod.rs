//! One world on several servers: each simulates a part of the ground, its
//! **zone**, and what walks out of it goes on in the next one.
//!
//! * [`map`]: which part each zone has.
//! * [`moves`]: how a thing gets from one to another so that no crash loses or
//!   doubles it.
//! * [`links`]: the connections between the servers.
//!
//! See `.agents/MULTIPLAYER_GAME_PLAN.md`.

pub(crate) mod links;
pub(crate) mod map;
pub(crate) mod moves;

/// What the server of a zone hears of another one's.
pub(crate) enum Heard {
    /// It is there.
    Met,
    /// It is not there any more; it may come again.
    Lost,
    Word(moves::Word),
}

/// The way to the servers of the other zones. What is said arrives in order,
/// or that server is [`Heard::Lost`].
pub(crate) trait Wire: Send {
    /// What came since the last call. Never waits.
    fn listen(&mut self) -> Vec<(Zone, Heard)>;
    /// Say something to a server that is there.
    fn say(&mut self, to: Zone, word: moves::Word);
}

pub use map::{Area, MapError, Zone, ZoneMap, MAX_ZONES};
pub use moves::ZoneError;
