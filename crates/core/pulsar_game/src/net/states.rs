//! What plugins simulate for a whole level
//! ([`pulsar_class::replication::ReplicatedStateRegistration`]) on its way from the
//! server to the players. Of each key only the newest is kept and sent: a
//! player who falls behind is not told what was true in between, and who
//! joins late is told what is true now.

use std::collections::{BTreeMap, HashMap};

use bincode::{Decode, Encode};
use pulsar_class::replication;
use pulsar_scenedb::World;

/// The newest of a key, as its plugin wrote it. Empty when there is nothing
/// with that key any more.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(super) struct Piece {
    pub state: String,
    pub key: u64,
    pub bytes: Vec<u8>,
}

/// What is new of all states.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
pub(super) struct News {
    /// Nothing that was told before counts.
    pub anew: bool,
    pub pieces: Vec<Piece>,
}

/// What is new of the states that `is_told` says, by their names.
pub(super) fn news(world: &World, anew: bool, is_told: impl Fn(&str) -> bool) -> News {
    let mut pieces = Vec::new();
    for state in replication::states().filter(|state| is_told(state.name)) {
        (state.news)(world, anew, &mut |key, bytes| {
            pieces.push(Piece {
                state: state.name.to_owned(),
                key,
                bytes,
            });
        });
    }
    News { anew, pieces }
}

/// The newest of every key, in the order it was said in.
#[derive(Default)]
pub(super) struct Row {
    /// Each by its place in that order.
    told: BTreeMap<u64, Told>,
    by_key: HashMap<(String, u64), u64>,
    next: u64,
}

struct Told {
    message: Vec<u8>,
    /// The key that ended with it: only those who heard of it need to know.
    ends: Option<(String, u64)>,
}

impl Row {
    /// Adds what is said of a key now, as `message`.
    pub fn say(&mut self, piece: &Piece, message: Vec<u8>) {
        let key = (piece.state.clone(), piece.key);
        let ends = piece.bytes.is_empty().then(|| key.clone());
        if let Some(before) = self.by_key.insert(key, self.next) {
            self.told.remove(&before);
        }
        self.told.insert(self.next, Told { message, ends });
        self.next += 1;
    }

    /// Hands `send` what is said from place `heard` on, until it does not
    /// take any more. Returns the place to go on from.
    pub fn tell(&self, heard: u64, mut send: impl FnMut(&[u8]) -> bool) -> u64 {
        for (place, told) in self.told.range(heard..) {
            if !send(&told.message) {
                return *place;
            }
        }
        self.next
    }

    /// Everyone was told all before place `heard`: who comes later need not
    /// know of what ended there.
    pub fn heard(&mut self, heard: u64) {
        let ended = self
            .told
            .range(..heard)
            .filter(|(_, told)| told.ends.is_some());
        for place in ended.map(|(place, _)| *place).collect::<Vec<_>>() {
            let told = self.told.remove(&place);
            if let Some(key) = told.and_then(|told| told.ends) {
                self.by_key.remove(&key);
            }
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// What a player heard and has not taken in.
#[derive(Default)]
pub(super) struct Waiting(Vec<(u32, Piece)>);

impl Waiting {
    /// `since`: when the level it is of began.
    pub fn add(&mut self, since: u32, piece: Piece) {
        // Often the plugin is not here yet while the level loads.
        self.0
            .retain(|(_, old)| (old.key, &old.state) != (piece.key, &piece.state));
        self.0.push((since, piece));
    }

    /// Hand the plugins what is of the level that began at `since`. What is
    /// of a later level waits for it.
    pub fn take_in(&mut self, world: &mut World, since: u32) {
        self.0.retain(|(of, piece)| {
            if *of != since {
                return *of > since;
            }
            let Some(state) = replication::states().find(|state| state.name == piece.state) else {
                tracing::error!(
                    "The server tells of {}, which this game does not know",
                    piece.state
                );
                return false;
            };
            match (state.hear)(world, piece.key, &piece.bytes) {
                Ok(taken) => !taken,
                Err(error) => {
                    tracing::error!(
                        "What the server said of {} is not here: {error}",
                        state.name
                    );
                    false
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn say(row: &mut Row, key: u64, bytes: &[u8]) {
        let piece = Piece {
            state: "test".into(),
            key,
            bytes: bytes.to_vec(),
        };
        row.say(&piece, [&[key as u8], bytes].concat());
    }

    fn all(row: &Row, heard: u64) -> (Vec<Vec<u8>>, u64) {
        let mut told = Vec::new();
        let next = row.tell(heard, |message| {
            told.push(message.to_vec());
            true
        });
        (told, next)
    }

    #[test]
    fn a_player_is_told_the_newest_of_each_key_once() {
        let mut row = Row::default();
        for round in 0..100 {
            say(&mut row, 1, &[round]);
            say(&mut row, 2, &[round]);
        }
        let (told, heard) = all(&row, 0);
        assert_eq!(told, [[1, 99], [2, 99]]);
        assert_eq!(all(&row, heard).0, Vec::<Vec<u8>>::new());
        say(&mut row, 1, &[7]);
        assert_eq!(all(&row, heard).0, [[1, 7]]);
        // A slow one goes on where it stopped, with what is new by then.
        let mut room = 1;
        let slow = row.tell(0, |_| {
            room -= 1;
            room >= 0
        });
        say(&mut row, 2, &[8]);
        assert_eq!(all(&row, slow).0, [[1, 7], [2, 8]]);
    }

    #[test]
    fn what_ended_is_told_to_those_who_heard_of_it() {
        let mut row = Row::default();
        say(&mut row, 1, &[1]);
        say(&mut row, 2, &[1]);
        let (_, early) = all(&row, 0);
        say(&mut row, 1, &[]);
        row.heard(early);
        assert_eq!(all(&row, early).0, [vec![1]]);
        let (_, early) = all(&row, early);
        row.heard(early);
        assert_eq!(all(&row, 0).0, [[2, 1]], "who comes late");
        assert_eq!(row.by_key.len(), 1);
    }
}
