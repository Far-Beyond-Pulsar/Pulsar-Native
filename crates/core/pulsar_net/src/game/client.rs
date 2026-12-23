//! The joining end.

use std::net::SocketAddr;

use super::door::COOKIE;
use super::link::Link;
use super::{drain, handshake_datagram, handshake_step, Channel, Event, Way, OPEN_SECRET};
use crate::secure::{ClientHandshake, Secret, SecureError};
use crate::udp::Datagrams;

/// The host's id in a [`Client`]'s events.
pub const HOST: u32 = 0;
/// How often a handshake step that has no answer is repeated.
const RETRY_US: u64 = 200_000;
/// How often a cookie is shown without an answer: it may be too old, or not
/// the server's.
const COOKIE_TRIES: u32 = 5;

enum State {
    /// Waiting for the server's challenge; the hello is repeated, with the
    /// last cookie the server gave.
    Hello {
        handshake: ClientHandshake,
        hello: Vec<u8>,
        cookie: Vec<u8>,
        /// How often it was sent.
        tries: u32,
    },
    /// Waiting for the server's proof; ours is repeated.
    Proof(ClientHandshake, Vec<u8>),
    Up(Box<Link>),
    Closed,
}

/// The joining end.
pub struct Client {
    io: Box<dyn Datagrams>,
    server: SocketAddr,
    state: State,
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
    ) -> Result<Self, SecureError> {
        let secret = Secret::parse(password.unwrap_or(OPEN_SECRET));
        let (handshake, hello) = ClientHandshake::start(secret)?;
        Ok(Self {
            io,
            server,
            state: State::Hello {
                handshake,
                hello,
                cookie: Vec::new(),
                tries: 0,
            },
            sent_us: None,
            started_us: None,
            timeout_us,
        })
    }

    /// Whether the handshake is done and the server is answering.
    pub fn connected(&self) -> bool {
        matches!(self.state, State::Up(_))
    }

    /// What only this end and the server know, and is of this connection
    /// alone; once connected.
    pub fn binding(&self) -> Option<[u8; 32]> {
        match &self.state {
            State::Up(link) => Some(link.binding),
            _ => None,
        }
    }

    /// What is known of the way to the server, once connected.
    pub fn way(&self) -> Option<Way> {
        match &self.state {
            State::Up(link) => Some(link.way()),
            _ => None,
        }
    }

    /// Queue a reliable message. `false` while not connected.
    pub fn send(&mut self, channel: Channel, message: &[u8]) -> bool {
        match &mut self.state {
            State::Up(link) => link.send(channel, message),
            _ => false,
        }
    }

    /// Send a state datagram (at most [`MAX_STATE`](super::MAX_STATE) bytes)
    /// now.
    pub fn send_state(&mut self, payload: &[u8], now_us: u64) {
        if let State::Up(link) = &mut self.state {
            link.send_state(self.io.as_mut(), payload, now_us);
        }
    }

    /// Send a message (at most [`MAX_STATE`](super::MAX_STATE) bytes) now,
    /// once.
    pub fn send_loose(&mut self, payload: &[u8], now_us: u64) {
        if let State::Up(link) = &mut self.state {
            link.send_loose(self.io.as_mut(), payload, now_us);
        }
    }

    /// Send queued reliable messages, repeats, answers and keepalives, or the
    /// handshake step that has had no answer.
    pub fn flush(&mut self, now_us: u64) {
        if let State::Up(link) = &mut self.state {
            return link.flush(self.io.as_mut(), now_us);
        }
        if self.sent_us.is_some_and(|at| now_us < at + RETRY_US) {
            return;
        }
        let datagram = match &mut self.state {
            State::Hello {
                hello,
                cookie,
                tries,
                ..
            } => {
                *tries += 1;
                if *tries > COOKIE_TRIES {
                    cookie.clear();
                    *tries = 0;
                }
                handshake_datagram(1, &[&hello[..], cookie].concat())
            }
            State::Proof(_, proof) => handshake_datagram(3, proof),
            State::Up(_) | State::Closed => return,
        };
        let _ = self.io.send_to(&datagram, self.server);
        self.sent_us = Some(now_us);
    }

    /// Read what arrived; events name the server [`HOST`].
    pub fn poll(&mut self, now_us: u64, events: &mut Vec<Event>) {
        let started = *self.started_us.get_or_insert(now_us);
        let (server, state, sent_us) = (self.server, &mut self.state, &mut self.sent_us);
        drain(self.io.as_mut(), |io, datagram, from| {
            if from != server {
                return;
            }
            if let Some((step, message)) = handshake_step(datagram) {
                let answer = state.step(step, message, from, now_us, events);
                if let Some(answer) = answer {
                    let _ = io.send_to(&answer, server);
                    *sent_us = Some(now_us);
                }
            } else if let State::Up(link) = state {
                link.open(io, datagram, from, now_us, HOST, events);
            }
        });
        let lost = match &self.state {
            State::Up(link) => now_us >= link.heard_us + self.timeout_us,
            State::Hello { .. } | State::Proof(..) => now_us >= started + self.timeout_us,
            State::Closed => false,
        };
        if lost {
            self.state = State::Closed;
            events.push(Event::Disconnected(HOST));
        }
    }
}

impl State {
    /// A handshake datagram came; what to answer.
    fn step(
        &mut self,
        step: u8,
        message: &[u8],
        from: SocketAddr,
        now_us: u64,
        events: &mut Vec<Event>,
    ) -> Option<Vec<u8>> {
        match (&mut *self, step) {
            (
                State::Hello {
                    hello,
                    cookie,
                    tries,
                    ..
                },
                5,
            ) => {
                // One answer for each cookie: this cannot go round in circles.
                if message.len() != COOKIE || message == cookie.as_slice() {
                    return None;
                }
                *cookie = message.to_vec();
                *tries = 1;
                Some(handshake_datagram(1, &[&hello[..], message].concat()))
            }
            (State::Hello { handshake, .. }, 2) => {
                // Wrong: another password, or forged. Keep asking.
                let proof = handshake.on_server_hello(message).ok()?;
                let State::Hello { handshake, .. } = std::mem::replace(self, State::Closed) else {
                    return None;
                };
                let answer = handshake_datagram(3, &proof);
                *self = State::Proof(handshake, proof);
                Some(answer)
            }
            (State::Proof(handshake, _), 4) => {
                // Wrong: forged.
                let established = handshake.on_server_proof(message).ok()?;
                events.push(Event::Connected(HOST));
                *self = State::Up(Box::new(Link::new(&established, from, now_us)));
                None
            }
            _ => None,
        }
    }
}
