//! A game's connections over one UDP socket: a [`Host`] and its [`Client`]s.
//!
//! ```text
//! browser     players in a browser: the same datagrams in WebTransport
//! page        such a player's side: a socket that is a WebTransport session
//! halves      datagrams that are too long for one
//! door        who gets in: the join cookie, limits, the handshake
//! link        one connection: channels in sealed datagrams
//!   path        which datagrams arrived, and how long a round trip takes
//!   congestion  how fast to send
//!   reliable    messages that all arrive, in order
//! ```
//!
//! The handshake is [`secure`](crate::secure)'s, carried in plain datagrams
//! (`PSH1 | step | message`) that are repeated until answered. After it every
//! datagram is sealed by a [`UdpLane`](crate::udp::UdpLane) and carries
//! reliable messages, a state datagram or a loose message. The last two are
//! never repeated.
//!
//! Polled by the owner; time is the owner's, in microseconds.

#[cfg_attr(target_family = "wasm", path = "game/browser/nobody.rs")]
mod browser;
mod client;
mod congestion;
pub(crate) mod door;
mod halves;
mod host;
mod link;
#[cfg(target_arch = "wasm32")]
pub mod page;
mod path;
mod status;

use std::io;
use std::net::{SocketAddr, UdpSocket};

use crate::udp::{Datagrams, MAX_DATAGRAM, MAX_PAYLOAD};

#[cfg(not(target_family = "wasm"))]
pub use browser::{self_signed, Identity, IdentityError};
pub use client::{Client, HOST};
pub use host::{Host, Outlet, Socket, Traffic, MAX_PEERS};
pub use status::{Answer, Question, MAX_STATUS};

/// Largest state datagram or loose message a caller may send.
pub const MAX_STATE: usize = MAX_PAYLOAD - path::Ack::BYTES;
/// Bytes a link puts around what it carries, at most.
const SEALED: usize = MAX_DATAGRAM - MAX_STATE;
/// The secret of a game with no password: traffic is sealed, anyone may join.
pub const OPEN_SECRET: &str = "pulsar-game-open";

const MAGIC: &[u8; 4] = b"PSH1";
/// Largest datagram read. A browser's are longer than ours ([`browser`]).
pub const MAX_READ: usize = 1500;
/// Datagrams read in one poll, so that a flood does not hold up the rest.
const MAX_READS: usize = 8192;
/// What the system is asked to keep of what was not read or sent yet. It may
/// allow less.
#[cfg(not(target_family = "wasm"))]
const SOCKET_BUFFER: usize = 8 * 1024 * 1024;

/// A non-blocking UDP socket bound to `addr`, for a [`Host`] or a [`Client`].
pub fn bind(addr: SocketAddr) -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind(addr)?;
    socket.set_nonblocking(true)?;
    // A tick's datagrams come and go in one burst.
    #[cfg(not(target_family = "wasm"))]
    {
        let socket = socket2::SockRef::from(&socket);
        let _ = socket.set_recv_buffer_size(SOCKET_BUFFER);
        let _ = socket.set_send_buffer_size(SOCKET_BUFFER);
    }
    Ok(socket)
}

/// Reliable messages of one channel arrive in the order they were sent. The
/// channels do not wait for each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// What the game cannot go on without.
    Main,
    /// What is large and can wait: it goes when the main channel is empty.
    Bulk,
}

impl Channel {
    const ALL: [Channel; 2] = [Channel::Main, Channel::Bulk];
}

/// What happened since the last poll.
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    /// A connection finished its handshake.
    Connected(u32),
    /// A reliable message.
    Message(u32, Vec<u8>),
    /// A state datagram (may be lost or missing; never out of order).
    State(u32, Vec<u8>),
    /// A message sent once: it may be lost, or come late.
    Loose(u32, Vec<u8>),
    /// A connection went quiet for longer than the timeout.
    Disconnected(u32),
}

/// What is known of the way to the other end.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Way {
    /// How long a round trip takes, in microseconds.
    pub trip_us: u64,
    /// How many bytes a second may be sent.
    pub bytes_per_s: u64,
}

fn handshake_datagram(step: u8, message: &[u8]) -> Vec<u8> {
    let mut datagram = MAGIC.to_vec();
    datagram.push(step);
    datagram.extend_from_slice(message);
    datagram
}

fn handshake_step(datagram: &[u8]) -> Option<(u8, &[u8])> {
    let rest = datagram.strip_prefix(MAGIC.as_slice())?;
    Some((*rest.first()?, &rest[1..]))
}

/// Read every waiting datagram.
pub fn drain(
    io: &mut dyn Datagrams,
    mut each: impl FnMut(&mut dyn Datagrams, &mut [u8], SocketAddr),
) {
    let mut buffer = [0u8; MAX_READ];
    for _ in 0..MAX_READS {
        match io.recv_from(&mut buffer) {
            Ok((length, from)) => {
                let length = length.min(buffer.len());
                each(io, &mut buffer[..length], from);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            // A peer that went away shows as a reset on Windows; keep reading.
            Err(_) => continue,
        }
    }
}

#[cfg(test)]
mod tests;
