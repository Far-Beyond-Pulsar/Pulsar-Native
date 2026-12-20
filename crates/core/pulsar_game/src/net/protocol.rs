//! The reliable messages of a session, as JSON.

use serde::{Deserialize, Serialize};

use super::Lanes;

/// Changed whenever a message or the state layout changes.
pub(super) const PROTOCOL: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum ServerMessage {
    Welcome {
        protocol: u32,
        level: Option<String>,
        position_step: f64,
    },
    Refused {
        reason: String,
    },
    /// The server changed level: every mirrored object is gone.
    Level {
        level: String,
    },
    /// An object became relevant.
    Spawn {
        net: u32,
        tick: u32,
        stable_id: String,
        name: String,
        /// Its class, empty for a plain object.
        class: String,
        lanes: Lanes,
    },
    /// No longer relevant (or no longer replicated).
    Hide {
        net: u32,
    },
    /// Destroyed.
    Despawn {
        net: Option<u32>,
        stable_id: String,
    },
    Bye,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum ClientMessage {
    /// Where the player looks from: what interest is measured against.
    View {
        position: [f32; 3],
    },
    Bye,
}

pub(super) fn encode<T: Serialize>(message: &T) -> Vec<u8> {
    serde_json::to_vec(message).unwrap_or_default()
}

pub(super) fn decode<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> Option<T> {
    serde_json::from_slice(bytes).ok()
}
