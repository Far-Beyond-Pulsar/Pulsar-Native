//! The levels the player left: going back finds each as it was.
//!
//! When `Load Level` takes the player to another level, the one they leave is
//! captured like a save, without what is the player's own
//! (`scripting::driver::player`) and without what goes on across levels (the
//! game instance, global scripts). The save worker compares it with the level
//! file, and the result stays in memory: a level loaded again is patched and
//! restored with it, as a saved game is. A saved game holds the levels left
//! before it, and brings them back.
//!
//! A level is new again when the game forgets it ([`TickLoop::forget_level`],
//! [`TickLoop::forget_levels`] for a new game) and when it is loaded while it
//! is being played, which starts it over.

use std::sync::{Arc, OnceLock};

use super::{Job, LeaveJob};
use crate::save::format::SaveData;
use crate::tick::levels::{level_name, same_level};
use crate::tick::TickLoop;

/// How a level was when it was left; empty until the save worker is through
/// with it.
#[derive(Clone)]
pub(super) struct LeftLevel {
    level: String,
    pub(super) state: Arc<OnceLock<Arc<SaveData>>>,
}

#[derive(Default)]
pub(super) struct LeftLevels {
    levels: Vec<LeftLevel>,
    /// The level being played is not to be remembered.
    forget_current: bool,
}

impl LeftLevels {
    fn find(&self, level: &str) -> Option<&LeftLevel> {
        self.levels
            .iter()
            .find(|left| same_level(&left.level, level))
    }

    fn forget(&mut self, level: &str) {
        self.levels.retain(|left| !same_level(&left.level, level));
    }

    /// The levels as they are now, for a save made now.
    pub(super) fn snapshot(&self) -> Vec<LeftLevel> {
        self.levels.clone()
    }

    /// The worker could not say how `level` was left.
    pub(super) fn failed(&mut self, level: &str, error: &str) {
        tracing::error!("How '{level}' was left is lost, it will start over: {error}");
        self.levels
            .retain(|left| left.state.get().is_some() || !same_level(&left.level, level));
    }
}

/// `levels` as they were left.
pub(super) fn left_states(levels: &[LeftLevel]) -> Vec<Arc<SaveData>> {
    let states = levels.iter();
    states
        .filter_map(|left| left.state.get().cloned())
        .collect()
}

/// `levels` as a save holds them.
pub(super) fn saved_levels(levels: &[LeftLevel]) -> Vec<SaveData> {
    let states = left_states(levels).into_iter();
    states.map(|state| SaveData::clone(&state)).collect()
}

impl TickLoop {
    /// Forget how the player left `level`: it starts over the next time it
    /// loads. The level being played goes on, and is not remembered.
    pub fn forget_level(&mut self, level: &str) {
        let name = match self.content_for_levels() {
            Some(content) => level_name(content.root(), level),
            None => Ok(level.to_owned()),
        };
        let level = match name {
            Ok(name) => name,
            Err(error) => return tracing::warn!("Forget Level: {error}"),
        };
        let left = &mut self.saves.left;
        left.forget(&level);
        left.forget_current |= self
            .levels
            .current_level()
            .is_some_and(|current| same_level(current, &level));
    }

    /// Forget how the player left every level, the one being played included:
    /// a new game.
    pub fn forget_levels(&mut self) {
        self.saves.left = LeftLevels {
            levels: Vec::new(),
            forget_current: true,
        };
    }

    /// Whether how `level` was left is still being worked out.
    pub(in crate::tick) fn is_leaving(&self, level: &str) -> bool {
        self.saves.busy()
            && self
                .saves
                .left
                .find(level)
                .is_some_and(|left| left.state.get().is_none())
    }

    /// How the player left `level`, if they did.
    pub(in crate::tick) fn left_level(&self, level: &str) -> Option<Arc<SaveData>> {
        self.saves.left.find(level)?.state.get().cloned()
    }

    /// The level being played makes way for `next`: remember it, unless `next`
    /// is the same, which starts it over.
    pub(in crate::tick) fn leave_for(&mut self, next: &str) {
        self.remember_level(next);
        // `next` is being played from now on.
        self.saves.left.forget(next);
        self.saves.left.forget_current = false;
    }

    /// The level being played makes way for a saved game, which has levels of
    /// its own.
    pub(in crate::tick) fn leave_for_saved_game(&mut self, left: Vec<SaveData>) {
        self.saves.left = LeftLevels {
            levels: left
                .into_iter()
                .map(|save| LeftLevel {
                    level: save.level.clone(),
                    state: Arc::new(OnceLock::from(Arc::new(save))),
                })
                .collect(),
            forget_current: false,
        };
    }

    fn remember_level(&mut self, next: &str) {
        // A client's level is the server's to keep.
        if self.saves.left.forget_current || !self.net_role().has_authority() {
            return;
        }
        let Some(level) = self.levels.current_level().map(str::to_owned) else {
            return;
        };
        let (Some(content), false) = (self.content_for_levels(), same_level(&level, next)) else {
            return;
        };
        let Some(capture) = self.capture_level(true) else {
            return;
        };
        self.keep_leaves(&level, &capture);
        let state = Arc::new(OnceLock::new());
        self.saves.left.levels.push(LeftLevel {
            level: level.clone(),
            state: Arc::clone(&state),
        });
        let source = self.levels.source_of(&level);
        self.start_save_job(Job::Leave(Box::new(LeaveJob {
            content,
            source,
            level,
            capture,
            state,
        })));
    }
}
