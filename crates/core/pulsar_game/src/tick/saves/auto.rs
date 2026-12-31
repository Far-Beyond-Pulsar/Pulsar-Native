//! Saving by itself, every so often.
//!
//! An autosave is an ordinary request in the same line as the saves the game
//! asks for, so they are written and announced in the order they were asked.
//! It waits until that line is empty: on a slow disk there are fewer
//! autosaves, not a queue of them.

use std::time::Duration;

use super::{check_slot, SaveRequest};
use crate::tick::TickLoop;

pub(super) struct Autosave {
    slot: String,
    every: Duration,
    /// Played since the last save of the game's own.
    pub(super) since: Duration,
}

impl TickLoop {
    /// Save the game to `slot` with `every` of play between two saves, until
    /// it is called again; zero stops it (scripts: `save::autosave`). A save
    /// that is asked for starts the time over.
    pub fn autosave(&mut self, slot: impl Into<String>, every: Duration) {
        let slot = slot.into();
        if every.is_zero() {
            self.saves.auto = None;
        } else if let Err(error) = check_slot(&slot) {
            self.game_not_saved(slot, error.to_string());
        } else {
            let since = Duration::ZERO;
            self.saves.auto = Some(Autosave { slot, every, since });
        }
    }

    /// Ask for the autosave that is due.
    pub(super) fn request_autosave(&mut self) {
        // A server that keeps its world has no use for it, and a client has
        // nothing to save.
        let can = self.saves.keep.is_none()
            && self.saves.tracker.is_some()
            && self.net_role().has_authority();
        let is_idle = !self.saves.busy();
        let is_asked = self.saves.requested.iter().any(|it| it.store.is_none());
        let Some(auto) = &mut self.saves.auto else {
            return;
        };
        if is_asked {
            auto.since = Duration::ZERO;
        } else if can && is_idle && auto.since >= auto.every {
            auto.since = Duration::ZERO;
            let slot = auto.slot.clone();
            self.saves.requested.push(SaveRequest {
                slot,
                store: None,
                reply: None,
            });
        }
    }
}
