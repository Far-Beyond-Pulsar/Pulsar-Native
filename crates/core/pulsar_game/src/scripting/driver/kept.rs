//! What absent players own, on a server that keeps its world (`save::keep`):
//! it is in the store and not in memory. A player who comes waits until the
//! store said what is theirs, a tick or two, and then comes back as they do
//! anywhere (`returning`).

use std::collections::HashSet;
use std::sync::Arc;

use pulsar_class::replication::{self, PlayerId};
use pulsar_scenedb::World;

use super::ScriptDriver;
use crate::save::format::SaveData;

/// What was asked of the store about players.
#[derive(Default)]
pub(super) struct KeptRecords {
    /// Changes with the level, so an answer about the last one is known as
    /// that.
    era: u64,
    /// To be asked for.
    wanted: Vec<String>,
    asked: HashSet<String>,
    /// The store said what it has of them: it is in `records`, or nothing.
    answered: HashSet<String>,
    /// Those of `answered` since the last cut. Their players may not have been
    /// let in yet, however often cuts are made.
    fresh: HashSet<String>,
}

impl KeptRecords {
    /// The level ended.
    pub(super) fn begin_era(&mut self) {
        *self = Self {
            era: self.era + 1,
            ..Self::default()
        };
    }
}

impl ScriptDriver {
    /// The records of players who are away are kept outside, in the store.
    pub(crate) fn keep_records(&mut self) {
        self.kept.get_or_insert_with(KeptRecords::default);
    }

    /// Whether `player` has to wait for what is theirs.
    pub(super) fn awaits_record(&mut self, world: &World, player: PlayerId) -> bool {
        let (Some(kept), Some(identity)) =
            (&mut self.kept, replication::identity_of(world, player))
        else {
            return false;
        };
        if self.records.contains_key(identity) || kept.answered.contains(identity) {
            return false;
        }
        if kept.asked.insert(identity.to_owned()) {
            kept.wanted.push(identity.to_owned());
        }
        true
    }

    /// The players to ask the store about, each with what
    /// [`take_record`](Self::take_record) wants back.
    pub(crate) fn wanted_records(&mut self) -> Vec<(u64, String)> {
        let Some(kept) = &mut self.kept else {
            return Vec::new();
        };
        let era = kept.era;
        let wanted = std::mem::take(&mut kept.wanted).into_iter();
        wanted.map(|identity| (era, identity)).collect()
    }

    /// The store's answer about `identity`; an error is asked again.
    pub(crate) fn take_record(
        &mut self,
        era: u64,
        identity: String,
        record: Result<Option<Box<SaveData>>, ()>,
    ) {
        let Some(kept) = self.kept.as_mut().filter(|kept| kept.era == era) else {
            return;
        };
        kept.asked.remove(&identity);
        let Ok(record) = record else {
            return;
        };
        if let Some(record) = record {
            // One who left since the question knows better.
            let record = || Arc::new(*record);
            self.records.entry(identity.clone()).or_insert_with(record);
        }
        kept.fresh.insert(identity.clone());
        kept.answered.insert(identity);
    }

    /// `identity` plays: when they come again, the store is asked again.
    pub(super) fn used_record(&mut self, identity: &str) {
        if let Some(kept) = &mut self.kept {
            kept.answered.remove(identity);
            kept.fresh.remove(identity);
        }
    }

    /// The store has every record now.
    pub(crate) fn hand_over_records(&mut self) {
        if let Some(kept) = &mut self.kept {
            kept.answered = std::mem::take(&mut kept.fresh);
            let answered = &kept.answered;
            self.records.retain(|who, _| answered.contains(who));
        }
    }

    /// Whether the level is as it is played: its scripts began, and have what
    /// was saved of them.
    pub(crate) fn is_settled(&self) -> bool {
        self.saved_level.is_none() && self.roles_started && !self.roles_held
    }
}
