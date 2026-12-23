//! What the two sides say to each other. The state of objects itself is
//! `pulsar_state_sync::cells`' datagrams, from the server only.

use bincode::config::{self, Configuration, Limit, LittleEndian, Varint};
use bincode::{Decode, Encode};
use pulsar_state_sync::cells::Ack;

/// Changed whenever a message or the state layout changes.
pub(super) const PROTOCOL: u32 = 4;

/// Most bytes the arguments of one call may take.
pub(super) const MAX_CALL: usize = 4096;

/// Call function `function` of the object's class (its place in
/// `Module::remote`). Goes both ways, as a message or loose.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(super) struct Call {
    pub net: u32,
    pub function: u16,
    pub args: Vec<u8>,
}

/// A reliable message of the server. Several may travel as one.
#[derive(Debug, PartialEq, Encode, Decode)]
pub(super) enum ServerMessage {
    Welcome {
        protocol: u32,
        /// The number the player goes by.
        player: u32,
        level: Option<String>,
        /// The server's tick when that level began.
        since: u32,
        position_step: f64,
        cell_size: f64,
        /// Sends a second.
        send_hz: f64,
    },
    Refused {
        reason: String,
    },
    /// The server changed level: every mirrored object is gone, and what was
    /// sent before `tick` is about the old one.
    Level {
        tick: u32,
        level: Option<String>,
    },
    /// An object came into range. Its state comes by itself.
    Spawn {
        net: u32,
        stable_id: String,
        name: String,
        /// Its class, empty for a plain object.
        class: String,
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
    /// Object `net` belongs to this player, or does not any more. It may not
    /// be here yet.
    Owns {
        net: u32,
        yours: bool,
    },
    /// The player controls object `net`, 0 for none.
    Controls {
        net: u32,
    },
    Call(Call),
    Bye,
}

/// A reliable message of a client.
#[derive(Debug, PartialEq, Encode, Decode)]
pub(super) enum ClientMessage {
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
    pub view: [f64; 3],
}

const REPORT: usize = 4 + 8 + 3 * 8;

impl Report {
    pub fn to_bytes(self) -> [u8; REPORT] {
        let mut bytes = [0; REPORT];
        bytes[..4].copy_from_slice(&self.ack.newest.to_le_bytes());
        bytes[4..12].copy_from_slice(&self.ack.received.to_le_bytes());
        for (to, value) in bytes[12..].chunks_exact_mut(8).zip(self.view) {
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
            view: [12, 20, 28].map(|at| f64::from_le_bytes(long(at))),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_travel_together() {
        let messages = [
            ServerMessage::Spawn {
                net: 7,
                stable_id: "door".into(),
                name: "Door".into(),
                class: String::new(),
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
    fn a_report_arrives_as_it_was() {
        let report = Report {
            ack: Ack {
                newest: 70_000,
                received: u64::MAX - 5,
            },
            view: [1.5, -2.0e9, 0.0],
        };
        assert_eq!(Report::from_bytes(&report.to_bytes()), Some(report));
        assert_eq!(Report::from_bytes(&report.to_bytes()[1..]), None);
    }
}
