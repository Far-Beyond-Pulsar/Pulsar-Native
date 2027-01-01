//! What goes from this zone to the others, so that a server that ends at any
//! moment loses nothing and nothing is there twice.
//!
//! What moves is put into a **parcel**, which has a number, one after the
//! other for each zone it goes to. From then on:
//!
//! 1. The things leave this world, and the cut of the same tick (`save::keep`)
//!    has the world without them and the parcel. The store writes both or
//!    neither.
//! 2. When the store has that cut, the parcel is sent. Not before: a server
//!    that ends goes back to its last cut, and what others had heard of it
//!    after that would be there twice.
//! 3. The other zone puts the things into its world, and its next cut has them
//!    and the number of the parcel, both or neither.
//! 4. When its store has that, it says so, and the parcel is dropped here with
//!    the next cut. Until then it is sent again whenever the two servers meet
//!    anew. One with a number the other zone had already is not taken twice.
//!
//! So whatever happens, a thing is in one zone's store, or in one parcel, or
//! in a parcel and in the store that has its number.
//!
//! A parcel that cannot be read is not taken ([`Moves::cannot_read`]): the zone
//! it is from keeps it, with all that goes there after it.
//!
//! Who has which ground may change ([`Moves::set_map`]); that says where a thing
//! goes next, and nothing above depends on it.
//!
//! Nothing here knows of a network or a world: [`Moves`] says what to send and
//! is told what came.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use bincode::{Decode, Encode};
use engine_backend::scene::level_streaming::layers::{Done, Here};
use serde::{Deserialize, Serialize};

use super::map::{Zone, ZoneMap};
use super::search::Ask;
use super::Heard;
use crate::logs::rules::Says;

/// What the servers of two zones say to each other about what moves.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(crate) enum Word {
    /// The first thing each says.
    Hello {
        /// Who has which ground, as this side has it.
        ground: String,
        /// Which store this side has: another one knows nothing of what was
        /// sent before.
        life: u64,
        /// Which store it takes the other side to have, and the number of the
        /// last parcel from there this side's store has.
        yours: u64,
        kept: u64,
        /// It knew the other side with an earlier store.
        again: bool,
    },
    Parcel {
        number: u64,
        bytes: Arc<[u8]>,
    },
    /// The store has everything up to this parcel.
    Kept {
        number: u64,
    },
    /// Not about what moves: what this side has of a state that all servers
    /// of the world share (`tick::zones::shared`).
    Shared {
        state: String,
        bytes: Vec<u8>,
    },
    /// To the first zone, which decides about the layers of the level: what this
    /// side asks for and has done (`tick::zones::shared`).
    Layers(Here),
    /// From the first zone: what all have done.
    LayersDone(Done),
    /// Of the logs of components (`tick::zones::logs`).
    Log(Says),
    /// Of the search for players (`tick::zones::search`).
    Search(Ask),
    /// Of the frames that zones of theirs are on, and of the time they move in
    /// (`tick::zones::frames`).
    Frames(OfFrames),
}

/// See [`Word::Frames`].
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(crate) enum OfFrames {
    /// To the first zone: what time is it? `asked` is by the asker's own clock,
    /// in microseconds, and `time` is its game time.
    Ask { asked: u64, time: i64 },
    /// The game time there, for one who `asked` then.
    Time { asked: u64, time: i64 },
    /// How a frame goes, from the server that moves it; to that one, what it said
    /// last.
    Pose(SaidPose),
}

/// A `FrameRecord` of the server that moves the frame.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
pub(crate) struct SaidPose {
    pub key: u64,
    /// Which run of that server said it.
    pub run: u64,
    /// The two halves of a `PoseOrder`.
    pub start: u64,
    pub number: u64,
    /// The key of the frame above it.
    pub above: u64,
    pub position: [f64; 3],
    pub rotation: [f64; 4],
    pub velocity: [f64; 3],
    pub spin: [f64; 3],
    pub at: i64,
    pub scale: [f64; 3],
}

/// How a level is divided among zones (`tick::zones::part`). Raise it when that
/// changes: in a store of another number, things are in zones that do not have
/// them by the rules of this one. A store without a number has 0.
const DIVISION: u32 = 1;

/// What the store knows of the zone it keeps.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Own {
    pub zone: String,
    pub ground: String,
    pub life: u64,
    /// The [`DIVISION`] of the game that began the store.
    pub division: u32,
    /// Counts how often another zone was met with a store that this one did not
    /// know. It begins at 1: a player who went on is remembered with the count
    /// of that time, and older games did not write one.
    pub others_began: u64,
    /// The store began while others may have known this zone with an earlier one,
    /// and not all have said yet.
    pub may_be_anew: bool,
    /// Another zone knew this one with an earlier store: what that had is
    /// forgotten here.
    pub is_anew: bool,
}

/// What the store knows of another zone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Known {
    pub life: u64,
    /// The number of the last parcel for it.
    pub last: u64,
    /// The number of the last parcel from it that is in this world.
    pub came: u64,
    /// It had another store before that one.
    pub again: bool,
}

/// What a store has of its zone and the others.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Kept {
    pub own: Own,
    pub known: BTreeMap<String, Known>,
    /// Those that are not known to have arrived, by zone and number.
    pub parcels: BTreeMap<(String, u64), Arc<[u8]>>,
    /// Objects of the level that ended in this zone.
    pub ended: BTreeSet<String>,
}

/// The part of a cut that is about other zones.
#[derive(Clone, Debug, Default)]
pub(crate) struct MovesCut {
    pub own: Own,
    pub known: BTreeMap<String, Known>,
    pub parcels: Vec<((String, u64), Arc<[u8]>)>,
    /// These arrived.
    pub done: Vec<(String, u64)>,
    /// The players who went with this cut, by who they are.
    pub went: Vec<String>,
    /// Objects of the level that ended here since the last cut.
    pub ended: Vec<String>,
    /// Those that another zone knows of now, and this one need not.
    pub ended_went: Vec<String>,
}

/// Why the server of a zone must not go on.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ZoneError {
    #[error(
        "this store keeps the zone `{kept}`, not `{wanted}`: every zone needs a store of its own"
    )]
    OtherZone { kept: String, wanted: String },
    #[error(
        "the zones are not those this world was begun with: what each has cannot be shared out anew"
    )]
    OtherGround,
    #[error(
        "this store is of a version of the game that divided the level among the zones in another way: go on with that version, or give every zone an empty store, which begins the world anew and loses what was kept"
    )]
    OtherDivision,
    #[error("this store keeps a world that is not divided into zones")]
    Undivided,
    #[error("a zone needs a store: without one, what moves is lost when a server ends")]
    NoStore,
}

/// So much may wait for one zone; then what is outside stays where it is until
/// that zone takes something ([`Moves::full`]). A zone that is gone for long would
/// otherwise fill the memory and the store of the others.
const MOST_PARCELS: usize = 4096;
const MOST_BYTES: usize = 64 << 20;

/// What waits for other zones, for people.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Backlog {
    pub parcels: usize,
    pub bytes: usize,
    /// Zones from which something came that cannot be read.
    pub unread: usize,
    /// Parcels that never came, since the store was opened.
    pub lost: u64,
}

struct Parcel {
    number: u64,
    /// The store has it: it may be sent.
    kept: bool,
    bytes: Arc<[u8]>,
}

/// The number of a parcel and what is in it.
pub(crate) type Came = (u64, Arc<[u8]>);

/// How far a conversation with another server is.
#[derive(Default)]
struct Talk {
    /// It said who it is, and wants what comes after this parcel.
    sent: Option<u64>,
    /// The last [`Word::Kept`], or what the greeting said.
    told: u64,
}

#[derive(Default)]
struct Other {
    name: String,
    known: Known,
    /// In order; the oldest first.
    parcels: VecDeque<Parcel>,
    /// [`Known::came`], as the store has it.
    kept: u64,
    talk: Option<Talk>,
    /// Something it sent could not be read ([`Moves::cannot_read`]).
    is_unread: bool,
}

impl Other {
    fn bytes(&self) -> usize {
        self.parcels.iter().map(|parcel| parcel.bytes.len()).sum()
    }
}

/// See the module doc.
pub(crate) struct Moves {
    own: Own,
    others: BTreeMap<Zone, Other>,
    /// What came from zones that are not in the map yet: they heard of a newer
    /// one first.
    early: BTreeMap<Zone, Vec<Word>>,
    /// These arrived, and the store may still have them: a server that ends now
    /// has them again.
    done: Vec<(Zone, u64)>,
    /// How many of those are in the cut that is on its way.
    done_in_cut: usize,
    /// [`Known::came`] of each, in the cut that is on its way.
    cut: Vec<(Zone, u64)>,
    /// [`MOST_PARCELS`], or less in a test.
    pub most_parcels: usize,
    /// Parcels that never came.
    lost: u64,
}

impl Moves {
    /// The moves of the zone `me`, going on from what its store has. `life` is
    /// a number no other store has, for a new one.
    pub fn new(map: &ZoneMap, me: Zone, kept: Option<Kept>, life: u64) -> Result<Self, ZoneError> {
        let own = Own {
            zone: map.name(me).to_owned(),
            ground: map.identity(),
            life,
            division: DIVISION,
            others_began: 1,
            may_be_anew: map.zones().any(|zone| zone != me),
            is_anew: false,
        };
        let mut kept = kept.unwrap_or_else(|| Kept {
            own: own.clone(),
            ..Kept::default()
        });
        if kept.own.zone != own.zone {
            return Err(ZoneError::OtherZone {
                kept: kept.own.zone,
                wanted: own.zone,
            });
        }
        if kept.own.ground != own.ground {
            return Err(ZoneError::OtherGround);
        }
        // No server knows what the stores of the others have, so none can say
        // which of its things are lost or doubled by the rules of today.
        if kept.own.division != own.division {
            return Err(ZoneError::OtherDivision);
        }
        kept.own.others_began = kept.own.others_began.max(1);
        let others = map.zones().filter(|zone| *zone != me).map(|zone| {
            let known = kept.known.remove(map.name(zone)).unwrap_or_default();
            let other = Other {
                name: map.name(zone).to_owned(),
                kept: known.came,
                known,
                ..Other::default()
            };
            (zone, other)
        });
        let mut others: BTreeMap<Zone, Other> = others.collect();
        for ((name, number), bytes) in kept.parcels {
            let other = map.named(&name).and_then(|zone| others.get_mut(&zone));
            if let Some(other) = other {
                other.parcels.push_back(Parcel {
                    number,
                    kept: true,
                    bytes,
                });
            }
        }
        Ok(Self {
            own: kept.own,
            others,
            early: BTreeMap::new(),
            done: Vec::new(),
            done_in_cut: 0,
            cut: Vec::new(),
            most_parcels: MOST_PARCELS,
            lost: 0,
        })
    }

    /// Another map of the same world. Returns what was heard before of zones
    /// that are new in it, to be taken now.
    pub fn set_map(&mut self, map: &ZoneMap) -> Vec<(Zone, Heard)> {
        for zone in map.zones().filter(|zone| map.name(*zone) != self.own.zone) {
            self.others.entry(zone).or_insert_with(|| Other {
                name: map.name(zone).to_owned(),
                ..Other::default()
            });
        }
        let mut heard = Vec::new();
        for (zone, words) in std::mem::take(&mut self.early) {
            if self.others.contains_key(&zone) {
                heard.push((zone, Heard::Met));
                heard.extend(words.into_iter().map(|word| (zone, Heard::Word(word))));
            } else {
                self.early.insert(zone, words);
            }
        }
        heard
    }

    /// `bytes` go to the zone `to`: what is in them has left this world, and
    /// the next cut is of the world without it.
    pub fn send(&mut self, to: Zone, bytes: Arc<[u8]>) {
        let Some(other) = self.others.get_mut(&to) else {
            return;
        };
        other.known.last += 1;
        other.parcels.push_back(Parcel {
            number: other.known.last,
            kept: false,
            bytes,
        });
    }

    /// What the cut that is made now has to have.
    pub fn cut(&mut self) -> MovesCut {
        let mut cut = MovesCut {
            own: self.own.clone(),
            ..MovesCut::default()
        };
        // Also those that were in a cut that failed.
        for (zone, number) in &self.done {
            let other = self.others.get(zone);
            cut.done.extend(other.map(|it| (it.name.clone(), *number)));
        }
        self.done_in_cut = self.done.len();
        self.cut.clear();
        for (zone, other) in &self.others {
            let name = &other.name;
            self.cut.push((*zone, other.known.came));
            cut.known.insert(name.to_owned(), other.known.clone());
            // One that was in a cut that failed is written once more.
            let new = other.parcels.iter().filter(|parcel| !parcel.kept);
            let new = new.map(|p| ((name.to_owned(), p.number), Arc::clone(&p.bytes)));
            cut.parcels.extend(new);
        }
        cut
    }

    /// The store has the last [`cut`](Self::cut). Call it before anything more
    /// is sent.
    pub fn kept(&mut self) {
        self.done.drain(..std::mem::take(&mut self.done_in_cut));
        for (zone, came) in self.cut.drain(..) {
            if let Some(other) = self.others.get_mut(&zone) {
                other.kept = came;
                other
                    .parcels
                    .iter_mut()
                    .for_each(|parcel| parcel.kept = true);
            }
        }
    }

    /// Whether anything waits for a cut: to be sent, or to be said to have
    /// arrived.
    #[cfg(test)]
    pub fn wants_cut(&self) -> bool {
        let waits = |other: &Other| {
            other.known.came > other.kept || other.parcels.iter().any(|parcel| !parcel.kept)
        };
        self.others.values().any(waits)
    }

    /// The server of `zone` is there: say who this one is.
    pub fn met(&mut self, zone: Zone) -> Option<Word> {
        let Some(other) = self.others.get_mut(&zone) else {
            self.early.insert(zone, Vec::new());
            return None;
        };
        // It sends again what was not read.
        other.is_unread = false;
        let (sent, told) = (None, other.kept);
        other.talk = Some(Talk { sent, told });
        Some(Word::Hello {
            ground: self.own.ground.clone(),
            life: self.own.life,
            yours: other.known.life,
            kept: other.kept,
            again: other.known.again,
        })
    }

    pub fn lost(&mut self, zone: Zone) {
        self.early.remove(&zone);
        if let Some(other) = self.others.get_mut(&zone) {
            other.talk = None;
        }
    }

    /// The parcel `number` of `zone`, which [`hear`](Self::hear) returned,
    /// cannot be put into this world, and nothing of it was. It did not come,
    /// so that zone keeps it, and neither does anything after it: what comes
    /// later may need what is in it. When the two meet anew it is sent again,
    /// for a server that can read it. Call it before the next cut.
    pub fn cannot_read(&mut self, zone: Zone, number: u64) {
        if let Some(other) = self.others.get_mut(&zone) {
            other.known.came = other.known.came.min(number.saturating_sub(1));
            other.is_unread = true;
        }
    }

    /// Take what the server of `zone` said. Returns the parcel to put into the
    /// world now, with its number, if it is one and was not here before.
    pub fn hear(&mut self, zone: Zone, word: Word) -> Result<Option<Came>, ZoneError> {
        let Some(other) = self.others.get_mut(&zone) else {
            if let Some(early) = self.early.get_mut(&zone) {
                early.push(word);
            }
            return Ok(None);
        };
        match word {
            Word::Hello {
                ground,
                life,
                yours,
                kept,
                again,
            } => {
                if ground != self.own.ground {
                    return Err(ZoneError::OtherGround);
                }
                if again || (yours != 0 && yours != self.own.life) {
                    self.own.is_anew = true;
                }
                if other.known.life != life {
                    if other.known.life != 0 {
                        other.known.again = true;
                        tracing::warn!(
                            zone = other.name,
                            "This zone began anew, with another store"
                        );
                    }
                    other.known.life = life;
                    self.own.others_began += 1;
                    // Its numbers begin again, also for the cut on its way.
                    (other.known.came, other.kept) = (0, 0);
                    // That cut still has what goes there.
                    let cut = self.cut.iter_mut().filter(|(of, _)| *of == zone);
                    cut.for_each(|(_, came)| *came = 0);
                }
                // What it had from another store than this one is not from here.
                let kept = if yours == self.own.life { kept } else { 0 };
                if let Some(talk) = &mut other.talk {
                    talk.sent = Some(kept);
                    talk.told = talk.told.min(other.kept);
                }
                self.arrived(zone, kept);
                Ok(None)
            }
            Word::Kept { number } => {
                self.arrived(zone, number);
                Ok(None)
            }
            Word::Parcel { number, bytes } => {
                if number <= other.known.came || other.is_unread {
                    return Ok(None);
                }
                if number > other.known.came + 1 && other.known.came > 0 {
                    self.lost += number - other.known.came - 1;
                    tracing::error!(
                        zone = other.name,
                        missing = number - other.known.came - 1,
                        "Something from this zone never came: is this an older copy of the store?"
                    );
                }
                other.known.came = number;
                Ok(Some((number, bytes)))
            }
            Word::Shared { .. }
            | Word::Layers(_)
            | Word::LayersDone(_)
            | Word::Log(_)
            | Word::Search(_)
            | Word::Frames(_) => Ok(None),
        }
    }

    fn arrived(&mut self, zone: Zone, number: u64) {
        let Some(other) = self.others.get_mut(&zone) else {
            return;
        };
        while let Some(parcel) = other.parcels.pop_front() {
            if parcel.number > number || !parcel.kept {
                other.parcels.push_front(parcel);
                break;
            }
            self.done.push((zone, parcel.number));
        }
    }

    /// What there is to say to the other servers now.
    pub fn say(&mut self, mut to: impl FnMut(Zone, Word)) {
        for (zone, other) in &mut self.others {
            let Some(talk) = &mut other.talk else {
                continue;
            };
            let Some(sent) = &mut talk.sent else {
                continue;
            };
            for parcel in &other.parcels {
                if !parcel.kept {
                    break;
                }
                if parcel.number > *sent {
                    *sent = parcel.number;
                    let word = Word::Parcel {
                        number: parcel.number,
                        bytes: Arc::clone(&parcel.bytes),
                    };
                    to(*zone, word);
                }
            }
            if other.kept > talk.told {
                talk.told = other.kept;
                to(*zone, Word::Kept { number: other.kept });
            }
        }
    }

    /// The zones that may be sent something, now or by a server that goes on
    /// from this store: a zone rests only when it is none of them, for one that
    /// rests answers nobody.
    pub fn waits_for(&self) -> Vec<Zone> {
        let waits = |(zone, other): &(&Zone, &Other)| {
            !other.parcels.is_empty() || self.done.iter().any(|(to, _)| to == *zone)
        };
        let waits = self.others.iter().filter(waits);
        waits.map(|(zone, _)| *zone).collect()
    }

    /// How often another zone was met with a store that was new to this one: who
    /// went on from here before the last time may be in none.
    pub fn others_began(&self) -> u64 {
        self.own.others_began
    }

    /// Whether this store may have begun after an earlier one was lost, so that
    /// somebody it does not know may be in another zone. One that is new cannot
    /// know that until every zone has said whether it knew an earlier one.
    pub fn may_have_forgotten(&mut self, map: &ZoneMap) -> bool {
        let mut others = self.others.iter();
        if others.all(|(zone, other)| other.known.life != 0 || map.rests(*zone)) {
            self.own.may_be_anew = false;
        }
        self.own.may_be_anew || self.own.is_anew
    }

    /// The zones that so much waits for that nothing more is to go there now.
    /// What was sent is kept whatever happens, so this is the only limit.
    pub fn full(&self) -> BTreeSet<Zone> {
        self.full_from(self.most_parcels, MOST_BYTES)
    }

    fn full_from(&self, parcels: usize, bytes: usize) -> BTreeSet<Zone> {
        let full = |other: &Other| other.parcels.len() >= parcels || other.bytes() >= bytes;
        let full = self.others.iter().filter(|(_, other)| full(other));
        full.map(|(zone, _)| *zone).collect()
    }

    pub fn backlog(&self) -> Backlog {
        let others = || self.others.values();
        Backlog {
            parcels: others().map(|other| other.parcels.len()).sum(),
            bytes: others().map(Other::bytes).sum(),
            unread: others().filter(|other| other.is_unread).count(),
            lost: self.lost,
        }
    }

    /// What is on its way from here, or waits to be.
    pub fn parcels(&self) -> impl Iterator<Item = &[u8]> {
        let parcels = self.others.values().flat_map(|other| &other.parcels);
        parcels.map(|parcel| &*parcel.bytes)
    }

    /// How many parcels this store may have: those on their way, those that wait
    /// for a server that is not there, and those that arrived since its last cut.
    pub fn waiting(&self) -> usize {
        let on_their_way = self.others.values().map(|other| other.parcels.len());
        on_their_way.sum::<usize>() + self.done.len()
    }
}

#[cfg(test)]
#[path = "moves_tests.rs"]
mod tests;
