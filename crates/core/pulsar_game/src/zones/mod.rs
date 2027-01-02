//! One world on several servers: each simulates a part of the ground, its
//! **zone**, and what walks out of it goes on in the next one.
//!
//! * [`map`]: which part each zone has.
//! * [`directory`]: the same for a world whose borders change.
//! * [`director`]: who decides about those; [`office`]: that one at work;
//!   [`desk`]: the others' line to it; [`world`]: the file they all read.
//! * [`moves`]: how a thing gets from one to another so that no crash loses or
//!   doubles it.
//! * [`search`]: whether a player is anywhere, when a zone lost its store.
//! * [`folders`]: what of a level things of several zones are in.
//! * [`grounds`]: whether a thing is on a moving frame, which has zones of its own.
//! * [`links`]: the connections between the servers.
//! * [`runs`]: whether two servers run the same game.
//!
//! See `docs/public/docs/engine-dev/multiplayer/multiplayer-game.md`.

pub(crate) mod desk;
pub(crate) mod director;
pub(crate) mod directory;
pub(crate) mod folders;
pub(crate) mod grounds;
pub(crate) mod links;
pub(crate) mod map;
pub(crate) mod moves;
pub(crate) mod office;
pub(crate) mod runs;
pub(crate) mod says;
pub(crate) mod search;
#[cfg(test)]
pub(crate) mod test_random;
mod view;
pub(crate) mod world;

/// What the server of a zone hears of another one's.
pub(crate) enum Heard {
    /// It is there.
    Met,
    /// It is not there any more; it may come again.
    Lost,
    Word(moves::Word),
}

/// What the server of a zone hears of a gateway's about logs.
pub(crate) enum GatewayHeard {
    /// It is not there any more; it may come again.
    Lost,
    Says(Says),
}

/// The way to the servers of the other zones. What is said arrives in order,
/// or that server is [`Heard::Lost`].
pub(crate) trait Wire: Send {
    /// What came since the last call. Never waits.
    fn listen(&mut self) -> Vec<(Zone, Heard)>;
    /// Say something to a server that is there.
    fn say(&mut self, to: Zone, word: moves::Word);
    /// The same as [`listen`](Self::listen), of the gateways: they follow the
    /// logs too.
    fn listen_to_gateways(&mut self) -> Vec<(u8, GatewayHeard)> {
        Vec::new()
    }
    fn say_to_gateway(&mut self, _to: u8, _says: Says) {}
    /// Connections refused since it began.
    fn refused(&self) -> u64 {
        0
    }
}

use crate::logs::rules::Says;

pub use map::{Area, MapError, Zone, ZoneMap, MAX_ZONES};

/// The JSON Schema of a `--zones` file: a map that stays, or a world whose
/// borders change.
#[cfg(feature = "schema")]
pub fn file_schema() -> schemars::Schema {
    #[derive(schemars::JsonSchema)]
    #[serde(untagged)]
    #[schemars(title = "zones.json")]
    #[allow(dead_code)]
    enum ZonesFile {
        Stays(map::File),
        Changes(world::WorldFile),
    }
    schemars::schema_for!(ZonesFile)
}
pub use moves::ZoneError;
pub use view::{view, ZoneBox, ZoneView};
