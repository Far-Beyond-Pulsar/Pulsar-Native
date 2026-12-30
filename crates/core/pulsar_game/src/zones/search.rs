//! Whether any zone has a player, asked when that cannot be known otherwise.
//!
//! The zone that takes in who is new knows who went on from it
//! ([`super::moves`]). When another zone lost its store, some of those are
//! nowhere any more and may begin anew. Others went on before that. The
//! zone that lost its store does not know, so all are asked.
//!
//! One question to each is not enough: a player who moves could be missed by
//! both zones, the one they go to when it answers before they come and the one
//! they leave when it answers after they went. So there are two:
//!
//! 1. Every zone is to [watch](Ask::Watch) for the players from now on, and
//!    says when it [does](Ask::Watches).
//! 2. When all do, each is asked whom it [had](Ask::Had) at any moment since,
//!    in its world, its store, or a parcel that waits there.
//!
//! There is a moment between the two at which every zone watches. A player who
//! is anywhere is in one of these places at that moment, so one zone says so.
//!
//! It begins again when the server of a zone comes or goes: that one may have
//! forgotten what it saw. **A zone that is not there is waited for**, however
//! long, for it may come back with its store. One that rests has nothing
//! and is not asked. Whether it rests must not have been known from an older map
//! than the others have, or a player could have gone there; so the answers have the
//! version of their map.
//!
//! Nothing here knows of a network, a world or a store.

use std::collections::{BTreeMap, BTreeSet};

use bincode::{Decode, Encode};

use super::{Zone, ZoneMap};

/// So many players are looked for at once.
const AT_ONCE: usize = 1000;

/// What zones say to each other about a search. `number` is the one of the
/// search.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub(crate) enum Ask {
    Watch { number: u64, players: Vec<String> },
    Watches { number: u64 },
    Had { number: u64 },
    HadThese(Had),
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub(crate) struct Had {
    number: u64,
    /// Of the map this zone goes by.
    version: u64,
    players: Vec<String>,
}

/// The side of the zone that asks.
#[derive(Default)]
pub(crate) struct Search {
    wanted: BTreeSet<String>,
    there: BTreeSet<Zone>,
    /// The newest version of the map any zone has.
    newest: u64,
    last: u64,
    round: Option<Round>,
}

struct Round {
    number: u64,
    players: Vec<String>,
    asked: BTreeSet<Zone>,
    /// Those of `asked` that did not answer the question.
    left: BTreeSet<Zone>,
    /// All watch, and are asked whom they had.
    second: bool,
    found: BTreeSet<String>,
}

impl Search {
    pub fn want(&mut self, players: impl IntoIterator<Item = String>) {
        self.wanted.extend(players);
    }

    pub fn met(&mut self, zone: Zone) {
        self.there.insert(zone);
        self.round = None;
    }

    pub fn lost(&mut self, zone: Zone) {
        self.there.remove(&zone);
        self.round = None;
    }

    /// The zone `from` answered; one that was asked before is not heard.
    pub fn hear(&mut self, from: Zone, answer: &Ask) {
        let Some(round) = &mut self.round else {
            return;
        };
        match answer {
            Ask::Watches { number } if *number == round.number && !round.second => {
                round.left.remove(&from);
            }
            Ask::HadThese(had) if had.number == round.number && round.second => {
                self.newest = self.newest.max(had.version);
                round.found.extend(had.players.iter().cloned());
                round.left.remove(&from);
            }
            _ => {}
        }
    }

    /// Ask what is to be asked next, of the zone `me` too. Returns the players a
    /// search ended for, and whether they are somewhere.
    pub fn advance(
        &mut self,
        map: &ZoneMap,
        me: Zone,
        mut ask: impl FnMut(Zone, Ask),
    ) -> Vec<(String, bool)> {
        if self.wanted.is_empty() {
            return Vec::new();
        }
        let all: BTreeSet<Zone> = map.zones().filter(|zone| !map.rests(*zone)).collect();
        let is_known = map.version() >= self.newest;
        let holds = |round: &Round| is_known && round.asked == all;
        let Some(round) = self.round.as_mut().filter(|round| holds(round)) else {
            self.round = None;
            let is_there = |zone: &Zone| *zone == me || self.there.contains(zone);
            if is_known && all.iter().all(is_there) {
                self.begin(all, ask);
            }
            return Vec::new();
        };
        if !round.left.is_empty() {
            return Vec::new();
        }
        if !round.second {
            round.second = true;
            round.left.clone_from(&round.asked);
            for zone in &round.asked {
                let number = round.number;
                ask(*zone, Ask::Had { number });
            }
            return Vec::new();
        }
        let Some(Round { players, found, .. }) = self.round.take() else {
            return Vec::new();
        };
        players.iter().for_each(|player| {
            self.wanted.remove(player);
        });
        let players = players.into_iter();
        let players = players.map(|player| {
            let is_somewhere = found.contains(&player);
            (player, is_somewhere)
        });
        players.collect()
    }

    fn begin(&mut self, asked: BTreeSet<Zone>, mut ask: impl FnMut(Zone, Ask)) {
        self.last += 1;
        let number = self.last;
        let players: Vec<String> = self.wanted.iter().take(AT_ONCE).cloned().collect();
        for zone in &asked {
            let players = players.clone();
            ask(*zone, Ask::Watch { number, players });
        }
        self.round = Some(Round {
            number,
            players,
            left: asked.clone(),
            asked,
            second: false,
            found: BTreeSet::new(),
        });
    }
}

/// The side of a zone that is asked: whom it watches for, by who asked.
#[derive(Default)]
pub(crate) struct Watches(BTreeMap<Zone, Watch>);

struct Watch {
    number: u64,
    /// Each, and whether they were here.
    players: BTreeMap<String, bool>,
    /// The world was looked at when it began.
    began: bool,
    store: InStore,
    /// It was asked whom it had.
    is_due: bool,
}

#[derive(PartialEq, Eq)]
enum InStore {
    ToAsk,
    Asked,
    Known,
}

impl Watches {
    /// The zone `by` asks.
    pub fn hear(&mut self, by: Zone, ask: Ask) {
        match ask {
            Ask::Watch { number, players } => {
                let players = players.into_iter().map(|player| (player, false));
                let watch = Watch {
                    number,
                    players: players.collect(),
                    began: false,
                    store: InStore::ToAsk,
                    is_due: false,
                };
                self.0.insert(by, watch);
            }
            Ask::Had { number } => {
                let watch = self.0.get_mut(&by).filter(|it| it.number == number);
                watch.into_iter().for_each(|watch| watch.is_due = true);
            }
            Ask::Watches { .. } | Ask::HadThese(_) => {}
        }
    }

    pub fn lost(&mut self, zone: Zone) {
        self.0.remove(&zone);
    }

    /// `player` came or went.
    pub fn saw(&mut self, player: &str) {
        for watch in self.0.values_mut() {
            if let Some(was_here) = watch.players.get_mut(player) {
                *was_here = true;
            }
        }
    }

    /// Whether any begins, which wants to know who is in the world now.
    pub fn any_begins(&self) -> bool {
        self.0.values().any(|watch| !watch.began)
    }

    /// Those that begin: `is_here` says who is in the world or in a parcel now.
    pub fn begin(&mut self, is_here: impl Fn(&str) -> bool, mut say: impl FnMut(Zone, Ask)) {
        for (by, watch) in self.0.iter_mut().filter(|(_, watch)| !watch.began) {
            watch.began = true;
            for (player, was_here) in &mut watch.players {
                *was_here |= is_here(player);
            }
            let number = watch.number;
            say(*by, Ask::Watches { number });
        }
    }

    /// Whom to ask the store about, for whom and in which search.
    pub fn ask_store(&mut self) -> Vec<(Zone, u64, Vec<String>)> {
        let to_ask = self.0.iter_mut();
        let to_ask = to_ask.filter(|(_, watch)| watch.began && watch.store == InStore::ToAsk);
        let to_ask = to_ask.map(|(by, watch)| {
            watch.store = InStore::Asked;
            (*by, watch.number, watch.players.keys().cloned().collect())
        });
        to_ask.collect()
    }

    /// The store has these; `None`: it could not be read, and is asked again.
    pub fn hear_store(&mut self, by: Zone, number: u64, has: Option<Vec<String>>) {
        let Some(watch) = self.0.get_mut(&by).filter(|it| it.number == number) else {
            return;
        };
        let Some(has) = has else {
            watch.store = InStore::ToAsk;
            return;
        };
        watch.store = InStore::Known;
        for player in has {
            watch.players.insert(player, true);
        }
    }

    /// Answer who asked whom this zone had. `version`: of its map.
    pub fn answer(&mut self, version: u64, mut say: impl FnMut(Zone, Ask)) {
        self.0.retain(|by, watch| {
            if !watch.is_due || watch.store != InStore::Known {
                return true;
            }
            let players = std::mem::take(&mut watch.players).into_iter();
            let players = players.filter(|(_, was_here)| *was_here);
            let had = Had {
                number: watch.number,
                version,
                players: players.map(|(player, _)| player).collect(),
            };
            say(*by, Ask::HadThese(had));
            false
        });
    }
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
