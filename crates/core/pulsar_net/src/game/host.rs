//! The listening end.

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;

use super::door::Door;
use super::link::Link;
use super::{drain, handshake_datagram, handshake_step, Channel, Event, Way, OPEN_SECRET};
use crate::secure::{Roster, SecureError};
use crate::udp::{Datagrams, UdpLane};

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

    fn recv_from(&mut self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        let received = self.io.recv_from(buf)?;
        self.traffic.received += 1;
        self.traffic.received_bytes += received.0 as u64;
        Ok(received)
    }
}

struct Peer {
    link: Link,
    /// Sent again if the client repeats its proof.
    proof: Vec<u8>,
}

/// One of a [`Host`]'s sockets, to send with from one thread.
pub struct Socket(Metered);

/// One connection's sending side, apart from the others.
pub struct Outlet<'a> {
    peer: u32,
    link: &'a mut Link,
}

impl Outlet<'_> {
    /// Whose connection it is.
    pub fn peer(&self) -> u32 {
        self.peer
    }

    /// Send a state datagram (at most [`MAX_STATE`](super::MAX_STATE) bytes) now.
    pub fn send_state(&mut self, socket: &mut Socket, payload: &[u8], now_us: u64) {
        self.link.send_state(&mut socket.0, payload, now_us);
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
        self.link.flush(&mut socket.0, now_us);
    }
}

/// The listening end.
pub struct Host {
    /// The socket it reads, then more handles on it ([`Host::split`]).
    sockets: Vec<Socket>,
    door: Door,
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
            joined: Joined {
                peers: HashMap::new(),
                sessions: HashMap::new(),
                joined_from: HashMap::new(),
                next_peer: 1,
            },
            timeout_us,
        })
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
        let outlets = self.joined.peers.iter_mut().map(|(&peer, p)| Outlet {
            peer,
            link: &mut p.link,
        });
        (outlets.collect(), &mut self.sockets)
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        let joined = &self.joined;
        joined.peers.is_empty() && joined.sessions.is_empty() && joined.joined_from.is_empty()
    }

    /// What only this end and `peer` know, and is of this connection alone.
    pub fn binding(&self, peer: u32) -> Option<[u8; 32]> {
        self.joined.peers.get(&peer).map(|p| p.link.binding)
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

    /// Queue a reliable message for `peer`. `false`: the peer is gone or has
    /// stopped acknowledging.
    pub fn send(&mut self, peer: u32, channel: Channel, message: &[u8]) -> bool {
        let peer = self.joined.peers.get_mut(&peer);
        peer.is_some_and(|p| p.link.send(channel, message))
    }

    /// Send a state datagram (at most [`MAX_STATE`](super::MAX_STATE) bytes)
    /// now.
    pub fn send_state(&mut self, peer: u32, payload: &[u8], now_us: u64) {
        if let Some(p) = self.joined.peers.get_mut(&peer) {
            (p.link).send_state(&mut self.sockets[0].0, payload, now_us);
        }
    }

    /// Send a message (at most [`MAX_STATE`](super::MAX_STATE) bytes) now,
    /// once.
    pub fn send_loose(&mut self, peer: u32, payload: &[u8], now_us: u64) {
        if let Some(p) = self.joined.peers.get_mut(&peer) {
            (p.link).send_loose(&mut self.sockets[0].0, payload, now_us);
        }
    }

    /// Forget `peer`, after sending what is queued for it.
    pub fn disconnect(&mut self, peer: u32, now_us: u64) {
        if let Some(mut p) = self.joined.peers.remove(&peer) {
            p.link.flush(&mut self.sockets[0].0, now_us);
            self.joined.sessions.remove(&p.link.lane.sid());
            self.joined.joined_from.retain(|_, id| *id != peer);
        }
    }

    /// Send queued reliable messages, repeats, answers and keepalives.
    pub fn flush(&mut self, now_us: u64) {
        for peer in self.joined.peers.values_mut() {
            peer.link.flush(&mut self.sockets[0].0, now_us);
        }
    }

    /// Read what arrived.
    pub fn poll(&mut self, now_us: u64, events: &mut Vec<Event>) {
        let (door, joined) = (&mut self.door, &mut self.joined);
        door.sweep(now_us);
        drain(
            &mut self.sockets[0].0,
            |io, datagram, from| match handshake_step(datagram) {
                Some((1, hello)) => door.hello(io, hello, from, now_us),
                Some((3, proof)) => {
                    events.extend(joined.enter(io, door, proof, from, now_us));
                }
                Some(_) => {}
                None => joined.open(io, datagram, from, now_us, events),
            },
        );
        joined.drop_quiet(now_us, self.timeout_us, events);
    }
}

impl Joined {
    /// A client shows its proof.
    fn enter(
        &mut self,
        io: &mut dyn Datagrams,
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
        self.peers.insert(id, Peer { link, proof });
        Some(Event::Connected(id))
    }

    fn open(
        &mut self,
        io: &mut dyn Datagrams,
        datagram: &mut [u8],
        from: SocketAddr,
        now_us: u64,
        events: &mut Vec<Event>,
    ) {
        let session = UdpLane::sid_of(datagram).and_then(|sid| self.sessions.get(&sid));
        let Some(&id) = session else {
            return;
        };
        if let Some(peer) = self.peers.get_mut(&id) {
            peer.link.open(io, datagram, from, now_us, id, events);
        }
    }

    /// Forget who has not been heard of for too long.
    fn drop_quiet(&mut self, now_us: u64, timeout_us: u64, events: &mut Vec<Event>) {
        let (sessions, joined_from) = (&mut self.sessions, &mut self.joined_from);
        self.peers.retain(|&id, p| {
            let alive = now_us < p.link.heard_us + timeout_us;
            if !alive {
                events.push(Event::Disconnected(id));
                sessions.remove(&p.link.lane.sid());
                joined_from.retain(|_, joined| *joined != id);
            }
            alive
        });
    }
}
