//! Replication of a world to many players, by grid cell.
//!
//! No copy of the world is kept per player. Space is cut into cells; a cell
//! owns *segments* of [`SLOTS`] objects. One thread, the [`Publisher`], writes
//! a new *version* of each segment that changed; any other thread reads
//! versions without a lock and refuses one that was overwritten while it read
//! ([`Arena`]). A segment keeps its last [`HISTORY`] versions and then
//! overwrites the oldest, so memory does not grow with players or with time.
//!
//! ```text
//! game thread      Publisher: place, update, remove; publish(tick) -> changes
//!                        |  versions, lock-free          |  changes, by message
//! network thread   Fanout: begin(tick, changes)    which segments are where
//!                  Viewer::select                  what each player is due
//!                  Fanout::encode                  each (segment, baseline) once
//!                  Viewer::pack                    shared blocks -> datagrams
//! client           Mirror: read(datagram), acknowledge
//! ```
//!
//! * A *block* takes a segment from a version the player acknowledged to the
//!   current one. Its bytes depend on those two versions only, so every player
//!   who needs the same step gets the same bytes, encoded once.
//! * Nothing is sent again as such: a lost block is replaced by the next one,
//!   built on the last acknowledged version. A player who falls more than the
//!   history behind gets the segment whole.
//! * A player holds only what it is subscribed to: the segments in range, the
//!   version acknowledged of each, and which objects it was told about.
//! * Near segments go at the full rate and far ones at a fraction of it. Under
//!   the byte budget the longest overdue go first, so none starves.
//! * What objects say of themselves besides ([`Value`]) goes the same way: each
//!   segment has a set of values with versions of its own. Two more sets belong
//!   to no segment: what every player gets, and what one player alone may see.
//! * Positions are whole steps relative to the cell, so they are as exact far
//!   from the origin as near it.
//!
//! Datagrams may be lost but must arrive in order (a late one is dropped by
//! the transport), which is what `pulsar_net::game` gives.

mod arena;
mod bits;
mod block;
mod fanout;
mod grid;
mod mirror;
mod publisher;
mod values;
mod viewer;

pub use arena::Arena;
pub use fanout::{Fanout, Range};
pub use grid::{Cell, Layout};
pub use mirror::{Ack, Mirror, Said};
pub use publisher::{Change, Place, Publisher};
pub use values::{Audience, Value};
pub use viewer::{Budget, Parcel, Viewer};

/// Objects in one segment.
pub const SLOTS: usize = 8;
/// Versions of a segment that can be built on: about a second at 30 Hz.
pub const HISTORY: u32 = 32;
/// Most segments in a world.
pub const MAX_SEGMENTS: usize = 1 << 17;
/// In a datagram, a block of a segment's state goes by the segment's number,
/// and one of its values by that number plus this.
const VALUES: u32 = MAX_SEGMENTS as u32;
/// The values every player gets, and those only this one does.
const SHARED: u32 = 2 * VALUES;
const OWN: u32 = SHARED + 1;

/// The objects of a segment at one version. Id 0 is an empty slot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub ids: [u32; SLOTS],
    /// Slot after slot, each as many lanes as the layout has.
    pub lanes: Vec<i32>,
}

impl Snapshot {
    pub fn empty(lanes: usize) -> Self {
        Self {
            ids: [0; SLOTS],
            lanes: vec![0; SLOTS * lanes],
        }
    }
}
