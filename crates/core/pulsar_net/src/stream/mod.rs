//! Framed TCP with the secure handshake, a UDP lane for lossy frames and the
//! TCP fallback: length-prefixed frames on non-blocking sockets, polled by the
//! caller (no thread, no async).
//!
//! Two kinds of connection share the code:
//!
//! * **Secure** ([`listen_secure`], [`connect_secure`]): a PSK-authenticated
//!   X25519 handshake, then ChaCha20-Poly1305 records ([`crate::secure`]); the
//!   token or credential never crosses the wire, a wrong one closes the
//!   connection, and tampering, replay, dropping and reordering are detected.
//!   [`Lane::Lossy`] frames take the UDP lane ([`crate::udp`]) while it is up
//!   and fall back to this connection when it is not.
//! * **Plain** ([`listen`], [`connect`]): unencrypted framing. Use it on
//!   nothing but a trusted network.
//!
//! A plain frame is `u32` length, one lane byte, then the protocol bytes; a
//! peer that declares a frame over [`MAX_FRAME`] is dropped.

use std::net::SocketAddr;
use std::time::Duration;

pub use crate::secure::{Roster, Secret, SecureError};
pub use crate::udp::{Datagrams, UdpStats};

mod client;
mod conn;
mod host;

pub use client::{connect, connect_secure, TcpClient};
pub use host::{listen, listen_secure, TcpHost};

/// A connection of a [`TcpHost`].
pub type ConnId = u64;

/// Which delivery a frame wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    /// In order, over TCP.
    Reliable,
    /// Newest wins: over UDP when it is up, else TCP.
    Lossy,
}

/// Largest payload accepted from a peer.
pub const MAX_FRAME: usize = 4 << 20;
/// A handshake that has not finished by then is dropped.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// How a secure client treats the UDP lane.
pub struct ClientOpts {
    /// Probe and use UDP for lossy frames (falls back to TCP when it is not reachable).
    pub udp: bool,
    /// How long the initial probing runs before the client settles on TCP.
    pub probe_timeout: Duration,
    /// Send datagrams here instead of the host's address (a relay or a test shim).
    pub udp_dest: Option<SocketAddr>,
    /// Use this datagram path instead of a bound socket (tests).
    pub udp_io: Option<Box<dyn Datagrams>>,
}

impl Default for ClientOpts {
    fn default() -> Self {
        ClientOpts {
            udp: true,
            probe_timeout: Duration::from_secs(2),
            udp_dest: None,
            udp_io: None,
        }
    }
}

#[cfg(test)]
mod tests;
