//! The listening end.

use crate::clock::Instant;
use std::collections::HashMap;
use std::io;
use std::net::{SocketAddr, TcpListener, UdpSocket};
use std::time::Duration;

use super::conn::{Conn, Link, Stage, Udp, UdpCfg};
use super::{ConnId, Lane, HANDSHAKE_TIMEOUT};
use crate::secure::Roster;
use crate::udp::{self, Datagrams, Opened, UdpLane, UdpStats};

/// Connections that may be mid-handshake at once on a host.
const MAX_HANDSHAKING: usize = 8;
/// Datagrams the host reads per poll.
const MAX_UDP_READS: usize = 256;
/// Datagram frames held per connection until the caller takes them.
const MAX_UDP_INBOX: usize = 256;

/// The host's listening socket and its connections.
pub struct TcpHost {
    pub(super) listener: TcpListener,
    conns: HashMap<ConnId, Conn>,
    next: ConnId,
    closed: Vec<ConnId>,
    max_conns: usize,
    /// `Some`: connections must complete the secure handshake.
    roster: Option<Roster>,
    udp: Option<Box<dyn Datagrams>>,
    sids: HashMap<[u8; 8], ConnId>,
    handshake_timeout: Duration,
}

/// Listen on `addr` (`"0.0.0.0:7777"`) for plain connections. At most `max_conns` at once.
pub fn listen(addr: &str, max_conns: usize) -> io::Result<TcpHost> {
    let listener = TcpListener::bind(addr)?;
    listener.set_nonblocking(true)?;
    Ok(TcpHost {
        listener,
        conns: HashMap::new(),
        next: 1,
        closed: Vec::new(),
        max_conns,
        roster: None,
        udp: None,
        sids: HashMap::new(),
        handshake_timeout: HANDSHAKE_TIMEOUT,
    })
}

/// Listen for secure connections: each must prove a secret `roster` admits.
/// With `udp`, a datagram socket is bound to the same port for the pose lane
/// (if that port is taken the host runs without it, on TCP only).
pub fn listen_secure(
    addr: &str,
    max_conns: usize,
    roster: Roster,
    udp: bool,
) -> io::Result<TcpHost> {
    let mut wire = listen(addr, max_conns)?;
    wire.roster = Some(roster);
    if udp {
        if let Ok(local) = wire.listener.local_addr() {
            if let Ok(sock) = UdpSocket::bind(local) {
                if sock.set_nonblocking(true).is_ok() {
                    wire.udp = Some(Box::new(sock));
                }
            }
        }
    }
    Ok(wire)
}

impl TcpHost {
    /// The address actually bound (useful with port 0).
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// The credential table (a handle: issue and revoke while the session runs).
    pub fn roster(&self) -> Option<Roster> {
        self.roster.clone()
    }

    /// The credential id a connection proved: 0 for the shared token.
    pub fn identity(&self, conn: ConnId) -> Option<u64> {
        self.conns.get(&conn).and_then(|c| c.identity)
    }

    /// Whether a connection's pose frames currently go by UDP.
    pub fn udp_up(&self, conn: ConnId) -> bool {
        matches!(self.conns.get(&conn).map(|c| &c.udp), Some(Udp::Host(l)) if l.up(Instant::now()))
    }

    /// UDP lane counters of a connection.
    pub fn udp_stats(&self, conn: ConnId) -> Option<UdpStats> {
        match self.conns.get(&conn).map(|c| &c.udp) {
            Some(Udp::Host(l)) => Some(l.stats),
            _ => None,
        }
    }

    /// Why a connection ended or is refused (until `closed()` drops it).
    pub fn error(&self, conn: ConnId) -> Option<&str> {
        self.conns.get(&conn).and_then(|c| c.err.as_deref())
    }

    /// How long new connections may take to finish the handshake.
    pub fn set_handshake_timeout(&mut self, t: Duration) {
        self.handshake_timeout = t;
    }

    fn close_conn(&mut self, id: ConnId) {
        if !self.closed.contains(&id) {
            self.closed.push(id);
        }
    }

    /// Read the datagram socket: probes are answered, data goes to its connection.
    fn pump_udp(&mut self) {
        let Some(sock) = self.udp.as_mut() else {
            return;
        };
        let now = Instant::now();
        let mut buf = [0u8; udp::MAX_DATAGRAM + 1];
        for _ in 0..MAX_UDP_READS {
            match sock.recv_from(&mut buf) {
                Ok((n, from)) => {
                    let dg = &buf[..n.min(buf.len())];
                    let Some(sid) = UdpLane::sid_of(dg) else {
                        continue;
                    };
                    let Some(id) = self.sids.get(&sid).copied() else {
                        continue;
                    };
                    let Some(conn) = self.conns.get_mut(&id) else {
                        continue;
                    };
                    let Udp::Host(lane) = &mut conn.udp else {
                        continue;
                    };
                    match lane.open(dg, from, now) {
                        Ok(Opened::Probe) => {
                            if let Some(ack) = lane.seal_ack() {
                                let _ = sock.send_to(&ack, from);
                            }
                        }
                        Ok(Opened::Data(d)) => {
                            if conn.udp_in.len() < MAX_UDP_INBOX {
                                conn.udp_in.push(d);
                            }
                        }
                        _ => {}
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                // A reset from an earlier unreachable reply (Windows reports it on the next read).
                Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
                Err(_) => break,
            }
        }
    }
}

impl TcpHost {
    /// Accept new connections and drop dead ones; returns the new ids.
    pub fn accept(&mut self) -> Vec<ConnId> {
        let mut new = Vec::new();
        let now = Instant::now();
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    let handshaking = self
                        .conns
                        .values()
                        .filter(|c| matches!(c.link, Link::Hs(_)))
                        .count();
                    if self.conns.len() >= self.max_conns
                        || (self.roster.is_some() && handshaking >= MAX_HANDSHAKING)
                    {
                        continue; // dropped: the stream closes
                    }
                    let conn = if self.roster.is_some() {
                        let cfg = if self.udp.is_some() {
                            UdpCfg::Host
                        } else {
                            UdpCfg::Off
                        };
                        Conn::base(
                            stream,
                            Link::Hs(Stage::ServerAwaitHello),
                            cfg,
                            self.handshake_timeout,
                        )
                    } else {
                        Conn::plain(stream)
                    };
                    if let Ok(conn) = conn {
                        let id = self.next;
                        self.next += 1;
                        self.conns.insert(id, conn);
                        new.push(id);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        // Handshakes that stalled, and credentials revoked since the last poll.
        let mut drop_ids = Vec::new();
        for (id, c) in self.conns.iter_mut() {
            if matches!(c.link, Link::Hs(_)) && now > c.deadline {
                c.fail("the handshake timed out".into());
            }
            if let (Some(who), Some(roster)) = (c.identity, &self.roster) {
                if c.open && !roster.admits(who) {
                    c.fail("this credential was revoked".into());
                }
            }
            if !c.open {
                drop_ids.push(*id);
            }
        }
        for id in drop_ids {
            self.close_conn(id);
        }
        self.pump_udp();
        new
    }

    /// Append every frame that arrived from `conn`, and drive it.
    pub fn recv(&mut self, conn: ConnId, out: &mut Vec<Vec<u8>>) {
        self.pump_udp();
        let Some(c) = self.conns.get_mut(&conn) else {
            return;
        };
        c.read_frames(self.roster.as_ref(), out);
        out.append(&mut c.udp_in);
        if let (Some(sid), false) = (c.sid, c.sid_registered) {
            if matches!(c.udp, Udp::Host(_)) {
                self.sids.insert(sid, conn);
            }
            c.sid_registered = true;
        }
        if !c.open {
            self.close_conn(conn);
        }
    }

    /// Queue one frame to `conn`.
    pub fn send(&mut self, conn: ConnId, lane: Lane, bytes: &[u8]) {
        let Some(c) = self.conns.get_mut(&conn) else {
            return;
        };
        let mut sent = false;
        if lane == Lane::Lossy && matches!(c.link, Link::Open(_)) {
            if let Some(sock) = self.udp.as_mut() {
                sent = c.host_udp_send(bytes, sock.as_mut(), Instant::now());
            }
        }
        if !sent {
            c.queue(lane, bytes);
        }
        if !c.open {
            self.close_conn(conn);
        }
    }

    /// Ids that closed since the last call; their state is freed.
    pub fn closed(&mut self) -> Vec<ConnId> {
        let gone: Vec<ConnId> = std::mem::take(&mut self.closed);
        for c in &gone {
            if let Some(conn) = self.conns.remove(c) {
                if let Some(sid) = conn.sid {
                    self.sids.remove(&sid);
                }
            }
        }
        gone
    }

    /// Bytes queued to `conn` and not yet written to its socket: a sender with
    /// a lot to say waits while this is large.
    pub fn queued(&self, conn: ConnId) -> usize {
        self.conns
            .get(&conn)
            .map_or(0, |c| c.outbox.len() + c.pending_bytes)
    }

    /// Close a connection.
    pub fn kick(&mut self, conn: ConnId) {
        if let Some(c) = self.conns.get_mut(&conn) {
            c.open = false;
            self.close_conn(conn);
        }
    }
}
