//! TCP for a shared editing session: length-prefixed frames on non-blocking
//! sockets, polled from the editor's tick (no thread, no async).
//!
//! Two kinds of connection share the code:
//!
//! * **Secure** ([`listen_secure`], [`connect_secure`]): a PSK-authenticated
//!   X25519 handshake, then ChaCha20-Poly1305 records (`secure.rs`); the
//!   token or credential never crosses the wire, a wrong one closes the
//!   connection, and tampering, replay, dropping and reordering are detected.
//!   Pose frames take the UDP lane (`udp.rs`) while it is up and fall back to
//!   this connection's lossy lane when it is not.
//! * **Plain** ([`listen`], [`connect`]): the old unencrypted framing, kept
//!   until every caller moves to the secure pair. Use it on nothing but a
//!   trusted network.
//!
//! A plain frame is `u32` length, one lane byte, then the protocol bytes; a
//! peer that declares a frame over [`MAX_FRAME`] is dropped.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use collab::host::ConnId;
use collab::Lane;

use super::{ClientWire, HostWire};

// The new files of this transport live beside this one; declared here so the
// collab module list stays as it is. `dead_code` is allowed until the host and
// join controls call the secure constructors (see the plan, section 17.7).
#[path = "secure.rs"]

pub mod secure;
#[path = "udp.rs"]

pub mod udp;

pub use secure::{Roster, SecureError, Secret};
pub use udp::{Datagrams, UdpStats};

use secure::{ClientHandshake, Established, ServerHandshake, Session, UdpKeys};
use udp::{ClientUdp, Opened, UdpLane};

/// Largest payload accepted from a peer.
pub const MAX_FRAME: usize = 4 << 20;
/// Most unsent bytes kept for a peer that does not read.
const MAX_OUTBOX: usize = 32 << 20;
/// Bytes a client may queue before its handshake finishes.
const MAX_PENDING: usize = 8 << 20;
/// Bytes read from one connection in one poll (a flood cannot hold the loop).
const MAX_READ_PER_POLL: usize = 8 << 20;
/// A handshake that has not finished by then is dropped.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// Connections that may be mid-handshake at once on a host.
const MAX_HANDSHAKING: usize = 8;
/// Datagram frames held per connection until the session takes them.
const MAX_UDP_INBOX: usize = 256;
/// Datagrams the host reads per poll.
const MAX_UDP_READS: usize = 256;

const LANE_RELIABLE: u8 = 0;
const LANE_LOSSY: u8 = 1;

fn lane_byte(lane: Lane) -> u8 {
    if lane == Lane::Reliable {
        LANE_RELIABLE
    } else {
        LANE_LOSSY
    }
}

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
        ClientOpts { udp: true, probe_timeout: Duration::from_secs(2), udp_dest: None, udp_io: None }
    }
}

enum Stage {
    ClientAwaitHello(ClientHandshake),
    ClientAwaitProof(ClientHandshake),
    ServerAwaitHello,
    ServerAwaitProof(ServerHandshake),
}

enum Link {
    Plain,
    Hs(Stage),
    Open(Box<Session>),
    Dead,
}

enum Udp {
    None,
    Client(Box<ClientUdp>),
    Host(Box<UdpLane>),
}

enum UdpCfg {
    Off,
    Host,
    Client(ClientOpts),
}

struct Conn {
    stream: TcpStream,
    inbox: Vec<u8>,
    outbox: VecDeque<u8>,
    open: bool,
    link: Link,
    /// Frames queued by a client before its handshake finished.
    pending: VecDeque<(Lane, Vec<u8>)>,
    pending_bytes: usize,
    deadline: Instant,
    /// The credential id that proved itself (0 = the shared token).
    identity: Option<u64>,
    err: Option<String>,
    cfg: UdpCfg,
    udp: Udp,
    /// The UDP session id, once keys exist (the host routes datagrams by it).
    sid: Option<[u8; 8]>,
    sid_registered: bool,
    udp_in: Vec<Vec<u8>>,
}

impl Conn {
    fn base(stream: TcpStream, link: Link, cfg: UdpCfg, deadline: Duration) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        let _ = stream.set_nodelay(true);
        Ok(Conn {
            stream,
            inbox: Vec::new(),
            outbox: VecDeque::new(),
            open: true,
            link,
            pending: VecDeque::new(),
            pending_bytes: 0,
            deadline: Instant::now() + deadline,
            identity: None,
            err: None,
            cfg,
            udp: Udp::None,
            sid: None,
            sid_registered: false,
            udp_in: Vec::new(),
        })
    }

    fn plain(stream: TcpStream) -> io::Result<Self> {
        Self::base(stream, Link::Plain, UdpCfg::Off, Duration::ZERO)
    }

    fn fail(&mut self, why: String) {
        self.open = false;
        self.err.get_or_insert(why);
        self.link = Link::Dead;
        self.inbox.clear();
        self.pending.clear();
        self.pending_bytes = 0;
    }

    fn queue(&mut self, lane: Lane, bytes: &[u8]) {
        profiling::profile_scope!("collab::tcp::queue");
        if !self.open || bytes.len() > MAX_FRAME {
            return;
        }
        match &mut self.link {
            Link::Dead => return,
            Link::Hs(_) => {
                if self.pending_bytes + bytes.len() > MAX_PENDING {
                    self.fail("too much queued before the handshake finished".into());
                    return;
                }
                self.pending_bytes += bytes.len();
                self.pending.push_back((lane, bytes.to_vec()));
                return;
            }
            Link::Open(session) => {
                if lane == Lane::Lossy {
                    if let Udp::Client(c) = &mut self.udp {
                        if c.send(bytes, Instant::now()) {
                            return;
                        }
                    }
                }
                if self.outbox.len() + bytes.len() > MAX_OUTBOX {
                    self.open = false;
                    return;
                }
                if session.seal(lane_byte(lane), bytes, &mut self.outbox).is_err() {
                    self.open = false;
                    return;
                }
            }
            Link::Plain => {
                if self.outbox.len() + bytes.len() > MAX_OUTBOX {
                    // A peer that does not read is dropped, not buffered without end.
                    self.open = false;
                    return;
                }
                self.outbox.extend((bytes.len() as u32).to_le_bytes());
                self.outbox.push_back(lane_byte(lane));
                self.outbox.extend(bytes);
            }
        }
        self.flush();
    }

    fn flush(&mut self) {
        profiling::profile_scope!("collab::tcp::flush");
        while !self.outbox.is_empty() && self.open {
            let (a, _) = self.outbox.as_slices();
            match self.stream.write(a) {
                Ok(0) => self.open = false,
                Ok(n) => {
                    self.outbox.drain(..n);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => self.open = false,
            }
        }
    }

    /// Read what is there and split it into frames.
    fn read_frames(&mut self, roster: Option<&Roster>, out: &mut Vec<Vec<u8>>) {
        profiling::profile_scope!("collab::tcp::read_frames");
        if matches!(self.link, Link::Hs(_)) && Instant::now() > self.deadline {
            self.fail("the handshake timed out".into());
        }
        self.flush();
        let mut buf = [0u8; 16 * 1024];
        let mut budget = MAX_READ_PER_POLL;
        while self.open && budget > 0 {
            match self.stream.read(&mut buf) {
                Ok(0) => self.open = false,
                Ok(n) => {
                    budget = budget.saturating_sub(n);
                    self.ingest(&buf[..n], roster, out);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => self.open = false,
            }
        }
        if let Udp::Client(c) = &mut self.udp {
            c.poll(Instant::now(), out);
        }
        self.flush();
    }

    fn ingest(&mut self, data: &[u8], roster: Option<&Roster>, out: &mut Vec<Vec<u8>>) {
        match self.link {
            Link::Plain => {
                self.inbox.extend_from_slice(data);
                self.parse_plain(out);
            }
            Link::Hs(_) => {
                self.inbox.extend_from_slice(data);
                self.advance_handshake(roster);
                if matches!(self.link, Link::Open(_)) && !self.inbox.is_empty() {
                    let rest = std::mem::take(&mut self.inbox);
                    self.feed_open(&rest, out);
                }
            }
            Link::Open(_) => self.feed_open(data, out),
            Link::Dead => {}
        }
    }

    fn feed_open(&mut self, data: &[u8], out: &mut Vec<Vec<u8>>) {
        let Link::Open(session) = &mut self.link else { return };
        let mut records = Vec::new();
        let result = session.feed(data, &mut records);
        for (lane, payload) in records {
            if lane == LANE_RELIABLE || lane == LANE_LOSSY {
                out.push(payload);
            }
        }
        if let Err(e) = result {
            self.fail(e.to_string());
        }
    }

    fn advance_handshake(&mut self, roster: Option<&Roster>) {
        loop {
            let msg = match secure::hs_take(&mut self.inbox) {
                Ok(Some(m)) => m,
                Ok(None) => return,
                Err(e) => return self.fail(e.to_string()),
            };
            let stage = match std::mem::replace(&mut self.link, Link::Dead) {
                Link::Hs(s) => s,
                other => {
                    self.link = other;
                    return;
                }
            };
            if let Err(e) = self.step(stage, &msg, roster) {
                self.fail(e.to_string());
                return;
            }
            if !matches!(self.link, Link::Hs(_)) {
                return;
            }
        }
    }

    fn step(&mut self, stage: Stage, msg: &[u8], roster: Option<&Roster>) -> Result<(), SecureError> {
        match stage {
            Stage::ClientAwaitHello(mut hs) => {
                let proof = hs.on_server_hello(msg)?;
                self.outbox.extend(secure::hs_frame(&proof));
                self.link = Link::Hs(Stage::ClientAwaitProof(hs));
            }
            Stage::ClientAwaitProof(hs) => {
                let est = hs.on_server_proof(msg)?;
                self.establish(est);
            }
            Stage::ServerAwaitHello => {
                let roster = roster.ok_or(SecureError::Malformed)?;
                let (hs, m2) = ServerHandshake::on_client_hello(msg, roster)?;
                self.outbox.extend(secure::hs_frame(&m2));
                self.link = Link::Hs(Stage::ServerAwaitProof(hs));
            }
            Stage::ServerAwaitProof(hs) => {
                let roster = roster.ok_or(SecureError::Malformed)?;
                let (m4, est) = hs.on_client_proof(msg, roster)?;
                self.outbox.extend(secure::hs_frame(&m4));
                self.establish(est);
            }
        }
        Ok(())
    }

    fn establish(&mut self, est: Established) {
        self.identity = Some(est.identity);
        self.link = Link::Open(Box::new(est.session));
        self.setup_udp(&est.udp);
        let pending = std::mem::take(&mut self.pending);
        self.pending_bytes = 0;
        for (lane, bytes) in pending {
            self.queue(lane, &bytes);
        }
    }

    fn setup_udp(&mut self, keys: &UdpKeys) {
        self.sid = Some(keys.sid);
        match std::mem::replace(&mut self.cfg, UdpCfg::Off) {
            UdpCfg::Off => {}
            UdpCfg::Host => self.udp = Udp::Host(Box::new(UdpLane::new(keys))),
            UdpCfg::Client(opts) => {
                if !opts.udp {
                    return;
                }
                let Ok(peer) = self.stream.peer_addr() else { return };
                let dest = opts.udp_dest.unwrap_or(peer);
                let io: Option<Box<dyn Datagrams>> = match opts.udp_io {
                    Some(io) => Some(io),
                    None => {
                        let bind = if dest.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
                        UdpSocket::bind(bind).and_then(|s| s.set_nonblocking(true).map(|_| s)).ok().map(|s| Box::new(s) as Box<dyn Datagrams>)
                    }
                };
                if let Some(io) = io {
                    self.udp = Udp::Client(Box::new(ClientUdp::new(io, dest, keys, Instant::now(), opts.probe_timeout)));
                }
            }
        }
    }

    fn parse_plain(&mut self, out: &mut Vec<Vec<u8>>) {
        profiling::profile_scope!("collab::tcp::parse");
        let mut at = 0;
        while self.inbox.len() - at >= 5 {
            let len = u32::from_le_bytes(self.inbox[at..at + 4].try_into().expect("four bytes")) as usize;
            if len > MAX_FRAME {
                self.open = false;
                self.inbox.clear();
                return;
            }
            if self.inbox.len() - at - 5 < len {
                break;
            }
            out.push(self.inbox[at + 5..at + 5 + len].to_vec());
            at += 5 + len;
        }
        self.inbox.drain(..at);
    }

    /// Send a lossy frame from the host on its datagram socket. False: use TCP.
    fn host_udp_send(&mut self, bytes: &[u8], sock: &mut dyn Datagrams, now: Instant) -> bool {
        let Udp::Host(lane) = &mut self.udp else { return false };
        if lane.up(now) {
            if let (Some(peer), Some(dg)) = (lane.peer, lane.seal_data(bytes)) {
                if sock.send_to(&dg, peer).is_ok() {
                    return true;
                }
            }
        }
        lane.note_fallback();
        false
    }
}

/// A guest's connection to the host.
pub struct TcpClientWire {
    conn: Conn,
}

fn resolve(addr: &str) -> io::Result<SocketAddr> {
    addr.to_socket_addrs()?.next().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no address"))
}

/// Connect to a host over the old plain framing. Fails after `timeout`.
pub fn connect(addr: &str, timeout: Duration) -> io::Result<TcpClientWire> {
    let stream = TcpStream::connect_timeout(&resolve(addr)?, timeout)?;
    Ok(TcpClientWire { conn: Conn::plain(stream)? })
}

/// Connect to a secure host. `secret` is the session token or a credential
/// (`pc1....`) the host issued; it is proved in the handshake, never sent.
/// A wrong secret shows as the connection closing with [`TcpClientWire::error`] set.
pub fn connect_secure(addr: &str, timeout: Duration, secret: &str, opts: ClientOpts) -> io::Result<TcpClientWire> {
    let stream = TcpStream::connect_timeout(&resolve(addr)?, timeout)?;
    let (hs, msg1) = ClientHandshake::start(Secret::parse(secret)).map_err(|e| io::Error::other(e.to_string()))?;
    let mut conn = Conn::base(stream, Link::Hs(Stage::ClientAwaitHello(hs)), UdpCfg::Client(opts), HANDSHAKE_TIMEOUT)?;
    conn.outbox.extend(secure::hs_frame(&msg1));
    conn.flush();
    Ok(TcpClientWire { conn })
}

impl TcpClientWire {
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
    pub fn udp_stats(&self) -> Option<UdpStats> {
        match &self.conn.udp {
            Udp::Client(c) => Some(c.lane.stats),
            _ => None,
        }
    }
}

impl ClientWire for TcpClientWire {
    fn send(&mut self, lane: Lane, bytes: &[u8]) {
        self.conn.queue(lane, bytes);
    }
    fn recv(&mut self, out: &mut Vec<Vec<u8>>) {
        self.conn.read_frames(None, out);
    }
    fn is_open(&self) -> bool {
        self.conn.open
    }
}

/// The host's listening socket and its connections.
pub struct TcpHostWire {
    listener: TcpListener,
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
pub fn listen(addr: &str, max_conns: usize) -> io::Result<TcpHostWire> {
    let listener = TcpListener::bind(addr)?;
    listener.set_nonblocking(true)?;
    Ok(TcpHostWire { listener, conns: HashMap::new(), next: 1, closed: Vec::new(), max_conns, roster: None, udp: None, sids: HashMap::new(), handshake_timeout: HANDSHAKE_TIMEOUT })
}

/// Listen for secure connections: each must prove a secret `roster` admits.
/// With `udp`, a datagram socket is bound to the same port for the pose lane
/// (if that port is taken the host runs without it, on TCP only).
pub fn listen_secure(addr: &str, max_conns: usize, roster: Roster, udp: bool) -> io::Result<TcpHostWire> {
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

impl TcpHostWire {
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
        profiling::profile_scope!("collab::udp::pump");
        let Some(sock) = self.udp.as_mut() else { return };
        let now = Instant::now();
        let mut buf = [0u8; udp::MAX_DATAGRAM + 1];
        for _ in 0..MAX_UDP_READS {
            match sock.recv_from(&mut buf) {
                Ok((n, from)) => {
                    let dg = &buf[..n.min(buf.len())];
                    let Some(sid) = UdpLane::sid_of(dg) else { continue };
                    let Some(id) = self.sids.get(&sid).copied() else { continue };
                    let Some(conn) = self.conns.get_mut(&id) else { continue };
                    let Udp::Host(lane) = &mut conn.udp else { continue };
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

impl HostWire for TcpHostWire {
    fn accept(&mut self) -> Vec<ConnId> {
        profiling::profile_scope!("collab::tcp::accept");
        let mut new = Vec::new();
        let now = Instant::now();
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    let handshaking = self.conns.values().filter(|c| matches!(c.link, Link::Hs(_))).count();
                    if self.conns.len() >= self.max_conns || (self.roster.is_some() && handshaking >= MAX_HANDSHAKING) {
                        continue; // dropped: the stream closes
                    }
                    let conn = if self.roster.is_some() {
                        let cfg = if self.udp.is_some() { UdpCfg::Host } else { UdpCfg::Off };
                        Conn::base(stream, Link::Hs(Stage::ServerAwaitHello), cfg, self.handshake_timeout)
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

    fn recv(&mut self, conn: ConnId, out: &mut Vec<Vec<u8>>) {
        self.pump_udp();
        let Some(c) = self.conns.get_mut(&conn) else { return };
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

    fn send(&mut self, conn: ConnId, lane: Lane, bytes: &[u8]) {
        let Some(c) = self.conns.get_mut(&conn) else { return };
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

    fn closed(&mut self) -> Vec<ConnId> {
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

    fn kick(&mut self, conn: ConnId) {
        if let Some(c) = self.conns.get_mut(&conn) {
            c.open = false;
            self.close_conn(conn);
        }
    }
}

#[cfg(test)]
mod tests;
