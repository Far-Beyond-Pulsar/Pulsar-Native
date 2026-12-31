//! The listening end.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};

#[cfg(not(target_family = "wasm"))]
use super::browser::Identity;
use super::browser::{Browsers, Handle, Session};
use super::door::Door;
use super::link::Link;
use super::{drain, handshake_datagram, handshake_step, Channel, Event, Way, OPEN_SECRET, SEALED};
use crate::secure::{Roster, SecureError};
use crate::udp::{Datagrams, UdpLane, HEADERS};

/// Connections at once, whatever the game asks for.
pub const MAX_PEERS: usize = 4096;

/// What a [`Host`]'s socket carried since it was made, without IP and UDP
/// headers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Traffic {
    /// Datagrams sent.
    pub sent: u64,
    /// Their bytes.
    pub sent_bytes: u64,
    /// Datagrams the system did not take (its send buffer was full).
    pub refused: u64,
    /// Datagrams read.
    pub received: u64,
    /// Their bytes.
    pub received_bytes: u64,
}

/// A socket that counts what passes through it.
struct Metered {
    io: Box<dyn Datagrams>,
    traffic: Traffic,
}

impl Datagrams for Metered {
    fn send_to(&mut self, buf: &[u8], to: SocketAddr) -> io::Result<usize> {
        let sent = self.io.send_to(buf, to);
        if sent.is_ok() {
            self.traffic.sent += 1;
            self.traffic.sent_bytes += buf.len() as u64;
        } else {
            self.traffic.refused += 1;
        }
        sent
    }

    fn room(&self) -> usize {
        self.io.room()
    }

    fn headers(&self) -> usize {
        self.io.headers()
    }

    fn recv_from(&mut self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        let received = self.io.recv_from(buf)?;
        self.traffic.received += 1;
        self.traffic.received_bytes += received.0 as u64;
        Ok(received)
    }
}

/// The way to one player: the socket, or a browser's session on it.
pub(super) struct Through<'a> {
    io: &'a mut dyn Datagrams,
    session: Option<&'a mut Session>,
}

impl<'a> Through<'a> {
    pub fn new(io: &'a mut dyn Datagrams, session: Option<&'a mut Session>) -> Self {
        Self { io, session }
    }

    /// A browser is told that this is the end.
    fn end(self, now_us: u64) {
        if let Some(session) = self.session {
            session.end(self.io, now_us);
        }
    }
}

impl Datagrams for Through<'_> {
    fn send_to(&mut self, buf: &[u8], to: SocketAddr) -> io::Result<usize> {
        match &mut self.session {
            Some(session) => session.send(self.io, buf),
            None => self.io.send_to(buf, to),
        }
    }

    /// Nothing is read here: what comes is handed on.
    fn recv_from(&mut self, _: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        Err(io::ErrorKind::WouldBlock.into())
    }

    fn room(&self) -> usize {
        match &self.session {
            Some(session) => session.room(),
            None => self.io.room(),
        }
    }

    fn headers(&self) -> usize {
        let around = self.session.as_ref().map_or(0, |session| session.around());
        self.io.headers() + around
    }
}

struct Peer {
    link: Link,
    /// The browser they play in, if they do.
    browser: Option<Handle>,
    /// Sent again if the client repeats its proof.
    proof: Vec<u8>,
}

/// One of a [`Host`]'s sockets, to send with from one thread.
pub struct Socket(Metered);

/// One connection's sending side, apart from the others.
pub struct Outlet<'a> {
    peer: u32,
    link: &'a mut Link,
    session: Option<&'a mut Session>,
}

impl Outlet<'_> {
    /// Whose connection it is.
    pub fn peer(&self) -> u32 {
        self.peer
    }

    /// Largest state datagram that goes in one piece: a longer one, up to
    /// [`MAX_STATE`](super::MAX_STATE) bytes, may go in two.
    pub fn most(&self) -> usize {
        let room = self.session.as_ref().map(|session| session.room());
        room.map_or(super::MAX_STATE, |room| room.saturating_sub(SEALED))
    }

    /// What a state datagram costs besides what is in it, IP and UDP headers
    /// included.
    pub fn overhead(&self) -> usize {
        let around = self.session.as_ref().map(|session| session.around());
        HEADERS + SEALED + around.unwrap_or(0)
    }

    /// Send a state datagram (at most [`MAX_STATE`](super::MAX_STATE) bytes) now.
    pub fn send_state(&mut self, socket: &mut Socket, payload: &[u8], now_us: u64) {
        let mut io = Through::new(&mut socket.0, self.session.as_deref_mut());
        self.link.send_state(&mut io, payload, now_us);
    }

    /// Bytes that may be sent now, IP and UDP headers included. State sent on
    /// top of it fills queues on the way.
    pub fn allowance(&mut self, now_us: u64) -> usize {
        self.link.allowance(now_us)
    }

    /// There was more to send than was allowed. A connection that never says
    /// so is not given more than it uses.
    pub fn held_back(&mut self) {
        self.link.held_back();
    }

    /// Queue a reliable message. `false`: the peer has stopped acknowledging.
    pub fn send(&mut self, channel: Channel, message: &[u8]) -> bool {
        self.link.send(channel, message)
    }

    /// Send queued reliable messages, repeats and a keepalive, as
    /// [`Host::flush`] does for everyone.
    pub fn flush(&mut self, socket: &mut Socket, now_us: u64) {
        let mut io = Through::new(&mut socket.0, self.session.as_deref_mut());
        self.link.flush(&mut io, now_us);
    }
}

/// The listening end.
pub struct Host {
    /// The socket it reads, then more handles on it ([`Host::split`]).
    sockets: Vec<Socket>,
    door: Door,
    pub(super) browsers: Option<Browsers>,
    joined: Joined,
    timeout_us: u64,
}

/// Who is connected.
struct Joined {
    peers: HashMap<u32, Peer>,
    /// The peer of each session, by the id its datagrams carry.
    sessions: HashMap<[u8; 8], u32>,
    /// The peer that joined from each address.
    joined_from: HashMap<SocketAddr, u32>,
    next_peer: u32,
}

impl Host {
    /// Listen on `io` for clients holding `password` (`None`: anyone).
    pub fn new(
        io: Box<dyn Datagrams>,
        password: Option<&str>,
        timeout_us: u64,
    ) -> Result<Self, SecureError> {
        Ok(Self {
            sockets: vec![Socket(Metered {
                io,
                traffic: Traffic::default(),
            })],
            door: Door::new(Roster::new(Some(password.unwrap_or(OPEN_SECRET))))?,
            browsers: None,
            joined: Joined {
                peers: HashMap::new(),
                sessions: HashMap::new(),
                joined_from: HashMap::new(),
                next_peer: 1,
            },
            timeout_us,
        })
    }

    /// Answer a question about this host with `status`, of at most
    /// [`MAX_STATUS`](super::MAX_STATUS) bytes ([`super::Question`]). A longer
    /// one is not taken; an empty one, the default, answers nothing.
    pub fn set_status(&mut self, status: &[u8]) {
        self.door.set_status(status);
    }

    /// Take players in a browser too, who are shown `identity`. Once there are
    /// some, those who come from now on are.
    #[cfg(not(target_family = "wasm"))]
    pub fn admit_browsers(&mut self, identity: &Identity, now_us: u64) {
        match &mut self.browsers {
            Some(browsers) => browsers.set_identity(identity),
            None => self.browsers = Some(Browsers::new(identity, self.timeout_us, now_us)),
        }
    }

    /// The connection of `peer`, and the way to them.
    fn reach(&mut self, peer: u32) -> Option<(&mut Link, Through<'_>)> {
        let peer = self.joined.peers.get_mut(&peer)?;
        let browsers = self.browsers.as_mut();
        let session = browsers
            .zip(peer.browser)
            .and_then(|(all, it)| all.session(it));
        let through = Through::new(&mut self.sockets[0].0, session);
        Some((&mut peer.link, through))
    }

    /// What the socket carried so far.
    pub fn traffic(&self) -> Traffic {
        let mut total = self.sockets[0].0.traffic;
        for Socket(socket) in &self.sockets[1..] {
            total.sent += socket.traffic.sent;
            total.sent_bytes += socket.traffic.sent_bytes;
            total.refused += socket.traffic.refused;
        }
        total
    }

    /// Every connection's sending side and up to `threads` sockets, at least
    /// one, so that many threads can send state at once.
    pub fn split(&mut self, threads: usize) -> (Vec<Outlet<'_>>, &mut [Socket]) {
        while self.sockets.len() < threads {
            let Some(io) = self.sockets[0].0.io.another() else {
                break;
            };
            self.sockets.push(Socket(Metered {
                io,
                traffic: Traffic::default(),
            }));
        }
        let browsers = self.browsers.iter_mut().flat_map(Browsers::players);
        let mut browsers: HashMap<u32, &mut Session> = browsers.collect();
        let outlets = self.joined.peers.iter_mut().map(|(&peer, p)| Outlet {
            peer,
            link: &mut p.link,
            session: browsers.remove(&peer),
        });
        (outlets.collect(), &mut self.sockets)
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        let joined = &self.joined;
        let browsers = self.browsers.as_ref();
        joined.peers.is_empty()
            && joined.sessions.is_empty()
            && joined.joined_from.is_empty()
            && browsers.is_none_or(Browsers::is_empty)
    }

    /// What only this end and `peer` know, and is of this connection alone.
    pub fn binding(&self, peer: u32) -> Option<[u8; 32]> {
        self.joined.peers.get(&peer).map(|p| p.link.binding)
    }

    /// Whose connection it is, as far as addresses tell
    /// ([`customer`](super::door::customer)). `None` for one from this
    /// machine.
    pub fn customer(&self, peer: u32) -> Option<IpAddr> {
        let customer = super::door::customer(self.joined.peers.get(&peer)?.link.addr);
        (!customer.is_loopback()).then_some(customer)
    }

    /// What is known of the way to `peer`.
    pub fn way(&self, peer: u32) -> Option<Way> {
        self.joined.peers.get(&peer).map(|p| p.link.way())
    }

    /// Bytes of reliable messages on `channel` that `peer` does not have yet.
    pub fn queued(&self, peer: u32, channel: Channel) -> usize {
        let peer = self.joined.peers.get(&peer);
        peer.map_or(0, |p| p.link.queued(channel))
    }

    /// Bytes of the datagrams sent to `peer` so far, without IP and UDP
    /// headers.
    pub fn sent_bytes(&self, peer: u32) -> u64 {
        let peer = self.joined.peers.get(&peer);
        peer.map_or(0, |p| p.link.sent_bytes)
    }

    /// Queue a reliable message for `peer`. `false`: the peer is gone or has
    /// stopped acknowledging.
    pub fn send(&mut self, peer: u32, channel: Channel, message: &[u8]) -> bool {
        let peer = self.joined.peers.get_mut(&peer);
        peer.is_some_and(|p| p.link.send(channel, message))
    }

    /// Send a state datagram (at most [`MAX_STATE`](super::MAX_STATE) bytes)
    /// now.
    pub fn send_state(&mut self, peer: u32, payload: &[u8], now_us: u64) {
        if let Some((link, mut io)) = self.reach(peer) {
            link.send_state(&mut io, payload, now_us);
        }
    }

    /// Send a message (at most [`MAX_STATE`](super::MAX_STATE) bytes) now,
    /// once.
    pub fn send_loose(&mut self, peer: u32, payload: &[u8], now_us: u64) {
        if let Some((link, mut io)) = self.reach(peer) {
            link.send_loose(&mut io, payload, now_us);
        }
    }

    /// Forget `peer`, after sending what is queued for it.
    pub fn disconnect(&mut self, peer: u32, now_us: u64) {
        let Some((link, mut io)) = self.reach(peer) else {
            return;
        };
        link.flush(&mut io, now_us);
        io.end(now_us);
        self.joined.forget(peer);
    }

    /// Send queued reliable messages, repeats, answers and keepalives.
    pub fn flush(&mut self, now_us: u64) {
        let (mut outlets, sockets) = self.split(1);
        for outlet in &mut outlets {
            outlet.flush(&mut sockets[0], now_us);
        }
    }

    /// Read what arrived.
    pub fn poll(&mut self, now_us: u64, events: &mut Vec<Event>) {
        let Self {
            sockets,
            door,
            browsers,
            joined,
            timeout_us,
        } = self;
        let io = &mut sockets[0].0;
        door.sweep(now_us);
        drain(io, |io, datagram, from| {
            let mut through = Through::new(io, None);
            let ours = joined.hear(&mut through, door, datagram, from, now_us, events);
            if let Some(browsers) = browsers.as_mut().filter(|_| !ours) {
                browsers.take(io, datagram, from, now_us);
            }
        });
        if let Some(browsers) = browsers {
            let gone = browsers.step(io, now_us, |io, datagram, from| {
                joined.hear(io, door, datagram, from, now_us, events);
            });
            for peer in gone {
                joined.forget(peer);
                events.push(Event::Disconnected(peer));
            }
        }
        for peer in joined.quiet(now_us, *timeout_us) {
            self.disconnect(peer, now_us);
            events.push(Event::Disconnected(peer));
        }
    }
}

impl Joined {
    /// A datagram came through `io`. `false`: it is none of ours.
    fn hear(
        &mut self,
        io: &mut Through<'_>,
        door: &mut Door,
        datagram: &mut [u8],
        from: SocketAddr,
        now_us: u64,
        events: &mut Vec<Event>,
    ) -> bool {
        match handshake_step(datagram) {
            Some((1, hello)) => door.hello(io, hello, from, now_us),
            Some((3, proof)) => events.extend(self.enter(io, door, proof, from, now_us)),
            Some((6, question)) => door.ask(io, question, from, now_us),
            Some(_) => {}
            None => return self.open(io, datagram, from, now_us, events),
        }
        true
    }

    /// A client shows its proof.
    fn enter(
        &mut self,
        io: &mut Through<'_>,
        door: &mut Door,
        proof: &[u8],
        from: SocketAddr,
        now_us: u64,
    ) -> Option<Event> {
        if !door.expects(from) {
            // It is in, and did not hear so.
            let peer = self.peers.get(self.joined_from.get(&from)?)?;
            let _ = io.send_to(&handshake_datagram(4, &peer.proof), from);
            return None;
        }
        let entrant = door.prove(proof, from)?;
        if self.peers.len() >= MAX_PEERS {
            return None;
        }
        let _ = io.send_to(&handshake_datagram(4, &entrant.proof), from);
        let id = self.next_peer;
        self.next_peer += 1;
        let link = Link::new(&entrant.established, from, now_us);
        self.sessions.insert(link.lane.sid(), id);
        self.joined_from.insert(from, id);
        let proof = entrant.proof;
        let session = io.session.as_deref_mut();
        let browser = session.map(|session| {
            session.peer = Some(id);
            session.handle
        });
        self.peers.insert(
            id,
            Peer {
                link,
                browser,
                proof,
            },
        );
        Some(Event::Connected(id))
    }

    /// A sealed datagram came. `false`: no connection has its id.
    fn open(
        &mut self,
        io: &mut Through<'_>,
        datagram: &mut [u8],
        from: SocketAddr,
        now_us: u64,
        events: &mut Vec<Event>,
    ) -> bool {
        let session = UdpLane::sid_of(datagram).and_then(|sid| self.sessions.get(&sid));
        let Some(&id) = session else {
            return false;
        };
        let browser = io.session.as_ref().map(|session| session.handle);
        let peer = self.peers.get_mut(&id).filter(|p| p.browser == browser);
        if let Some(peer) = peer {
            peer.link.open(io, datagram, from, now_us, id, events);
        }
        true
    }

    /// Who has not been heard of for too long.
    fn quiet(&self, now_us: u64, timeout_us: u64) -> Vec<u32> {
        let quiet = |(_, p): &(&u32, &Peer)| now_us >= p.link.heard_us + timeout_us;
        self.peers.iter().filter(quiet).map(|(id, _)| *id).collect()
    }

    fn forget(&mut self, peer: u32) {
        if let Some(p) = self.peers.remove(&peer) {
            self.sessions.remove(&p.link.lane.sid());
            self.joined_from.retain(|_, id| *id != peer);
        }
    }
}
