//! A game's connections over one UDP socket: a [`Host`] and its [`Client`]s.
//!
//! The handshake is [`secure`](crate::secure)'s, carried in plain datagrams
//! (`PSH1 | step | message`) that are repeated until answered. After it every
//! datagram is sealed by a [`UdpLane`] and carries one of two channels: a
//! [`Reliable`] segment, or a state datagram that is never repeated.
//!
//! Polled by the owner; time is the owner's, in microseconds.

use std::collections::HashMap;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::time::Instant;

use crate::reliable::Reliable;
use crate::secure::{ClientHandshake, Established, Roster, Secret, ServerHandshake};
use crate::udp::{Datagrams, Opened, UdpLane, MAX_DATAGRAM, MAX_PAYLOAD};

/// Largest state datagram a caller may send.
pub const MAX_STATE: usize = MAX_PAYLOAD - 1;
/// The secret of a game with no password: traffic is sealed, anyone may join.
pub const OPEN_SECRET: &str = "pulsar-game-open";

const MAGIC: &[u8; 4] = b"PSH1";
const RELIABLE: u8 = 0;
const STATE: u8 = 1;
/// Handshakes in progress at once.
const MAX_PENDING: usize = 64;
/// Connections at once, whatever the game asks for.
const MAX_PEERS: usize = 256;
const PENDING_US: u64 = 5_000_000;
const RETRY_US: u64 = 200_000;
const KEEPALIVE_US: u64 = 500_000;
const MAX_READS: usize = 512;

/// A non-blocking UDP socket bound to `addr`.
pub fn bind(addr: SocketAddr) -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind(addr)?;
    socket.set_nonblocking(true)?;
    Ok(socket)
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

/// An established connection: the sealed lane and its reliable channel.
struct Link {
    lane: UdpLane,
    addr: SocketAddr,
    reliable: Reliable,
    heard_us: u64,
    spoke_us: u64,
}

impl Link {
    fn new(established: &Established, addr: SocketAddr, now_us: u64) -> Self {
        Self {
            lane: UdpLane::new(&established.udp),
            addr,
            reliable: Reliable::default(),
            heard_us: now_us,
            spoke_us: now_us,
        }
    }

    /// Open one datagram; its messages and state go to the two sinks.
    fn open(
        &mut self,
        datagram: &[u8],
        from: SocketAddr,
        now_us: u64,
        messages: &mut Vec<Vec<u8>>,
        state: &mut Vec<Vec<u8>>,
    ) {
        let Ok(opened) = self.lane.open(datagram, from, Instant::now()) else {
            return;
        };
        self.addr = from;
        self.heard_us = now_us;
        let Opened::Data(data) = opened else { return };
        match data.split_first() {
            Some((&RELIABLE, segment)) => self.reliable.read(segment, messages),
            Some((&STATE, payload)) => state.push(payload.to_vec()),
            _ => {}
        }
    }

    fn put(&mut self, io: &mut dyn Datagrams, channel: u8, payload: &[u8], now_us: u64) {
        let mut data = Vec::with_capacity(payload.len() + 1);
        data.push(channel);
        data.extend_from_slice(payload);
        if let Some(datagram) = self.lane.seal_data(&data) {
            let _ = io.send_to(&datagram, self.addr);
            self.spoke_us = now_us;
        }
    }

    fn flush(&mut self, io: &mut dyn Datagrams, now_us: u64) {
        let mut segment = Vec::new();
        while self.reliable.write(now_us, MAX_STATE, &mut segment) {
            self.put(io, RELIABLE, &segment, now_us);
        }
        if now_us >= self.spoke_us + KEEPALIVE_US {
            if let Some(datagram) = self.lane.seal_probe() {
                let _ = io.send_to(&datagram, self.addr);
                self.spoke_us = now_us;
            }
        }
    }
}

/// Read every waiting datagram.
fn drain(io: &mut dyn Datagrams, mut each: impl FnMut(&mut dyn Datagrams, &[u8], SocketAddr)) {
    let mut buffer = [0u8; MAX_DATAGRAM + 1];
    for _ in 0..MAX_READS {
        match io.recv_from(&mut buffer) {
            Ok((length, from)) => each(io, &buffer[..length.min(buffer.len())], from),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            // A peer that went away shows as a reset on Windows; keep reading.
            Err(_) => continue,
        }
    }
}

/// What happened since the last poll.
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    /// A connection finished its handshake.
    Connected(u32),
    /// A reliable message, in order.
    Message(u32, Vec<u8>),
    /// A state datagram (may be lost or missing; never out of order).
    State(u32, Vec<u8>),
    /// A connection went quiet for longer than the timeout.
    Disconnected(u32),
}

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

struct Pending {
    hello: Vec<u8>,
    challenge: Vec<u8>,
    state: ServerHandshake,
    since_us: u64,
}

struct Peer {
    link: Link,
    /// Sent again if the client repeats its proof.
    proof: Vec<u8>,
}

/// The listening end.
pub struct Host {
    io: Metered,
    roster: Roster,
    pending: HashMap<SocketAddr, Pending>,
    peers: HashMap<u32, Peer>,
    next_peer: u32,
    timeout_us: u64,
}

impl Host {
    /// Listen on `io` for clients holding `password` (`None`: anyone).
    pub fn new(io: Box<dyn Datagrams>, password: Option<&str>, timeout_us: u64) -> Self {
        Self {
            io: Metered {
                io,
                traffic: Traffic::default(),
            },
            roster: Roster::new(Some(password.unwrap_or(OPEN_SECRET))),
            pending: HashMap::new(),
            peers: HashMap::new(),
            next_peer: 1,
            timeout_us,
        }
    }

    /// What the socket carried so far.
    pub fn traffic(&self) -> Traffic {
        self.io.traffic
    }

    /// Queue a reliable message for `peer`. `false`: the peer is gone or has
    /// stopped acknowledging.
    pub fn send(&mut self, peer: u32, message: &[u8]) -> bool {
        self.peers
            .get_mut(&peer)
            .is_some_and(|p| p.link.reliable.send(message))
    }

    /// Send a state datagram (at most [`MAX_STATE`] bytes) now.
    pub fn send_state(&mut self, peer: u32, payload: &[u8], now_us: u64) {
        if let Some(p) = self.peers.get_mut(&peer) {
            p.link.put(&mut self.io, STATE, payload, now_us);
        }
    }

    /// Forget `peer`, after sending what is queued for it.
    pub fn disconnect(&mut self, peer: u32, now_us: u64) {
        if let Some(mut p) = self.peers.remove(&peer) {
            p.link.flush(&mut self.io, now_us);
        }
    }

    /// Send queued reliable messages, repeats and keepalives.
    pub fn flush(&mut self, now_us: u64) {
        for peer in self.peers.values_mut() {
            peer.link.flush(&mut self.io, now_us);
        }
    }

    /// Read what arrived.
    pub fn poll(&mut self, now_us: u64, events: &mut Vec<Event>) {
        let Host {
            io,
            roster,
            pending,
            peers,
            next_peer,
            timeout_us,
        } = self;
        pending.retain(|_, p| now_us < p.since_us + PENDING_US);
        drain(io, |io, datagram, from| {
            if let Some((step, message)) = handshake_step(datagram) {
                if step == 1 {
                    if let Some(known) = pending.get(&from).filter(|p| p.hello == message) {
                        let _ = io.send_to(&handshake_datagram(2, &known.challenge), from);
                    } else if pending.len() < MAX_PENDING {
                        if let Ok((state, challenge)) =
                            ServerHandshake::on_client_hello(message, roster)
                        {
                            let _ = io.send_to(&handshake_datagram(2, &challenge), from);
                            pending.insert(
                                from,
                                Pending {
                                    hello: message.to_vec(),
                                    challenge,
                                    state,
                                    since_us: now_us,
                                },
                            );
                        }
                    }
                } else if step == 3 {
                    if let Some(p) = pending.remove(&from) {
                        let Ok((proof, established)) = p.state.on_client_proof(message, roster)
                        else {
                            return;
                        };
                        if peers.len() >= MAX_PEERS {
                            return;
                        }
                        let _ = io.send_to(&handshake_datagram(4, &proof), from);
                        let id = *next_peer;
                        *next_peer += 1;
                        peers.insert(
                            id,
                            Peer {
                                link: Link::new(&established, from, now_us),
                                proof,
                            },
                        );
                        events.push(Event::Connected(id));
                    } else if let Some(p) = peers.values().find(|p| p.link.addr == from) {
                        let _ = io.send_to(&handshake_datagram(4, &p.proof), from);
                    }
                }
                return;
            }
            let Some(sid) = UdpLane::sid_of(datagram) else {
                return;
            };
            let Some((&id, peer)) = peers.iter_mut().find(|(_, p)| p.link.lane.sid() == sid) else {
                return;
            };
            let (mut messages, mut state) = (Vec::new(), Vec::new());
            peer.link
                .open(datagram, from, now_us, &mut messages, &mut state);
            events.extend(messages.into_iter().map(|m| Event::Message(id, m)));
            events.extend(state.into_iter().map(|s| Event::State(id, s)));
        });
        peers.retain(|&id, p| {
            let alive = now_us < p.link.heard_us + *timeout_us;
            if !alive {
                events.push(Event::Disconnected(id));
            }
            alive
        });
    }
}

/// The host's id in a [`Client`]'s events.
pub const HOST: u32 = 0;

enum ClientState {
    /// Waiting for the server's challenge; `sent` is repeated.
    Hello(ClientHandshake, Vec<u8>),
    /// Waiting for the server's proof; `sent` is repeated.
    Proof(ClientHandshake, Vec<u8>),
    Up(Box<Link>),
    Closed,
}

/// The joining end.
pub struct Client {
    io: Box<dyn Datagrams>,
    server: SocketAddr,
    state: ClientState,
    sent_us: Option<u64>,
    started_us: Option<u64>,
    timeout_us: u64,
}

impl Client {
    /// Connect through `io` to `server` with `password`.
    pub fn new(
        io: Box<dyn Datagrams>,
        server: SocketAddr,
        password: Option<&str>,
        timeout_us: u64,
    ) -> Result<Self, String> {
        let secret = Secret::parse(password.unwrap_or(OPEN_SECRET));
        let (handshake, hello) = ClientHandshake::start(secret).map_err(|e| e.to_string())?;
        Ok(Self {
            io,
            server,
            state: ClientState::Hello(handshake, hello),
            sent_us: None,
            started_us: None,
            timeout_us,
        })
    }

    /// Whether the handshake is done and the server is answering.
    pub fn connected(&self) -> bool {
        matches!(self.state, ClientState::Up(_))
    }

    /// Queue a reliable message. `false` while not connected.
    pub fn send(&mut self, message: &[u8]) -> bool {
        match &mut self.state {
            ClientState::Up(link) => link.reliable.send(message),
            _ => false,
        }
    }

    /// Send a state datagram (at most [`MAX_STATE`] bytes) now.
    pub fn send_state(&mut self, payload: &[u8], now_us: u64) {
        if let ClientState::Up(link) = &mut self.state {
            link.put(self.io.as_mut(), STATE, payload, now_us);
        }
    }

    /// Send queued reliable messages, repeats and keepalives, or the
    /// handshake step that has had no answer.
    pub fn flush(&mut self, now_us: u64) {
        let (step, message) = match &mut self.state {
            ClientState::Hello(_, message) => (1, message),
            ClientState::Proof(_, message) => (3, message),
            ClientState::Up(link) => return link.flush(self.io.as_mut(), now_us),
            ClientState::Closed => return,
        };
        if self.sent_us.is_none_or(|at| now_us >= at + RETRY_US) {
            let _ = self
                .io
                .send_to(&handshake_datagram(step, message), self.server);
            self.sent_us = Some(now_us);
        }
    }

    /// Read what arrived; events name the server [`HOST`].
    pub fn poll(&mut self, now_us: u64, events: &mut Vec<Event>) {
        let started = *self.started_us.get_or_insert(now_us);
        let Client {
            io,
            server,
            state,
            sent_us,
            timeout_us,
            ..
        } = self;
        drain(io.as_mut(), |io, datagram, from| {
            if from != *server {
                return;
            }
            if let Some((step, message)) = handshake_step(datagram) {
                *state = match (std::mem::replace(state, ClientState::Closed), step) {
                    (ClientState::Hello(mut handshake, hello), 2) => {
                        match handshake.on_server_hello(message) {
                            Ok(proof) => {
                                let _ = io.send_to(&handshake_datagram(3, &proof), *server);
                                *sent_us = Some(now_us);
                                ClientState::Proof(handshake, proof)
                            }
                            // A wrong password, or a forged answer: keep asking.
                            Err(_) => ClientState::Hello(handshake, hello),
                        }
                    }
                    (ClientState::Proof(handshake, _), 4) => {
                        match handshake.on_server_proof(message) {
                            Ok(established) => {
                                events.push(Event::Connected(HOST));
                                ClientState::Up(Box::new(Link::new(&established, from, now_us)))
                            }
                            Err(_) => {
                                events.push(Event::Disconnected(HOST));
                                ClientState::Closed
                            }
                        }
                    }
                    (other, _) => other,
                };
                return;
            }
            if let ClientState::Up(link) = state {
                let (mut messages, mut states) = (Vec::new(), Vec::new());
                link.open(datagram, from, now_us, &mut messages, &mut states);
                events.extend(messages.into_iter().map(|m| Event::Message(HOST, m)));
                events.extend(states.into_iter().map(|s| Event::State(HOST, s)));
            }
        });
        let lost = match state {
            ClientState::Up(link) => now_us >= link.heard_us + *timeout_us,
            ClientState::Hello(..) | ClientState::Proof(..) => now_us >= started + *timeout_us,
            ClientState::Closed => false,
        };
        if lost {
            *state = ClientState::Closed;
            events.push(Event::Disconnected(HOST));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::udp::tests::{addr, shim_pair, B};

    fn run(
        password: Option<&str>,
        client_password: Option<&str>,
        loss: u64,
    ) -> (Vec<Event>, Vec<Event>) {
        let (client_io, host_io, _) = shim_pair(loss, 5, 5);
        let mut host = Host::new(Box::new(host_io), password, 10_000_000);
        let mut client =
            Client::new(Box::new(client_io), addr(B), client_password, 10_000_000).unwrap();
        let (mut at_host, mut at_client) = (Vec::new(), Vec::new());
        let mut queued = false;
        for step in 0..1000u64 {
            let now = step * 20_000;
            client.poll(now, &mut at_client);
            host.poll(now, &mut at_host);
            if !queued && client.connected() {
                for i in 0..50u8 {
                    assert!(client.send(&[i; 1500]));
                }
                queued = true;
            }
            client.flush(now);
            host.flush(now);
        }
        (at_host, at_client)
    }

    #[test]
    fn connects_and_delivers_in_order_under_loss() {
        let (at_host, at_client) = run(Some("secret"), Some("secret"), 25);
        assert_eq!(at_client.first(), Some(&Event::Connected(HOST)));
        let got: Vec<u8> = at_host
            .iter()
            .filter_map(|e| match e {
                Event::Message(_, m) if m.len() == 1500 => Some(m[0]),
                _ => None,
            })
            .collect();
        assert_eq!(got, (0..50).collect::<Vec<u8>>());
    }

    #[test]
    fn a_wrong_password_never_connects() {
        let (at_host, at_client) = run(Some("secret"), Some("guess"), 0);
        assert!(at_host.is_empty());
        assert!(!at_client.contains(&Event::Connected(HOST)));
    }
}
