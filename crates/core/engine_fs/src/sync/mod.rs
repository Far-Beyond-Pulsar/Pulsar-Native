//! Project-wide file sync for editing sessions (`docs/public/docs/engine-dev/multiplayer/project-sessions.md`,
//! "Engine API").
//!
//! A [`Replica`] is one copy of the project. The host opens it as the
//! authority, everyone else as a participant; the caller carries its bytes
//! over the session's encrypted transport and calls it from a task thread.
//! The editor talks to it only through [`crate::sync_status::store`], and
//! writes through [`crate::virtual_fs`] as usual: the edit gate refuses a
//! participant's writes until their copy is synced, and afterwards reports
//! each one to the replica, which sends it on.
//!
//! Participants are trusted: no edit is refused for permission. What is
//! checked is what protects against outsiders and faults: every decoded
//! length, every path ([`rules`]), content hashes, and concurrent writes.

pub mod chunk;
pub(crate) mod disk;
mod engine;
pub(crate) mod gate;
pub mod merge;
mod mode;
pub mod routing;
pub mod rules;
mod scan;
mod state;
mod tree;
pub mod version;
pub mod wire;

pub use disk::TRASH_BUDGET;
pub use engine::{Options, Replica, INLINE};
pub use gate::{external_write, is_edit_locked, EditLocked};
pub use mode::{
    forget_participation, is_participant_copy, mode, open_project, set_mode, Preview, SyncMode,
};
pub use routing::{Peer, PeerId, Routing, ThroughAuthority};
pub use wire::{frame, FrameReader, MAX_MESSAGE};
