//! Hot reload of a running game: what the editor and a game it started say to
//! each other. `.agents/HOT_RELOAD.md` has the whole of it.
//!
//! The editor listens on this machine only and starts the game with [`LINK`]
//! set. The game connects, says who it is, and then does what it is told
//! between two ticks: load a patch, or save and end so that a new build can
//! take over from the save ([`RESTORE`]).
//!
//! One JSON message a line, both ways.

use std::io::{BufRead, Write};
use std::path::PathBuf;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub use subsecond_types::{AddressMap, JumpTable};

#[cfg(feature = "game")]
pub mod game;

/// The variable the editor starts the game with: `<address> <token>`.
pub const LINK: &str = "PULSAR_HOT_RELOAD";
/// The variable naming the folder a restarted game goes on from.
pub const RESTORE: &str = "PULSAR_HOT_RELOAD_RESTORE";
/// The slot of the save in [`RESTORE`].
pub const RESTORE_SLOT: &str = "hot-reload";

/// The Cargo feature that builds a game's end of this, of `pulsar_game` and of
/// a platform's entry package (`pulsar_platforms::entry`).
pub const FEATURE: &str = "hot-reload";

/// Longest message read. A patch's table is the largest: some 40 bytes for each
/// function of the game's crate.
const MAX_MESSAGE: u64 = 64 * 1024 * 1024;

/// The editor's words to the game.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ToGame {
    /// Load this patch.
    Patch(JumpTable),
    /// Save the running game to [`RESTORE_SLOT`] in this folder.
    Save(PathBuf),
    /// End.
    Quit,
}

/// The game's words to the editor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FromGame {
    /// The first message.
    Hello {
        /// The one it was started with.
        token: String,
        /// The address of the program's `main` in this process: where it was
        /// loaded, which a patch is linked against.
        main: u64,
    },
    /// The outcome of [`ToGame::Patch`].
    Patched(Result<(), String>),
    /// The outcome of [`ToGame::Save`].
    Saved(Result<(), String>),
}

/// Write one message.
pub fn send(to: &mut impl Write, message: &impl Serialize) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    to.write_all(&line)?;
    to.flush()
}

/// Read one message; `None` when the other end is gone.
pub fn receive<M: DeserializeOwned>(from: &mut impl BufRead) -> std::io::Result<Option<M>> {
    let mut line = Vec::new();
    std::io::Read::take(&mut *from, MAX_MESSAGE).read_until(b'\n', &mut line)?;
    if line.is_empty() {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(&line)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_go_through_a_stream_in_order() {
        let table = JumpTable {
            lib: PathBuf::from("/tmp/patch-1.so"),
            map: AddressMap::from_iter([(0x1000, 0x20), (u64::MAX, 0)]),
            aslr_reference: 0x5000,
            new_base_address: 0x10,
            ifunc_count: 0,
        };
        let messages = [
            ToGame::Patch(table),
            ToGame::Save("/tmp/a folder".into()),
            ToGame::Quit,
        ];
        let mut stream = Vec::new();
        for message in &messages {
            send(&mut stream, message).unwrap();
        }
        let mut stream = stream.as_slice();
        for message in messages {
            assert_eq!(receive::<ToGame>(&mut stream).unwrap(), Some(message));
        }
        assert_eq!(receive::<ToGame>(&mut stream).unwrap(), None);
    }

    #[test]
    fn a_broken_message_is_an_error() {
        assert!(receive::<ToGame>(&mut "{\"Quit\n".as_bytes()).is_err());
    }
}
