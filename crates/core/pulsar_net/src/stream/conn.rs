//! One TCP connection's state: framing, the handshake and the UDP lane.

use crate::clock::Instant;
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{TcpStream, UdpSocket};
use std::time::Duration;

use super::{ClientOpts, Lane, MAX_FRAME};
use crate::secure::{
    self, ClientHandshake, Established, Roster, SecureError, ServerHandshake, Session, UdpKeys,
};
use crate::udp::{ClientUdp, Datagrams, UdpLane};

/// Most unsent bytes kept for a peer that does not read.
const MAX_OUTBOX: usize = 32 << 20;
/// Bytes a client may queue before its handshake finishes.
const MAX_PENDING: usize = 8 << 20;
/// Bytes read from one connection in one poll (a flood cannot hold the loop).
const MAX_READ_PER_POLL: usize = 8 << 20;
/// A handshake that has not finished by then is dropped.
const LANE_RELIABLE: u8 = 0;
const LANE_LOSSY: u8 = 1;

fn lane_byte(lane: Lane) -> u8 {
    if lane == Lane::Reliable {
        LANE_RELIABLE
    } else {
        LANE_LOSSY
    }
}

pub(super) enum Stage {
    ClientAwaitHello(Box<ClientHandshake>),
    ClientAwaitProof(Box<ClientHandshake>),
    ServerAwaitHello,
    ServerAwaitProof(Box<ServerHandshake>),
}

pub(super) enum Link {
    Plain,
    Hs(Stage),
    Open(Box<Session>),
    Dead,
}

pub(super) enum Udp {
    None,
    Client(Box<ClientUdp>),
    Host(Box<UdpLane>),
}

pub(super) enum UdpCfg {
    Off,
    Host,
    Client(ClientOpts),
}

pub(super) struct Conn {
    pub(super) stream: TcpStream,
    pub(super) inbox: Vec<u8>,
    pub(super) outbox: VecDeque<u8>,
    pub(super) open: bool,
    pub(super) link: Link,
    /// Frames queued by a client before its handshake finished.
    pub(super) pending: VecDeque<(Lane, Vec<u8>)>,
    pub(super) pending_bytes: usize,
    pub(super) deadline: Instant,
    /// The credential id that proved itself (0 = the shared token).
    pub(super) identity: Option<u64>,
    pub(super) err: Option<String>,
    pub(super) cfg: UdpCfg,
    pub(super) udp: Udp,
    /// The UDP session id, once keys exist (the host routes datagrams by it).
    pub(super) sid: Option<[u8; 8]>,
    pub(super) sid_registered: bool,
    pub(super) udp_in: Vec<Vec<u8>>,
}

impl Conn {
    pub(super) fn base(
        stream: TcpStream,
        link: Link,
        cfg: UdpCfg,
        deadline: Duration,
    ) -> io::Result<Self> {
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

    pub(super) fn plain(stream: TcpStream) -> io::Result<Self> {
        Self::base(stream, Link::Plain, UdpCfg::Off, Duration::ZERO)
    }

    pub(super) fn fail(&mut self, why: String) {
        self.open = false;
        self.err.get_or_insert(why);
        self.link = Link::Dead;
        self.inbox.clear();
        self.pending.clear();
        self.pending_bytes = 0;
    }

    pub(super) fn queue(&mut self, lane: Lane, bytes: &[u8]) {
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
                if session
                    .seal(lane_byte(lane), bytes, &mut self.outbox)
                    .is_err()
                {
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

    pub(super) fn flush(&mut self) {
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
    pub(super) fn read_frames(&mut self, roster: Option<&Roster>, out: &mut Vec<Vec<u8>>) {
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

    pub(super) fn ingest(&mut self, data: &[u8], roster: Option<&Roster>, out: &mut Vec<Vec<u8>>) {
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
        let Link::Open(session) = &mut self.link else {
            return;
        };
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

    fn step(
        &mut self,
        stage: Stage,
        msg: &[u8],
        roster: Option<&Roster>,
    ) -> Result<(), SecureError> {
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
                self.link = Link::Hs(Stage::ServerAwaitProof(Box::new(hs)));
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
                let Ok(peer) = self.stream.peer_addr() else {
                    return;
                };
                let dest = opts.udp_dest.unwrap_or(peer);
                let io: Option<Box<dyn Datagrams>> = match opts.udp_io {
                    Some(io) => Some(io),
                    None => {
                        let bind = if dest.is_ipv4() {
                            "0.0.0.0:0"
                        } else {
                            "[::]:0"
                        };
                        UdpSocket::bind(bind)
                            .and_then(|s| s.set_nonblocking(true).map(|_| s))
                            .ok()
                            .map(|s| Box::new(s) as Box<dyn Datagrams>)
                    }
                };
                if let Some(io) = io {
                    self.udp = Udp::Client(Box::new(ClientUdp::new(
                        io,
                        dest,
                        keys,
                        Instant::now(),
                        opts.probe_timeout,
                    )));
                }
            }
        }
    }

    fn parse_plain(&mut self, out: &mut Vec<Vec<u8>>) {
        let mut at = 0;
        while self.inbox.len() - at >= 5 {
            let len =
                u32::from_le_bytes(self.inbox[at..at + 4].try_into().expect("four bytes")) as usize;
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
    pub(super) fn host_udp_send(
        &mut self,
        bytes: &[u8],
        sock: &mut dyn Datagrams,
        now: Instant,
    ) -> bool {
        let Udp::Host(lane) = &mut self.udp else {
            return false;
        };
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
