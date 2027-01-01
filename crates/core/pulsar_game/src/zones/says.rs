//! What the servers of a world and its director ([`super::director`]) say to
//! each other.

use bincode::{Decode, Encode};

/// A server, by the number it gave itself when it started.
pub(crate) type ServerId = u32;

/// What a server says to the director.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(crate) enum ServerSays {
    /// The first thing: where the others find it, and the zone it has or, if
    /// not `has`, is about to have, when it spoke with a director before.
    Hello {
        address: String,
        zone: Option<u16>,
        has: bool,
    },
    /// It has the zone's store and the world in it.
    Has(u16),
    Report(Report),
    /// Of a gateway, about once a second.
    Gateway(GatewayLoad),
    /// It has no zone: it gave it back, or could not take it.
    Rests {
        why: String,
    },
    /// It was to give its zone back if that had nothing, and it has something.
    Stays,
    /// It wants to stop, and waits for [`DirectorSays::Stop`].
    Leaves,
}

/// How a server and its zone do, about once a second.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
pub(crate) struct Report {
    pub zone: u16,
    /// Of the directory it goes by.
    pub version: u64,
    /// How much of the time it has for a tick it needs.
    pub load: f32,
    pub players: u32,
    pub objects: u32,
    /// The zones that have not said they have all that goes there.
    pub waits_for: Vec<u16>,
    /// What is on its way to other zones or waits for them, and how much that is.
    pub parcels: u32,
    pub parcel_bytes: u64,
    /// Zones that so much waits for that nothing more goes there.
    pub full: u32,
    /// Zones from which something came that it cannot read.
    pub unread: u32,
    /// Parcels for this zone that never came.
    pub lost: u64,
    /// Connections it refused: another version or other content, or no server
    /// of this world.
    pub refused: u64,
    /// It has nothing that belongs to a zone, neither in the world nor kept.
    pub empty: bool,
    /// It would be, but the store of the first zone is not known to have all that
    /// is in its logs.
    pub logs_wait: bool,
    /// Where it could be split: across x, where, and whether what is above goes.
    pub line: Option<(bool, f64, bool)>,
}

/// What the players of a gateway have to take.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub(crate) struct GatewayLoad {
    /// Bytes of reliable messages that have not arrived, for all its players
    /// and for the one with the most.
    pub queued_bytes: u64,
    pub most_queued_bytes: u64,
    /// Players it did not let in.
    pub turned_away: u64,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(crate) enum DirectorSays {
    /// A [`Directory`], as text.
    Directory(String),
    Take(u16),
    /// Close the store of the zone, after a last cut. `empty`: only if it has
    /// nothing.
    GiveBack {
        empty: bool,
    },
    Stop,
}
