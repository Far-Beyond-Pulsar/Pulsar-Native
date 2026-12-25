//! Who hears what a player says ([`pulsar_scene_model::talk`]). It is passed
//! on as it comes, on the network thread: a voice does not wait for the game.

use std::collections::{BTreeMap, HashMap};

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

/// See the module. Players are numbered as on the connection; the one who
/// plays on this machine is 0.
#[derive(Default)]
pub(super) struct Voices {
    speakers: BTreeMap<u32, Speaker>,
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
        let Some(speaks) = speaks else {
            self.speakers.remove(&player);
            return;
        };
        match self.speakers.get_mut(&player) {
            Some(speaker) => speaker.speaks = speaks,
            None => {
                let allowance = Allowance::new(PACKETS_PER_S, now);
                self.speakers.insert(player, Speaker { speaks, allowance });
            }
        }
    }

    pub fn forget(&mut self, player: u32) {
        self.speakers.remove(&player);
        self.heard.remove(&player);
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Player `from` says something. The number of their character, and which
    /// of `players`, each with where they hear from, hear it. `None`: they may
    /// not talk, or not so much.
    pub fn spread(
        &mut self,
        from: u32,
        players: impl Iterator<Item = (u32, [f64; 3])> + Clone,
        now: u64,
    ) -> Option<(u32, Vec<Listener>)> {
        let speaker = self.speakers.get_mut(&from)?;
        if !speaker.allowance.take(now) {
            return None;
        }
        let Speaks {
            net,
            reach,
            channel,
        } = &self.speakers.get(&from)?.speaks;
        let place = players.clone().find(|(player, _)| *player == from);
        let mut listeners = Vec::new();
        for (player, at) in players.filter(|(player, _)| *player != from) {
            let theirs = self.speakers.get(&player);
            let by_channel = !channel.is_empty()
                && theirs.is_some_and(|theirs| theirs.speaks.channel == *channel);
            let far = place.map_or(f64::INFINITY, |(_, from)| {
                let square = |axis: usize| (from[axis] - at[axis]).powi(2);
                (0..3).map(square).sum::<f64>().sqrt()
            });
            let is_near = *reach > 0.0 && far <= f64::from(*reach) + MARGIN;
            if !by_channel && !is_near {
                continue;
            }
            let far = if by_channel { 0.0 } else { far };
            if makes_room(self.heard.entry(player).or_default(), from, far, now) {
                listeners.push(Listener { player, by_channel });
            }
        }
        Some((*net, listeners))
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
        let heard = voices.spread(from, players.iter().copied(), 0);
        let (_, listeners) = heard.expect("they may talk");
        let listeners = listeners.iter();
        listeners.map(|l| (l.player, l.by_channel)).collect()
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
        assert!(voices.spread(2, players.iter().copied(), 0).is_none());
        voices.set(1, None, 0);
        assert!(voices.spread(1, players.iter().copied(), 0).is_none());
    }

    #[test]
    fn a_player_hears_the_nearest_of_a_crowd() {
        let mut voices = Voices::default();
        let mut players = vec![(0, at(0.0))];
        for player in 1..=20 {
            voices.set(player, speaks(100.0, ""), 0);
            players.push((player, at(f64::from(21 - player) * 4.0)));
        }
        let mut heard_by_0 = |now: u64, from: u32| {
            let spread = voices.spread(from, players.iter().copied(), now);
            let (_, listeners) = spread.expect("they may talk");
            listeners.iter().any(|listener| listener.player == 0)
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
        let players = [(1, at(0.0)), (2, at(1.0))];
        let mut passed = 0;
        for packet in 0..2_000u64 {
            // A thousand a second.
            let spread = voices.spread(1, players.iter().copied(), packet * 1_000);
            passed += usize::from(spread.is_some());
        }
        assert!((150..=190).contains(&passed), "{passed}");
    }
}
