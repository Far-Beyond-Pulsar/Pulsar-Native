//! What travels inside the encrypted transport: one channel byte, then the
//! channel's bytes.

use serde::{Deserialize, Serialize};

/// Both ends must speak this.
pub const PROTOCOL: u32 = 3;

/// Session control ([`Ctrl`], JSON).
use collab::Lane;

pub const CH_CTRL: u8 = 0;
/// File sync (`engine_fs::sync` messages).
pub const CH_SYNC: u8 = 1;
/// Live fields and presence (`collab::share` messages).
pub const CH_SHARE: u8 = 2;
/// One level's shared editing (see [`level_frame`]).
pub const CH_LEVEL: u8 = 3;
/// A level frame sent lossy: the host forwards it the same way.
pub const CH_LEVEL_LOSSY: u8 = 4;

/// Longest participant name, bytes.
pub const MAX_NAME: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    pub id: u32,
    pub name: String,
    /// `0x00RRGGBB`.
    pub color: u32,
    pub connected: bool,
    /// The host lets this participant look, but not change. Never the host.
    #[serde(default)]
    pub view_only: bool,
    /// Milliseconds to the host and back, as the host last measured it; `None`
    /// for the host, and until it has.
    #[serde(default)]
    pub lag_ms: Option<u32>,
    /// Nothing was heard from them for a while. On the host's row: this
    /// editor hears nothing from the host.
    #[serde(default)]
    pub stalled: bool,
}

/// From this lag on, others' edits are noticeably late.
pub const SLOW_MS: u32 = 250;

/// How the connection to a participant is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connection {
    /// Nothing is known yet, or there is nothing to measure.
    Unmeasured,
    Good,
    /// [`SLOW_MS`] or more.
    Slow,
    NotResponding,
}

impl Person {
    pub fn connection(&self) -> Connection {
        match self.lag_ms {
            _ if self.stalled => Connection::NotResponding,
            None => Connection::Unmeasured,
            Some(lag) if lag >= SLOW_MS => Connection::Slow,
            Some(_) => Connection::Good,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum Ctrl {
    /// First message of a participant, and again after a reconnect. `key` is
    /// random per process so a reconnect keeps its participant number.
    Hello {
        protocol: u32,
        name: String,
        color: u32,
        key: u64,
    },
    Welcome {
        id: u32,
        people: Vec<Person>,
    },
    Reject {
        reason: String,
    },
    People {
        people: Vec<Person>,
    },
    /// A participant opened (closed) a level in an editor.
    LevelOpen {
        path: String,
    },
    LevelClose {
        path: String,
    },
    /// Who holds a level: sent to everyone who has it open. `generation` moves
    /// when the authority does, and frames of another generation are dropped.
    Level {
        path: String,
        channel: u16,
        generation: u32,
        authority: u32,
        members: Vec<u32>,
    },
    /// A participant chose another colour.
    Color {
        color: u32,
    },
    /// The host asks a participant to answer at once ([`Ctrl::Pong`]).
    Ping {
        stamp: u64,
    },
    /// The answer, with what was asked.
    Pong {
        stamp: u64,
    },
    /// Leaving on purpose.
    Bye,
}

pub fn ctrl(message: &Ctrl) -> Vec<u8> {
    let mut out = vec![CH_CTRL];
    // A `Ctrl` of plain fields always serializes.
    out.extend(serde_json::to_vec(message).unwrap_or_default());
    out
}

pub fn framed(channel: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 1);
    out.push(channel);
    out.extend_from_slice(payload);
    out
}

/// Bytes of a level frame before its payload.
pub const LEVEL_HEADER: usize = 11;

/// `peer` is the other end of the level session: the destination when the frame
/// goes to the session host, the source when it comes from it.
pub fn level_frame(
    channel: u16,
    generation: u32,
    peer: u32,
    payload: &[u8],
    lane: Lane,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(LEVEL_HEADER + payload.len());
    out.push(if lane == Lane::Lossy {
        CH_LEVEL_LOSSY
    } else {
        CH_LEVEL
    });
    out.extend(channel.to_le_bytes());
    out.extend(generation.to_le_bytes());
    out.extend(peer.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// `(channel, generation, peer, payload)` of a level frame without its channel
/// byte.
pub fn level_parts(bytes: &[u8]) -> Option<(u16, u32, u32, &[u8])> {
    let header = bytes.get(..LEVEL_HEADER - 1)?;
    Some((
        u16::from_le_bytes(header[0..2].try_into().ok()?),
        u32::from_le_bytes(header[2..6].try_into().ok()?),
        u32::from_le_bytes(header[6..10].try_into().ok()?),
        &bytes[LEVEL_HEADER - 1..],
    ))
}

/// A project-relative level path as the session names it: forward slashes, no
/// leading slash, nothing that leaves the project.
pub fn valid_level_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 512
        && !path.starts_with('/')
        && !path.split('/').any(|p| p == ".." || p.contains(':'))
}

/// Whether a live-field message changes a shared text or value.
pub fn is_share_edit(bytes: &[u8]) -> bool {
    use collab::share::Message;
    matches!(
        Message::from_bytes(bytes),
        Ok(Message::Update { .. } | Message::Value { .. })
    )
}

/// A name as it is shown: trimmed, bounded, never empty.
pub fn clean_name(name: &str) -> String {
    let mut name: String = name.trim().chars().filter(|c| !c.is_control()).collect();
    while name.len() > MAX_NAME {
        name.pop();
    }
    if name.is_empty() {
        name.push_str("editor");
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_frame_round_trips() {
        let frame = level_frame(7, 3, 9, b"abc", Lane::Reliable);
        assert_eq!(frame[0], CH_LEVEL);
        assert_eq!(level_parts(&frame[1..]), Some((7, 3, 9, &b"abc"[..])));
        assert_eq!(level_parts(&frame[1..5]), None);
        assert_eq!(level_frame(7, 3, 9, b"abc", Lane::Lossy)[0], CH_LEVEL_LOSSY);
    }

    #[test]
    fn level_paths_stay_inside_the_project() {
        assert!(valid_level_path("levels/a.level"));
        for bad in ["", "/etc/x", "a/../../x", "C:/x"] {
            assert!(!valid_level_path(bad), "{bad}");
        }
    }
}
