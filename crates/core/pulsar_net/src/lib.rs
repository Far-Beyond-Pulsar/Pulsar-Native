//! Networking shared by the editor's shared-editing session and by games.
//!
//! * [`secure`]: the pre-shared-key handshake and the AEAD record layer.
//! * [`game`]: a game's host and clients over one UDP socket, with congestion
//!   control and channels. Players in a browser join at the same socket.
//! * [`link_sim`]: a link that loses, delays and holds back datagrams, for
//!   tests.
//! * [`player`]: who a player is, from one session to the next.
//! * [`relay`]: how players join by a code when neither end has an address
//!   the other can call: the relay server's part and the ends' part.
//! * [`reliable`]: ordered messages over lossy datagrams.
//! * [`udp`]: authenticated datagrams with replay protection, and the
//!   [`udp::Datagrams`] socket seam.
//! * [`stream`]: framed TCP with a UDP lane and TCP fallback (the editor
//!   session's transport).
//!
//! Nothing here starts a thread or uses async: every type is polled by its
//! owner. Only a page's socket (`game::page`) waits on the browser's own event
//! loop, which is how a page gets its datagrams.

#![warn(missing_docs)]

/// The clock: `std::time`, except in a browser, where reading it panics.
pub(crate) mod clock {
    #[cfg(not(target_arch = "wasm32"))]
    pub use std::time::Instant;
    #[cfg(target_arch = "wasm32")]
    pub use web_time::Instant;
}

pub mod game;
pub mod link_sim;
pub mod player;
pub mod relay;
pub mod reliable;
pub mod secure;
pub mod stream;
pub mod udp;
