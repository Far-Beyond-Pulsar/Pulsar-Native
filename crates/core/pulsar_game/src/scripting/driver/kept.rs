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
    /// Those of `answered` who went on in another zone from here.
    went_on: HashSet<String>,
    /// Those of `answered` who did too, but another zone lost its store since:
    /// they may be in none.
    doubted: HashSet<String>,
    /// Those of `doubted` who want to play here, and wait until all zones were
    /// asked (`zones::search`).
    sought: HashSet<String>,
}

/// What the store has of a player.
#[derive(Default)]
pub(crate) struct Found {
    pub record: Option<Box<SaveData>>,
    /// They were here and went on in another zone, when so many others had
    /// begun anew.
    pub went_on: Option<u64>,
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
    /// `others_began`: how often other zones began anew until now.
    pub(crate) fn take_record(
        &mut self,
        era: u64,
        identity: String,
        found: Result<Found, ()>,
        others_began: u64,
    ) {
        let Some(kept) = self.kept.as_mut().filter(|kept| kept.era == era) else {
            return;
        };
        kept.asked.remove(&identity);
        let Ok(Found { record, went_on }) = found else {
            return;
        };
        kept.went_on.remove(&identity);
        kept.doubted.remove(&identity);
        if let Some(when) = went_on {
            let went = if when < others_began {
                &mut kept.doubted
            } else {
                &mut kept.went_on
            };
            went.insert(identity.clone());
        }
        if let Some(record) = record {
            // One who left since the question knows better.
            let record = || Arc::new(*record);
            self.records.entry(identity.clone()).or_insert_with(record);
        }
        kept.fresh.insert(identity.clone());
        kept.answered.insert(identity);
    }

    /// Who plays here or is about to, or left since the last cut: what the
    /// store has of anyone else is what they are.
    pub(crate) fn known_here(&self, world: &World) -> HashSet<String> {
        let kept = self.kept.iter();
        let mut here: HashSet<String> = kept
            .flat_map(|kept| kept.asked.iter().chain(&kept.answered).cloned())
            .collect();
        here.extend(self.has_here(world));
        here
    }

    /// `record` is what `identity` had in the zone they come from.
    pub(super) fn receive_record(&mut self, identity: String, record: Arc<SaveData>) {
        if let Some(kept) = &mut self.kept {
            kept.fresh.insert(identity.clone());
            kept.answered.insert(identity.clone());
        }
        self.records.insert(identity, record);
    }

    /// Whether `identity` went on in another zone, as the store said.
    pub(super) fn went_on(&self, identity: &str) -> bool {
        let kept = self.kept.as_ref();
        kept.is_some_and(|kept| kept.went_on.contains(identity))
    }

    /// Whether `player` has to wait until all zones were asked for them.
    pub(super) fn awaits_search(&mut self, world: &World, player: PlayerId) -> bool {
        let (Some(kept), Some(identity)) =
            (&mut self.kept, replication::identity_of(world, player))
        else {
            return false;
        };
        if self.records.contains_key(identity) || !kept.doubted.contains(identity) {
            return false;
        }
        kept.sought.insert(identity.to_owned());
        true
    }

    /// The players to ask all zones for.
    pub(crate) fn sought(&self) -> impl Iterator<Item = String> + '_ {
        let kept = self.kept.iter();
        kept.flat_map(|kept| kept.sought.iter().cloned())
    }

    /// All zones were asked for `identity`, who is in one of them or in none.
    pub(crate) fn searched(&mut self, identity: String, is_somewhere: bool) {
        let Some(kept) = &mut self.kept else {
            return;
        };
        if !kept.sought.remove(&identity) || !kept.doubted.remove(&identity) {
            return;
        }
        if is_somewhere {
            kept.went_on.insert(identity.clone());
        }
        // Also when a cut is made before they are let in.
        kept.fresh.insert(identity.clone());
        kept.answered.insert(identity);
    }

    /// Another zone began anew, with another store: who went on from here may be
    /// in none, and the store is asked about them again.
    pub(crate) fn other_zone_began(&mut self) {
        if !self.has_start() {
            return;
        }
        self.players.look_again();
        let Some(kept) = &mut self.kept else {
            return;
        };
        for identity in std::mem::take(&mut kept.went_on) {
            kept.answered.remove(&identity);
            kept.fresh.remove(&identity);
        }
    }

    /// Who is in this world, or left it since the last cut.
    pub(crate) fn has_here(&self, world: &World) -> HashSet<String> {
        let mut here: HashSet<String> = self.records.keys().cloned().collect();
        let seated = self.players_here().iter();
        let who = seated.filter_map(|player| replication::identity_of(world, *player));
        here.extend(who.map(str::to_owned));
        here
    }

    /// `player` plays elsewhere: when they join again, the store is asked
    /// again.
    pub(super) fn forget_answer(&mut self, world: &World, player: PlayerId) {
        if let Some(identity) = replication::identity_of(world, player).map(str::to_owned) {
            self.used_record(&identity);
        }
    }

    /// `identity` plays: when they come again, the store is asked again.
    pub(super) fn used_record(&mut self, identity: &str) {
        if let Some(kept) = &mut self.kept {
            kept.went_on.remove(identity);
            kept.doubted.remove(identity);
            kept.sought.remove(identity);
            kept.answered.remove(identity);
            kept.fresh.remove(identity);
        }
    }

    /// The store has every record now.
    pub(crate) fn hand_over_records(&mut self) {
        if let Some(kept) = &mut self.kept {
            kept.answered = std::mem::take(&mut kept.fresh);
            // They still wait for the other zones.
            kept.answered.extend(kept.sought.iter().cloned());
            let answered = &kept.answered;
            self.records.retain(|who, _| answered.contains(who));
        }
    }

    /// Whether the level is as it is played: its scripts began, and have what
    /// was saved of them.
    pub(crate) fn is_settled(&self) -> bool {
        self.saved_level.is_none() && self.roles_started && !self.roles_held && !self.is_arriving()
    }
}
