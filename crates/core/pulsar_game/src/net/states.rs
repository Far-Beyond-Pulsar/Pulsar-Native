//! What plugins simulate for a whole level
//! ([`pulsar_class::replication::ReplicatedStateRegistration`]) on its way from the
//! server to the players. Of each key only the newest is kept and sent: a
//! player who falls behind is not told what was true in between, and who
//! joins late is told what is true now.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use glam::DVec3;

use bincode::{Decode, Encode};
use pulsar_class::replication;
use pulsar_scenedb::World;

/// The metres a player goes before what was too far away is looked through again.
/// Little next to how early they are told, and few looks.
const LOOK_AGAIN_AFTER: f64 = 16.0;

/// The newest of a key, as its plugin wrote it. Empty when there is nothing
/// with that key any more.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(super) struct Piece {
    pub state: String,
    pub key: u64,
    pub bytes: Vec<u8>,
}

/// Who is told of a piece: whoever looks from this close to this place in the
/// world, in metres. `None` for everyone.
pub(super) type Near = Option<([f64; 3], f64)>;

/// What is new of all states.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
pub(super) struct News {
    /// Nothing that was told before counts.
    pub anew: bool,
    pub pieces: Vec<(Piece, Near)>,
}

/// What is new of the states that `is_told` says, by their names.
pub(super) fn news(world: &World, anew: bool, is_told: impl Fn(&str) -> bool) -> News {
    let mut pieces = Vec::new();
    for state in replication::states().filter(|state| is_told(state.name)) {
        (state.news)(world, anew, &mut |key, bytes| {
            let piece = Piece {
                state: state.name.to_owned(),
                key,
                bytes,
            };
            pieces.push((piece, None));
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
    near: Near,
    /// The key that ended with it: only those who heard of it need to know.
    ends: Option<(String, u64)>,
}

impl Row {
    /// Adds what is said of a key now, as `message`, for those who are `near`.
    pub fn say(&mut self, piece: &Piece, near: Near, message: Vec<u8>) {
        let key = (piece.state.clone(), piece.key);
        let ends = piece.bytes.is_empty().then(|| key.clone());
        if let Some(before) = self.by_key.insert(key, self.next) {
            self.told.remove(&before);
        }
        let told = Told {
            message,
            near,
            ends,
        };
        self.told.insert(self.next, told);
        self.next += 1;
    }

    /// Hands `send` what `player`, who looks from `from`, did not hear yet, until
    /// it does not take any more. What they are too far from waits until they
    /// come near.
    pub fn tell(
        &self,
        player: &mut Listener,
        from: Option<[f64; 3]>,
        mut send: impl FnMut(&[u8]) -> bool,
    ) {
        let is_near = |told: &Told| {
            told.near.is_none_or(|(at, reach)| {
                from.is_some_and(|from| DVec3::from(from).distance(at.into()) <= reach)
            })
        };
        if player.has_moved(from) {
            let mut passed = std::mem::take(&mut player.passed);
            let mut is_full = false;
            passed.retain(|place| {
                // Something newer took its place.
                let Some(told) = self.told.get(place) else {
                    return false;
                };
                is_full |= !is_full && is_near(told) && !send(&told.message);
                is_full || !is_near(told)
            });
            player.passed = passed;
            if is_full {
                player.looked_from = None;
                return;
            }
        }
        for (place, told) in self.told.range(player.heard..) {
            player.heard = *place;
            if !is_near(told) {
                player.passed.insert(*place);
            } else if !send(&told.message) {
                return;
            }
        }
        player.heard = self.next;
    }

    /// Everyone was told all before place `heard`: who comes later need not
    /// know of what ended there.
    pub fn heard(&mut self, heard: u64) {
        let ended = self
            .told
            .range(..heard)
            .filter(|(_, told)| told.ends.is_some());
        #[expect(
            clippy::needless_collect,
            reason = "the loop removes from the map the range borrows"
        )]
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

/// How far a player got in a [`Row`].
#[derive(Default)]
pub(super) struct Listener {
    /// The place to go on from.
    pub heard: u64,
    /// The places before that they were too far from.
    passed: BTreeSet<u64>,
    /// From where those were last looked through.
    looked_from: Option<[f64; 3]>,
}

impl Listener {
    /// Whether something they passed over may be near now.
    fn has_moved(&mut self, from: Option<[f64; 3]>) -> bool {
        let Some(from) = from.filter(|_| !self.passed.is_empty()) else {
            return false;
        };
        let moved = self
            .looked_from
            .is_none_or(|before| DVec3::from(before).distance(from.into()) >= LOOK_AGAIN_AFTER);
        if moved {
            self.looked_from = Some(from);
        }
        moved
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

    /// The pieces of the state `name` of the level that began at `since`, which
    /// no plugin takes.
    pub fn take(&mut self, name: &str, since: u32) -> Vec<Piece> {
        let is_it = |(of, piece): &mut (u32, Piece)| *of == since && piece.state == name;
        let taken = self.0.extract_if(.., is_it);
        taken.map(|(_, piece)| piece).collect()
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
        row.say(&piece, None, [&[key as u8], bytes].concat());
    }

    fn all(row: &Row, heard: u64) -> (Vec<Vec<u8>>, u64) {
        let mut player = Listener {
            heard,
            ..Listener::default()
        };
        let told = hear(row, &mut player, 0.0, usize::MAX);
        (told, player.heard)
    }

    /// What `player` hears at `x`, at most `room` messages.
    fn hear(row: &Row, player: &mut Listener, x: f64, room: usize) -> Vec<Vec<u8>> {
        let mut told = Vec::new();
        row.tell(player, Some([x, 0.0, 0.0]), |message| {
            let fits = told.len() < room;
            if fits {
                told.push(message.to_vec());
            }
            fits
        });
        told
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
        let mut slow = Listener::default();
        assert_eq!(hear(&row, &mut slow, 0.0, 1), [[2, 99]]);
        say(&mut row, 2, &[8]);
        assert_eq!(hear(&row, &mut slow, 0.0, 9), [[1, 7], [2, 8]]);
    }

    #[test]
    fn what_is_far_away_is_told_to_who_comes_near() {
        let mut row = Row::default();
        let mut say_at = |key: u8, x: f64, byte: u8| {
            let piece = Piece {
                state: "test".into(),
                key: key.into(),
                bytes: vec![byte],
            };
            row.say(&piece, Some(([x, 0.0, 0.0], 100.0)), vec![key, byte]);
        };
        (0..5).for_each(|key| say_at(key, 1000.0, 1));
        say_at(9, 0.0, 1);
        let mut player = Listener::default();
        assert_eq!(hear(&row, &mut player, 0.0, 9), [[9, 1]]);
        assert!(hear(&row, &mut player, 500.0, 9).is_empty());
        // One of them changed meanwhile: only that is told, and once.
        let piece = Piece {
            state: "test".into(),
            key: 1,
            bytes: vec![2],
        };
        row.say(&piece, Some(([1000.0, 0.0, 0.0], 100.0)), vec![1, 2]);
        // There is no room for all of them at once.
        assert_eq!(hear(&row, &mut player, 950.0, 2), [[0, 1], [2, 1]]);
        assert_eq!(hear(&row, &mut player, 950.0, 9), [[3, 1], [4, 1], [1, 2]]);
        assert!(hear(&row, &mut player, 1000.0, 9).is_empty());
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
