//! One world on several servers: each simulates a part of the ground, its
//! **zone**, and what walks out of it goes on in the next one.
//!
//! * [`map`]: which part each zone has.
//! * [`directory`]: the same for a world whose borders change.
//! * [`director`]: who decides about those; [`office`]: that one at work;
//!   [`desk`]: the others' line to it; [`world`]: the file they all read.
//! * [`moves`]: how a thing gets from one to another so that no crash loses or
//!   doubles it.
//! * [`folders`]: what of a level things of several zones are in.
//! * [`links`]: the connections between the servers.
//!
//! See `docs/public/docs/engine-dev/multiplayer/multiplayer-game.md`.

pub(crate) mod desk;
pub(crate) mod director;
pub(crate) mod directory;
pub(crate) mod folders;
pub(crate) mod links;
pub(crate) mod map;
pub(crate) mod moves;
pub(crate) mod office;
pub(crate) mod says;
#[cfg(test)]
pub(crate) mod test_random;
pub(crate) mod world;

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
