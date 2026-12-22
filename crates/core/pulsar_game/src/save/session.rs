//! What the running game knows of its saves, kept beside its world so that
//! the `save::` natives, which only see the world, can answer.
//!
//! The tick loop keeps it current (`tick::saves`). A question about the slots
//! reads the folder once and is answered from memory until a save is written
//! or deleted.

use std::sync::{Mutex, MutexGuard};

use pulsar_scenedb::World;

use super::store::{SaveStore, SlotInfo};

#[derive(Default)]
pub(crate) struct Session {
    pub store: Option<SaveStore>,
    slots: Option<Vec<SlotInfo>>,
    /// The slot the level being played was loaded from.
    pub loaded: Option<String>,
    /// Seconds played, over every session that led here.
    pub play_seconds: f64,
}

impl Session {
    pub(crate) fn slots(&mut self) -> &[SlotInfo] {
        let store = &self.store;
        self.slots
            .get_or_insert_with(|| store.as_ref().map(SaveStore::slots).unwrap_or_default())
    }

    /// A save was written or deleted.
    pub(crate) fn slots_changed(&mut self) {
        self.slots = None;
    }
}

/// [`Session`] as a `World` extension.
#[derive(Default)]
pub(crate) struct SaveSession(Mutex<Session>);

/// Run `use_session` on the session of `world`.
pub(crate) fn with_session<R>(world: &World, use_session: impl FnOnce(&mut Session) -> R) -> R {
    let session = world.extension::<SaveSession>();
    let mut session: MutexGuard<Session> = session
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    use_session(&mut session)
}
