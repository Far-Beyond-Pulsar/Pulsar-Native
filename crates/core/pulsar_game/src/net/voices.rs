//! Who hears what a player says ([`pulsar_scene_model::talk`]). It is passed
//! on as it comes, on the network thread: a voice does not wait for the game.
//!
//! What a packet costs goes by how many hear it, not by how many players there
//! are: those near are found by the cell of the world they listen in, and
//! those of a channel by its name.

use std::collections::{BTreeSet, HashMap};

use super::allowance::Allowance;
use super::orders::Speaks;

/// Packets a player may send each second, of which speech takes 50.
const PACKETS_PER_S: f64 = 60.0;
/// The most bytes of one.
pub(super) const MAX_VOICE: usize = 512;
/// How much further than their reach somebody is passed on, in metres: players
/// have moved since the game last said where they are, and hear from where
/// their camera is.
const MARGIN: f64 = 10.0;
/// How many a player hears at once, the nearest. More are not understood, and
/// each costs everyone bytes.
const MOST_HEARD: usize = 8;
/// How long after their last packet somebody still speaks: one of
/// [`MOST_HEARD`] does not lose their place between two words.
const PAUSE_US: u64 = 500_000;
/// Another one takes that place if they are this much nearer.
const NEARER: f64 = 0.8;
/// The sides of a cell, in metres: about how far a voice reaches.
const CELL: f64 = 32.0;

struct Speaker {
    speaks: Speaks,
    allowance: Allowance,
}

/// Somebody a player hears.
struct Talking {
    player: u32,
    last_us: u64,
    /// How far away; those of the player's channel are at 0.
    far: f64,
}

type Cell = [i64; 3];

/// Where players listen.
#[derive(Default)]
struct Ears {
    at: HashMap<u32, [f64; 3]>,
    cells: HashMap<Cell, Vec<u32>>,
}

/// See the module. Players are numbered as on the connection; the one who
/// plays on this machine is 0. Those whose connection another gateway of the
/// world has speak here and do not listen; their numbers are the world's,
/// which are none of a connection.
#[derive(Default)]
pub(super) struct Voices {
    speakers: HashMap<u32, Speaker>,
    /// The speakers of each channel.
    channels: HashMap<String, BTreeSet<u32>>,
    ears: Ears,
    /// Whom each player hears.
    heard: HashMap<u32, Vec<Talking>>,
}

/// Somebody who hears a packet, and whether that is over a channel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Listener {
    pub player: u32,
    pub by_channel: bool,
}

impl Voices {
    /// What the character of `player` says of who may hear them.
    pub fn set(&mut self, player: u32, speaks: Option<Speaks>, now: u64) {
        self.leave_channel(player);
        let Some(speaks) = speaks else {
            self.speakers.remove(&player);
            return;
        };
        if !speaks.channel.is_empty() {
            let channel = self.channels.entry(speaks.channel.clone());
            channel.or_default().insert(player);
        }
        match self.speakers.get_mut(&player) {
            Some(speaker) => speaker.speaks = speaks,
            None => {
                let allowance = Allowance::new(PACKETS_PER_S, now);
                self.speakers.insert(player, Speaker { speaks, allowance });
            }
        }
    }

    fn leave_channel(&mut self, player: u32) {
        let Some(speaker) = self.speakers.get(&player) else {
            return;
        };
        let channel = &speaker.speaks.channel;
        if let Some(players) = self.channels.get_mut(channel) {
            players.remove(&player);
            if players.is_empty() {
                self.channels.remove(channel);
            }
        }
    }

    /// Player `player` listens at `at`; `None`: nowhere.
    pub fn listen(&mut self, player: u32, at: Option<[f64; 3]>) {
        self.ears.put(player, at);
    }

    pub fn forget(&mut self, player: u32) {
        self.leave_channel(player);
        self.speakers.remove(&player);
        self.ears.put(player, None);
        self.heard.remove(&player);
    }

    /// Nobody speaks any more. Those who listen stay where they are.
    pub fn clear(&mut self) {
        let ears = std::mem::take(&mut self.ears);
        *self = Self {
            ears,
            ..Self::default()
        };
    }

    /// Player `player` says something: who may hear it, and where they are.
    /// `None`: they may not talk, or not so much.
    pub fn say(&mut self, player: u32, now: u64) -> Option<(Speaks, Option<[f64; 3]>)> {
        let speaker = self.speakers.get_mut(&player)?;
        let may = speaker.allowance.take(now);
        may.then(|| (speaker.speaks.clone(), self.ears.at.get(&player).copied()))
    }

    /// Who hears what `from` says `at` there; `None`: nowhere, and only their
    /// channel hears it.
    pub fn spread(
        &mut self,
        from: u32,
        speaks: &Speaks,
        at: Option<[f64; 3]>,
        now: u64,
    ) -> Vec<Listener> {
        let mut listeners = Vec::new();
        let on_channel = self.channels.get(&speaks.channel);
        for &player in on_channel.into_iter().flatten() {
            if player != from
                && self.ears.at.contains_key(&player)
                && makes_room(self.heard.entry(player).or_default(), from, 0.0, now)
            {
                listeners.push(Listener {
                    player,
                    by_channel: true,
                });
            }
        }
        let at = at.filter(|_| speaks.reach > 0.0);
        let Some(at) = at else {
            return listeners;
        };
        self.ears
            .near(at, f64::from(speaks.reach) + MARGIN, |player, far| {
                if player != from
                    && !on_channel.is_some_and(|players| players.contains(&player))
                    && makes_room(self.heard.entry(player).or_default(), from, far, now)
                {
                    listeners.push(Listener {
                        player,
                        by_channel: false,
                    });
                }
            });
        listeners
    }
}

fn cell_of(at: [f64; 3]) -> Cell {
    at.map(|x| (x / CELL).floor() as i64)
}

impl Ears {
    fn put(&mut self, player: u32, at: Option<[f64; 3]>) {
        let before = match at {
            Some(at) => self.at.insert(player, at),
            None => self.at.remove(&player),
        };
        let (before, now) = (before.map(cell_of), at.map(cell_of));
        if before == now {
            return;
        }
        if let Some(cell) = before {
            if let Some(players) = self.cells.get_mut(&cell) {
                players.retain(|other| *other != player);
                if players.is_empty() {
                    self.cells.remove(&cell);
                }
            }
        }
        if let Some(cell) = now {
            self.cells.entry(cell).or_default().push(player);
        }
    }

    /// Everybody no further than `reach` from `from`, and how far that is.
    fn near(&self, from: [f64; 3], reach: f64, mut hears: impl FnMut(u32, f64)) {
        let mut hear = |player: u32| {
            let at = self.at[&player];
            let square = |axis: usize| (from[axis] - at[axis]).powi(2);
            let far = (0..3).map(square).sum::<f64>().sqrt();
            if far <= reach {
                hears(player, far);
            }
        };
        let (low, high) = (from.map(|x| x - reach), from.map(|x| x + reach));
        let (low, high) = (cell_of(low), cell_of(high));
        let sides = [0, 1, 2].map(|axis| (high[axis] as f64 - low[axis] as f64) + 1.0);
        if sides.iter().product::<f64>() > self.cells.len() as f64 {
            self.at.keys().copied().for_each(hear);
            return;
        }
        for x in low[0]..=high[0] {
            for y in low[1]..=high[1] {
                for z in low[2]..=high[2] {
                    let players = self.cells.get(&[x, y, z]);
                    players.into_iter().flatten().copied().for_each(&mut hear);
                }
            }
        }
    }
}

/// Whether a player who hears `heard` hears `player` too, who is so `far`
/// away.
fn makes_room(heard: &mut Vec<Talking>, player: u32, far: f64, now: u64) -> bool {
    let talking = Talking {
        player,
        last_us: now,
        far,
    };
    if let Some(known) = heard.iter_mut().find(|known| known.player == player) {
        *known = talking;
        return true;
    }
    heard.retain(|known| now.saturating_sub(known.last_us) < PAUSE_US);
    if heard.len() < MOST_HEARD {
        heard.push(talking);
        return true;
    }
    let farthest = heard.iter_mut().max_by(|a, b| a.far.total_cmp(&b.far));
    match farthest {
        Some(farthest) if far < farthest.far * NEARER => {
            *farthest = talking;
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speaks(reach: f32, channel: &str) -> Option<Speaks> {
        Some(Speaks {
            net: 70,
            reach,
            channel: channel.to_owned(),
        })
    }

    fn at(x: f64) -> [f64; 3] {
        [x, 0.0, 0.0]
    }

    /// Who hears `from`, and who of them over a channel.
    fn hear(voices: &mut Voices, from: u32, players: &[(u32, [f64; 3])]) -> Vec<(u32, bool)> {
        for (player, at) in players {
            voices.listen(*player, Some(*at));
        }
        said(voices, from, 0).expect("they may talk")
    }

    fn said(voices: &mut Voices, from: u32, now: u64) -> Option<Vec<(u32, bool)>> {
        let (speaks, at) = voices.say(from, now)?;
        let listeners = voices.spread(from, &speaks, at, now).into_iter();
        let mut listeners: Vec<_> = listeners.map(|l| (l.player, l.by_channel)).collect();
        listeners.sort_unstable();
        Some(listeners)
    }

    #[test]
    fn those_near_hear_a_player_and_those_on_the_channel_wherever_they_are() {
        let mut voices = Voices::default();
        voices.set(1, speaks(20.0, "red"), 0);
        voices.set(3, speaks(20.0, "red"), 0);
        voices.set(4, speaks(0.0, "blue"), 0);
        let players = [
            (0, at(25.0)),
            (1, at(0.0)),
            (2, at(31.0)),
            (3, at(9_000.0)),
            (4, at(-5.0)),
        ];
        assert_eq!(
            hear(&mut voices, 1, &players),
            [(0, false), (3, true), (4, false)]
        );
        // Who has no reach is on the radio alone, and nobody is on blue.
        assert_eq!(hear(&mut voices, 4, &players), []);
        voices.set(3, speaks(20.0, ""), 0);
        assert_eq!(hear(&mut voices, 1, &players), [(0, false), (4, false)]);
        // Two on no channel are not on one together.
        voices.set(1, speaks(20.0, ""), 0);
        assert_eq!(hear(&mut voices, 1, &players), [(0, false), (4, false)]);
        // A character whose player may not talk.
        assert!(said(&mut voices, 2, 0).is_none());
        voices.set(1, None, 0);
        assert!(said(&mut voices, 1, 0).is_none());
    }

    #[test]
    fn who_speaks_at_another_gateway_is_heard_as_one_here() {
        let mut voices = Voices::default();
        voices.set(1, speaks(20.0, "red"), 0);
        voices.set(2, speaks(20.0, ""), 0);
        for (player, x) in [(1, 9_000.0), (2, 5.0), (3, 40.0)] {
            voices.listen(player, Some(at(x)));
        }
        let from = (2 << 24) + 1;
        let red = speaks(20.0, "red").unwrap();
        let mut heard = |place| voices.spread(from, &red, place, 0);
        let (near, far) = (
            Listener {
                player: 2,
                by_channel: false,
            },
            Listener {
                player: 1,
                by_channel: true,
            },
        );
        assert_eq!(heard(Some(at(0.0))), [far, near]);
        assert_eq!(heard(None), [far], "a character that is nowhere");
        // Nobody listens at two places.
        voices.listen(2, Some(at(-70.0)));
        assert_eq!(voices.spread(from, &red, Some(at(0.0)), 0), [far]);
        assert_eq!(voices.spread(from, &red, Some(at(-60.0)), 0), [far, near]);
        voices.forget(1);
        voices.listen(2, None);
        assert_eq!(voices.spread(from, &red, Some(at(-60.0)), 0), []);
        assert!(voices.channels.is_empty() && voices.ears.cells.len() == 1);
    }

    #[test]
    fn cells_and_a_look_at_everybody_find_the_same() {
        // Places without order, in a square of 600 m.
        let mut seed = 7u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f64::from(seed >> 8) / f64::from(1 << 24) * 600.0 - 300.0
        };
        let places: Vec<[f64; 3]> = (0..400).map(|_| [next(), next() / 10.0, next()]).collect();
        let mut ears = Ears::default();
        for (player, at) in (0..).zip(&places) {
            // They walked there.
            ears.put(player, Some(at.map(|x| x + 45.0)));
            ears.put(player, Some(*at));
        }
        for reach in [1.0, 30.0, 100.0, 5_000.0, f64::INFINITY] {
            let mut found = Vec::new();
            ears.near(places[0], reach, |player, _| found.push(player));
            found.sort_unstable();
            let far = |at: &[f64; 3]| {
                let square = |axis: usize| (places[0][axis] - at[axis]).powi(2);
                (0..3).map(square).sum::<f64>().sqrt()
            };
            let all = (0..).zip(&places).filter(|(_, at)| far(at) <= reach);
            let all: Vec<u32> = all.map(|(player, _)| player).collect();
            assert_eq!(found, all, "within {reach} m");
        }
    }

    #[test]
    fn a_player_hears_the_nearest_of_a_crowd() {
        let mut voices = Voices::default();
        voices.listen(0, Some(at(0.0)));
        for player in 1..=20 {
            voices.set(player, speaks(100.0, ""), 0);
            voices.listen(player, Some(at(f64::from(21 - player) * 4.0)));
        }
        let mut heard_by_0 = |now: u64, from: u32| {
            let listeners = said(&mut voices, from, now).expect("they may talk");
            listeners.contains(&(0, false))
        };
        // From the farthest to the nearest: each of these is much nearer than
        // the farthest that is heard.
        for player in 1..=20 {
            heard_by_0(0, player);
        }
        let heard: Vec<u32> = (1..=20).filter(|player| heard_by_0(1, *player)).collect();
        assert_eq!(heard.len(), MOST_HEARD, "{heard:?}");
        assert!(heard.contains(&20) && heard.contains(&19), "{heard:?}");
        assert!(!heard.contains(&1), "{heard:?}");
        // The others are quiet: there is room.
        assert!(heard_by_0(PAUSE_US + 2, 1));
    }

    #[test]
    fn a_player_can_not_send_more_than_a_voice() {
        let mut voices = Voices::default();
        voices.set(1, speaks(20.0, ""), 0);
        let mut passed = 0;
        for packet in 0..2_000u64 {
            // A thousand a second.
            passed += usize::from(voices.say(1, packet * 1_000).is_some());
        }
        assert!((150..=190).contains(&passed), "{passed}");
    }
}
