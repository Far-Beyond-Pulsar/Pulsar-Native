//! The connecting end.

use crate::clock::Instant;
use std::io;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use super::conn::{Conn, Link, Stage, Udp, UdpCfg};
use super::{ClientOpts, Lane, HANDSHAKE_TIMEOUT};
use crate::secure::{self, ClientHandshake, Secret};
use crate::udp::UdpStats;

/// A guest's connection to the host.
pub struct TcpClient {
    pub(super) conn: Conn,
}

fn resolve(addr: &str) -> io::Result<SocketAddr> {
    addr.to_socket_addrs()?
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no address"))
}

/// Connect to a host over the old plain framing. Fails after `timeout`.
pub fn connect(addr: &str, timeout: Duration) -> io::Result<TcpClient> {
    let stream = TcpStream::connect_timeout(&resolve(addr)?, timeout)?;
    Ok(TcpClient {
        conn: Conn::plain(stream)?,
    })
}

/// Connect to a secure host. `secret` is the session token or a credential
/// (`pc1....`) the host issued; it is proved in the handshake, never sent.
/// A wrong secret shows as the connection closing with [`TcpClient::error`] set.
pub fn connect_secure(
    addr: &str,
    timeout: Duration,
    secret: &str,
    opts: ClientOpts,
) -> io::Result<TcpClient> {
    let stream = TcpStream::connect_timeout(&resolve(addr)?, timeout)?;
    let (hs, msg1) = ClientHandshake::start(Secret::parse(secret))
        .map_err(|e| io::Error::other(e.to_string()))?;
    let mut conn = Conn::base(
        stream,
        Link::Hs(Stage::ClientAwaitHello(Box::new(hs))),
        UdpCfg::Client(opts),
        HANDSHAKE_TIMEOUT,
    )?;
    conn.outbox.extend(secure::hs_frame(&msg1));
    conn.flush();
    Ok(TcpClient { conn })
}

impl TcpClient {
    /// Why the connection ended, if it did.
    pub fn error(&self) -> Option<&str> {
        self.conn.err.as_deref()
    }
    /// True once the handshake finished and records flow.
    pub fn is_secure(&self) -> bool {
        matches!(self.conn.link, Link::Open(_))
    }
    /// Whether pose frames currently take UDP.
    pub fn udp_up(&self) -> bool {
        matches!(&self.conn.udp, Udp::Client(c) if c.is_up(Instant::now()))
    }
    /// Counters of the UDP lane (`None` without one).
    pub fn udp_stats(&self) -> Option<UdpStats> {
        match &self.conn.udp {
            Udp::Client(c) => Some(c.lane.stats),
            _ => None,
        }
    }
}

impl TcpClient {
    /// Queue one frame to the host. Lossy frames take UDP while it is up.
    pub fn send(&mut self, lane: Lane, bytes: &[u8]) {
        self.conn.queue(lane, bytes);
    }
    /// Append every frame that arrived to `out`, and drive the connection.
    pub fn recv(&mut self, out: &mut Vec<Vec<u8>>) {
        self.conn.read_frames(None, out);
    }
    /// Bytes queued and not yet written to the socket.
    pub fn queued(&self) -> usize {
        self.conn.outbox.len() + self.conn.pending_bytes
    }
    /// False once the connection ended.
    pub fn is_open(&self) -> bool {
        self.conn.open
    }
}
