//! What the two sides say to each other. The state of objects itself is
//! `pulsar_scenedb::cells`' datagrams, from the server only.

use bincode::config::{self, Configuration, Limit, LittleEndian, Varint};
use bincode::{Decode, Encode};
use engine_backend::scene::level_streaming::layers::LayerState;
use pulsar_scene_model::piloted::{Ask, Stand};
use pulsar_scenedb::cells::Ack;
use pulsar_scenedb::stream::FrameKey;

use super::states;
use crate::logs::Piece;

/// Changed whenever a message or the state layout changes.
pub(super) const PROTOCOL: u32 = 23;

/// Most bytes the arguments of one call may take.
pub(super) const MAX_CALL: usize = 4096;

/// Call function `function` of the object's class (its place in
/// `Module::remote`). Goes both ways, as a message or [`Loose`].
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(super) struct Call {
    pub net: u32,
    pub function: u16,
    pub args: Vec<u8>,
    /// Of a player's: the server's tick they were shown when they made it,
    /// between two of them. What they did, they did to what they saw then
    /// ([`pulsar_scene_model::past`]).
    pub seen: Option<f64>,
}

/// Most asks one datagram carries: a second's.
const MAX_ASKS: usize = 64;

/// Most objects one datagram says something of in [`Loose::Steers`].
pub(super) const MAX_STEERED: usize = 16;

/// Most bytes of asks in one: what fits.
pub(super) const MAX_STEERED_BYTES: usize = 960;

/// Most objects one datagram says something of in [`Loose::Answers`]: what fits
/// when each says as much as it may.
pub(super) const MAX_ANSWERED: usize = 8;

/// What a player asks of an object of theirs ([`pulsar_scene_model::helm`]).
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(super) struct Steered {
    pub net: u32,
    pub asks: Vec<u8>,
}

/// What the server's plugin says to that ([`pulsar_scene_model::helm`]).
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(super) struct Answered {
    pub net: u32,
    pub answer: Vec<u8>,
}

/// What goes in a datagram of its own and is not sent again when it got lost.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(super) enum Loose {
    Call(Call),
    /// What the player asks of their character
    /// ([`pulsar_scene_model::piloted`]): the asks from number `first` on, one
    /// after the other. Each is sent until the server has answered it. As
    /// long as a player holds a key they are the same, so equal ones that
    /// follow each other are written once, after how many they are.
    Asks {
        /// [`ServerMessage::Controls::turn`].
        turn: u32,
        first: u32,
        asks: Vec<u8>,
    },
    Stood(Stood),
    /// What the player asks of other objects of theirs. All they ask goes
    /// again and again, so one that gets lost is not missed.
    Steers {
        /// How many the player sent, with this one: the newest counts.
        number: u32,
        steered: Vec<Steered>,
    },
    /// How objects of the player's go where the server has them, for that
    /// player.
    Answers(Vec<Answered>),
    /// A packet of what a player says ([`pulsar_scene_model::talk`]), from
    /// them.
    Say(Vec<u8>),
    /// The same, for one who hears it.
    Voice(Voice),
}

/// A packet of what `player` says.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(super) struct Voice {
    pub player: u32,
    /// Their character. It may be out of range.
    pub net: u32,
    /// They are on a channel with who hears it.
    pub by_channel: bool,
    pub packet: Vec<u8>,
}

/// How a player's character stands after a step, for that player.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
pub(super) struct Stood {
    /// [`ServerMessage::Controls::turn`].
    pub turn: u32,
    pub number: u32,
    /// [`Stand::frame`].
    frame: Option<u64>,
    position: [f64; 3],
    stance: Option<[f32; 4]>,
    velocity: [f32; 2],
    vertical: f32,
    drift: [f32; 2],
    grounded: bool,
    height: f32,
    sinks: f32,
}

impl Stood {
    pub fn new(turn: u32, number: u32, stand: Stand) -> Self {
        let Stand {
            frame,
            position,
            stance,
            velocity,
            vertical,
            drift,
            grounded,
            height,
            sinks,
        } = stand;
        Self {
            turn,
            number,
            frame,
            position,
            stance,
            velocity,
            vertical,
            drift,
            grounded,
            height,
            sinks,
        }
    }

    pub fn stand(&self) -> Stand {
        Stand {
            frame: self.frame,
            position: self.position,
            stance: self.stance,
            velocity: self.velocity,
            vertical: self.vertical,
            drift: self.drift,
            grounded: self.grounded,
            height: self.height,
            sinks: self.sinks,
        }
    }
}

/// The newest of `asks`, which are numbered one after the other. `None` when
/// there are none.
pub(super) fn write_asks(
    turn: u32,
    asks: impl DoubleEndedIterator<Item = (u32, Ask)> + ExactSizeIterator,
) -> Option<Loose> {
    let skipped = asks.len().saturating_sub(MAX_ASKS);
    let mut asks = asks.skip(skipped).peekable();
    let (first, _) = *asks.peek()?;
    let asks = write_ask_bytes(asks.map(|(_, ask)| ask));
    Some(Loose::Asks { turn, first, asks })
}

/// What [`read_asks`] reads: each ask after how often it is there in a row.
pub(super) fn write_ask_bytes(asks: impl Iterator<Item = Ask>) -> Vec<u8> {
    let mut runs: Vec<(u8, Ask)> = Vec::new();
    for ask in asks {
        match runs.last_mut() {
            Some((count, last)) if *last == ask && *count < u8::MAX => *count += 1,
            _ => runs.push((1, ask)),
        }
    }
    let bytes = |(count, ask): (u8, Ask)| std::iter::once(count).chain(ask.to_bytes());
    runs.into_iter().flat_map(bytes).collect()
}

/// The asks in `bytes`; `None` when it is none of [`write_asks`]'s.
pub(super) fn read_asks(bytes: &[u8]) -> Option<Vec<Ask>> {
    let runs = bytes.chunks_exact(1 + Ask::BYTES);
    if !runs.remainder().is_empty() {
        return None;
    }
    let mut asks = Vec::new();
    for run in runs {
        let (count, ask) = run.split_first()?;
        let ask = Ask::from_bytes(ask.try_into().ok()?);
        if asks.len() + usize::from(*count) > MAX_ASKS {
            return None;
        }
        asks.extend(std::iter::repeat_n(ask, usize::from(*count)));
    }
    Some(asks)
}

/// A reliable message of the server. Several may travel as one.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(super) enum ServerMessage {
    Welcome {
        protocol: u32,
        /// The number the player goes by.
        player: u32,
        level: Option<String>,
        /// [`TickLoop::level_hash`](crate::tick::TickLoop::level_hash) of it.
        hash: Option<u64>,
        /// The server's tick when that level began.
        since: u32,
        position_step: f64,
        cell_size: f64,
        /// The fingerprint of the layout that the server makes of the two: how
        /// the bytes of an object's state lie.
        layout: u64,
        /// Sends a second.
        send_hz: f64,
        /// Values name objects by their stable ids: the numbers are not those
        /// of the server that reads them.
        by_name: bool,
    },
    Refused {
        reason: String,
    },
    /// The server changed level: every mirrored object is gone, and what was
    /// sent before `tick` is about the old one.
    Level {
        tick: u32,
        level: Option<String>,
        /// As in [`Self::Welcome`].
        hash: Option<u64>,
    },
    /// An object came into range. Its state comes by itself.
    Spawn {
        net: u32,
        stable_id: String,
        name: String,
        /// Its class, empty for a plain object.
        class: String,
        /// The object of the level it is a copy of, empty for none.
        copy_of: String,
        /// The id of the role it plays, empty for none.
        role: String,
        /// The number of values the server says of it at once: it is shown
        /// when they are here.
        values: u16,
        /// What the server's class replicates
        /// ([`replicated_schema`](crate::scripting::replicated_schema)).
        schema: u32,
    },
    /// What objects say of themselves, where it is too long for a datagram.
    /// `lasting`: it holds when the object is out of range too.
    Values {
        tick: u32,
        lasting: bool,
        bytes: Vec<u8>,
    },
    /// These went out of range or are not replicated any more. Nothing more is
    /// said about the segments either, as of `tick`.
    Left {
        tick: u32,
        objects: Vec<u32>,
        segments: Vec<u32>,
    },
    /// These are not replicated any more, in range or not, and nothing said of
    /// them holds.
    Gone {
        tick: u32,
        objects: Vec<u32>,
    },
    /// An object of the level was destroyed, in range or not.
    Destroyed {
        stable_id: String,
    },
    /// Play set a layer of the level.
    Layer {
        layer: String,
        state: LayerState,
        /// It was unloaded just before: what play changed in it is forgotten.
        unloaded: bool,
    },
    /// Object `net` belongs to this player, or does not any more. It may not
    /// be here yet.
    Owns {
        net: u32,
        yours: bool,
    },
    /// The player controls object `net`, 0 for none. `turn` counts these:
    /// what was said of the last one is not about this one.
    Controls {
        net: u32,
        turn: u32,
    },
    Call(Call),
    /// What is new in a component's log ([`super::logs`]), in the level that
    /// began at tick `since`.
    Log {
        since: u32,
        piece: Piece,
    },
    /// What a part of what a plugin simulates is now ([`super::states`]), in
    /// the level that began at tick `since`.
    State {
        since: u32,
        piece: states::Piece,
    },
    Bye,
    /// From the game to whoever talks to the player, and never sent on: they
    /// are [`Refused`](Self::Refused), and not let in again.
    RefusedForGood {
        reason: String,
    },
}

/// A reliable message of a client.
#[derive(Debug, PartialEq, Encode, Decode)]
pub(super) enum ClientMessage {
    /// Who plays, signed for this connection (`pulsar_net::player`). The
    /// first thing it says, and only once. `protocol` comes first in every
    /// version, for the server to say that it has another one.
    Player {
        protocol: u32,
        proof: Vec<u8>,
    },
    /// It has loaded the level that began at tick `since`: its player joins
    /// the game.
    Ready {
        since: u32,
    },
    Call(Call),
    Bye,
}

type Format = Configuration<LittleEndian, Varint, Limit<{ pulsar_net::reliable::MAX_MESSAGE }>>;

fn format() -> Format {
    config::standard().with_limit()
}

pub(super) fn encode<T: Encode>(message: &T) -> Vec<u8> {
    bincode::encode_to_vec(message, format()).unwrap_or_else(|error| {
        // Only an endless name gets here; the receiver says it is unreadable.
        tracing::error!(%error, "A message is too long to send");
        Vec::new()
    })
}

/// The messages in `bytes`, one after the other; `None` for a part that is
/// none, which ends them.
pub(super) fn decode<T: Decode<()>>(mut bytes: &[u8]) -> impl Iterator<Item = Option<T>> + '_ {
    let mut over = false;
    std::iter::from_fn(move || {
        if over {
            return None;
        }
        let read = bincode::decode_from_slice(bytes, format()).ok();
        let message = read.map(|(message, used)| {
            bytes = &bytes[used..];
            message
        });
        over = message.is_none() || bytes.is_empty();
        Some(message)
    })
}

/// A client's state datagram: which of the server's arrived, and where its
/// player looks from. The newest one counts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Report {
    pub ack: Ack,
    /// What that is relative to ([`super::on::On::key`]).
    pub frame: FrameKey,
    pub view: [f64; 3],
}

const REPORT: usize = 4 + 8 + 8 + 3 * 8;

impl Report {
    pub fn to_bytes(self) -> [u8; REPORT] {
        let mut bytes = [0; REPORT];
        bytes[..4].copy_from_slice(&self.ack.newest.to_le_bytes());
        bytes[4..12].copy_from_slice(&self.ack.received.to_le_bytes());
        bytes[12..20].copy_from_slice(&self.frame.0.to_le_bytes());
        for (to, value) in bytes[20..].chunks_exact_mut(8).zip(self.view) {
            to.copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let bytes: &[u8; REPORT] = bytes.try_into().ok()?;
        let long = |at: usize| {
            let mut value = [0; 8];
            value.copy_from_slice(&bytes[at..at + 8]);
            value
        };
        Some(Self {
            ack: Ack {
                newest: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
                received: u64::from_le_bytes(long(4)),
            },
            frame: FrameKey(u64::from_le_bytes(long(12))),
            view: [20, 28, 36].map(|at| f64::from_le_bytes(long(at))),
        })
    }
}

#[cfg(test)]
mod tests {
    use pulsar_scene_model::piloted::Held;

    use super::*;

    #[test]
    fn messages_travel_together() {
        let messages = [
            ServerMessage::Spawn {
                net: 7,
                stable_id: "door".into(),
                name: "Door".into(),
                class: String::new(),
                copy_of: "gate".into(),
                role: String::new(),
                values: 2,
                schema: 9,
            },
            ServerMessage::Bye,
        ];
        let mut bytes: Vec<u8> = messages.iter().flat_map(encode).collect();
        let read: Vec<_> = decode::<ServerMessage>(&bytes).flatten().collect();
        assert_eq!(read, messages);
        bytes.push(0xEE);
        let read: Vec<_> = decode::<ServerMessage>(&bytes).collect();
        assert_eq!((read.len(), read.last()), (3, Some(&None)));
        // A length no message has asks for no memory.
        let huge = [7, 0xFC, 0xFF, 0xFF, 0xFF, 0xFF];
        assert_eq!(decode::<ServerMessage>(&huge).last(), Some(None));
    }

    /// Damaged and random datagrams: whatever arrives is read or refused, never a panic.
    /// `PULSAR_FUZZ_SEED` runs a failed seed again.
    #[test]
    fn a_damaged_message_is_read_or_refused() {
        let seed = std::env::var("PULSAR_FUZZ_SEED")
            .ok()
            .and_then(|seed| seed.parse().ok())
            .filter(|seed| *seed != 0)
            .unwrap_or(0x9e37_79b9_7f4a_7c15u64);
        println!("rerun with PULSAR_FUZZ_SEED={seed}");
        let mut state = seed;
        let mut next = move |limit: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % limit as u64) as usize
        };
        // Every message there is, as it is sent.
        let sent: Vec<Vec<u8>> = include_str!("protocol/golden.txt")
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(_, hex)| {
                (0..hex.len())
                    .step_by(2)
                    .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex"))
                    .collect()
            })
            .collect();
        for _ in 0..20_000 {
            let mut bytes = sent[next(sent.len())].clone();
            match next(4) {
                0 => bytes.truncate(next(bytes.len())),
                1 => {
                    for _ in 0..=next(4) {
                        let at = next(bytes.len());
                        bytes[at] = next(256) as u8;
                    }
                }
                // A length far longer than what follows.
                2 => {
                    let at = next(bytes.len());
                    bytes.splice(at..at, [0xFD, 0, 0, 0, 0, 1, 0, 0, 0]);
                }
                _ => bytes = (0..next(64)).map(|_| next(256) as u8).collect(),
            }
            decode::<ServerMessage>(&bytes).for_each(drop);
            decode::<ClientMessage>(&bytes).for_each(drop);
            decode::<Loose>(&bytes).for_each(drop);
            let _ = Report::from_bytes(&bytes);
        }
    }

    #[test]
    fn the_longest_message_can_be_sent() {
        let most = vec![u32::MAX; super::super::delivery::MAX_LEFT];
        let left = ServerMessage::Left {
            tick: u32::MAX,
            objects: most.clone(),
            segments: most,
        };
        assert!(encode(&left).len() <= pulsar_net::reliable::MAX_MESSAGE);
    }

    #[test]
    fn asks_arrive_as_they_were() {
        let ask = |n: u32| {
            let held = Held {
                jump: n == 100,
                ..Held::default()
            };
            Ask::new([n as f32 / 200.0, 0.0, 0.0], 5.0, 0.0, held)
        };
        let asks: Vec<(u32, Ask)> = (1..=100).map(|n| (n, ask(n))).collect();
        let sent = encode(&write_asks(3, asks.iter().copied()).expect("some"));
        assert!(sent.len() <= pulsar_net::game::MAX_STATE);
        let read = decode::<Loose>(&sent).next().flatten();
        let Some(Loose::Asks {
            turn,
            first,
            asks: bytes,
        }) = read
        else {
            panic!("{read:?}");
        };
        assert_eq!((turn, first), (3, 37), "the newest");
        let read = read_asks(&bytes).expect("they are");
        assert_eq!(
            read,
            asks[36..].iter().map(|(_, ask)| *ask).collect::<Vec<_>>()
        );
        assert_eq!(read_asks(&bytes[1..]), None);
        let run = |count| [&[count][..], &ask(1).to_bytes()].concat();
        assert_eq!(read_asks(&run(64)), Some(vec![ask(1); 64]));
        assert_eq!(read_asks(&run(65)), None, "more than are sent");
        assert_eq!(read_asks(&run(33).repeat(2)), None);
        let held = write_asks(3, vec![(1, ask(1)); 20].into_iter());
        let Some(Loose::Asks { asks: held, .. }) = held else {
            panic!("{held:?}");
        };
        assert_eq!(held, run(20), "written once");
        assert_eq!(write_asks(3, asks[..0].iter().copied()), None);
    }

    #[test]
    fn the_most_that_is_steered_fits() {
        let steered = Steered {
            net: u32::MAX,
            asks: vec![u8::MAX; pulsar_scene_model::helm::MAX_ASK],
        };
        let few = MAX_STEERED_BYTES / pulsar_scene_model::helm::MAX_ASK;
        let short = Steered {
            net: u32::MAX,
            asks: vec![u8::MAX; MAX_STEERED_BYTES / MAX_STEERED],
        };
        for steered in [vec![steered; few], vec![short; MAX_STEERED]] {
            let sent = encode(&Loose::Steers {
                number: u32::MAX,
                steered,
            });
            assert!(sent.len() <= pulsar_net::game::MAX_STATE);
        }
        let answered = Answered {
            net: u32::MAX,
            answer: vec![u8::MAX; pulsar_scene_model::helm::MAX_ANSWER],
        };
        let sent = encode(&Loose::Answers(vec![answered; MAX_ANSWERED]));
        assert!(sent.len() <= pulsar_net::game::MAX_STATE);
    }

    #[test]
    fn a_report_arrives_as_it_was() {
        let report = Report {
            ack: Ack {
                newest: 70_000,
                received: u64::MAX - 5,
            },
            frame: FrameKey(31),
            view: [1.5, -2.0e9, 0.0],
        };
        assert_eq!(Report::from_bytes(&report.to_bytes()), Some(report));
        assert_eq!(Report::from_bytes(&report.to_bytes()[1..]), None);
    }
}

#[cfg(test)]
mod golden;
