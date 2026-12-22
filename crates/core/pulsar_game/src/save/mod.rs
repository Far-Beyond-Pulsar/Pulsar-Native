//! Saved games: what play changed in a level, on disk, and back.
//!
//! A save is a **patch of the level file**, keyed by StableId: the objects
//! that are gone, the ones spawned in play, what differs on the others, and
//! the scripts' variables. Design, limits and format: `.agents/SAVE_GAMES.md`.
//!
//! | Module | What |
//! |---|---|
//! | [`format`] | the save as data ([`SaveData`](format::SaveData)) |
//! | [`store`] | the slots on disk ([`SaveStore`](store::SaveStore)) |
//! | [`track`] | which objects and components changed since the level loaded |
//! | [`capture`] | the changed objects, cloned on the tick |
//! | [`encode`] | the clones against the level file, on a worker |
//! | [`restore`] | the patch applied to a level file and its world |
//! | [`sublevels`] | the levels shown inside the one that is saved |
//! | [`natives`] | the `save::` functions scripts call |
//! | [`session`] | what the running game knows of its saves (the natives read it) |
//!
//! The tick loop drives it (`tick::saves`, `tick::levels`); the script driver
//! puts the variables back (`scripting::driver::restore`). Which objects are
//! kept is `pulsar_class::save_rule`, and only there.

pub(crate) mod capture;
pub(crate) mod encode;
pub mod format;
pub(crate) mod natives;
pub(crate) mod restore;
pub(crate) mod session;
pub mod store;
pub(crate) mod sublevels;
pub(crate) mod track;

#[cfg(test)]
mod tests;

pub use store::{SaveStore, SlotInfo};
