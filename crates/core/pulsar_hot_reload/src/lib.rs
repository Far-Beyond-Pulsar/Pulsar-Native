//! Hot reload of a running game: what the editor and a game it started say to
//! each other. `docs/public/docs/engine-dev/building/hot-reload.md` has the whole of it.
//!
//! The editor starts the game with [`LINK`] set (`pulsar_game_link`). The game
//! connects, says where it is loaded, and then does what it is told between
//! two ticks: load a patch, or save and end so that a new build can
//! take over from the save ([`RESTORE`]).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use subsecond_types::{AddressMap, JumpTable};

#[cfg(feature = "game")]
pub mod game;

/// The variable the editor starts the game with
/// (`pulsar_game_link::Listener::address`).
pub const LINK: &str = "PULSAR_HOT_RELOAD";
/// The variable naming the folder a restarted game goes on from.
pub const RESTORE: &str = "PULSAR_HOT_RELOAD_RESTORE";
/// The slot of the save in [`RESTORE`].
pub const RESTORE_SLOT: &str = "hot-reload";

/// The Cargo feature that builds a game's end of this, of `pulsar_game` and of
/// a platform's entry package (`pulsar_platforms::entry`).
pub const FEATURE: &str = "hot-reload";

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
        /// The address of the program's `main` in this process: where it was
        /// loaded, which a patch is linked against.
        main: u64,
    },
    /// The outcome of [`ToGame::Patch`].
    Patched(Result<(), String>),
    /// The outcome of [`ToGame::Save`].
    Saved(Result<(), String>),
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_game_link::{receive, send};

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
}
