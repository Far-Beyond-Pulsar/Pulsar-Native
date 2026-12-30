//! An end's part: its socket, with the way to each other end behind it.

use std::io;
use std::net::SocketAddr;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use super::way::{send, Door, Outward, Routes, Shared, Way};
use super::{random, Code, LocateError, Message, Refusal, Secret, Whereabouts, HOST, MAGIC};
use std::time::Instant;
use pulsar_net::guard::MAX_READ;
use pulsar_net::secure::SecureError;
use pulsar_net::udp::Datagrams;

/// How often the clock is looked at for what is due.
const STEP: Duration = Duration::from_millis(20);
/// How often the relay is asked while it has not answered.
const ASK: Duration = Duration::from_millis(400);
/// How often it is told that this end is still there: routers forget a way out
/// after half a minute or later.
const STAY: Duration = Duration::from_secs(5);
/// A relay that has said nothing for this long does not answer: before it did
/// what was asked, and after.
const SILENT: Duration = Duration::from_secs(6);
const SILENT_LATER: Duration = Duration::from_secs(16);
/// How often one that does not answer is asked.
const RETRY: Duration = Duration::from_secs(2);
/// A host forgets a player of whom neither they nor the relay spoke for this
/// long.
const FORGOTTEN: Duration = Duration::from_secs(60);
/// Messages about the way taken in before the owner gets to do something else.
const MAX_ASIDE: usize = 64;

/// How an end stands with the relay.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum State {
    /// It has not answered yet.
    #[default]
    Asking,
    /// Host: players find it by this code. Player: the relay knows the host
    /// with this code.
    Ready(Code),
    /// It cannot be reached, or refused, and why. It is asked again.
    Failed(String),
}

/// Looks at a [`Line`] that somebody else owns.
#[derive(Clone)]
pub struct Look(Arc<Shared>);

impl Look {
    /// How it stands with the relay.
    pub fn state(&self) -> State {
        self.0.state.lock().clone()
    }

    /// How many other ends are reached without the relay, and how many there
    /// are.
    pub fn direct(&self) -> (usize, usize) {
        let now = Instant::now();
        let routes = self.0.routes.read();
        let direct = |way: &&Way| way.direct(now).is_some();
        (
            routes.ways.values().filter(direct).count(),
            routes.ways.len(),
        )
    }
}

/// Which end this is.
enum End {
    Host { key: Secret },
    Player { code: Code, token: Secret },
}

/// Where the relay is, once it was found.
enum Relay {
    Sought(Receiver<Result<Whereabouts, LocateError>>),
    At(Whereabouts),
    Nowhere,
}

/// A socket through which a session's ends reach each other by way of a relay,
/// and directly as soon as that works.
pub struct Line<D: Datagrams> {
    io: D,
    end: End,
    relay: Relay,
    shared: Arc<Shared>,
    cookie: Vec<u8>,
    stepped: Option<Instant>,
    asked: Option<Instant>,
    /// When asking began, or the relay last answered.
    heard: Option<Instant>,
    /// It did what was asked.
    accepted: bool,
    /// Something came from the other end (player's end).
    met: bool,
    /// What the socket gave.
    datagram: [u8; MAX_READ],
}

impl<D: Datagrams> Line<D> {
    /// The host's end, at the socket that players use who know its address.
    /// `relay` says where the relay is ([`locate`](super::locate)), as soon as
    /// that is known. The code is in [`Look::state`]. An error gives the
    /// socket back.
    pub fn host(
        io: D,
        relay: Receiver<Result<Whereabouts, LocateError>>,
    ) -> Result<(Self, Look), (D, SecureError)> {
        match random() {
            Ok(key) => Ok(Self::new(io, relay, End::Host { key })),
            Err(error) => Err((io, error)),
        }
    }

    /// The end of a player who joins the host with `code`, whom they call
    /// [`HOST`].
    pub fn join(
        io: D,
        relay: Receiver<Result<Whereabouts, LocateError>>,
        code: Code,
    ) -> Result<(Self, Look), SecureError> {
        let token = random()?;
        Ok(Self::new(io, relay, End::Player { code, token }))
    }

    fn new(io: D, relay: Receiver<Result<Whereabouts, LocateError>>, end: End) -> (Self, Look) {
        let shared = Arc::new(Shared::default());
        let line = Self {
            io,
            end,
            relay: Relay::Sought(relay),
            shared: Arc::clone(&shared),
            cookie: Vec::new(),
            stepped: None,
            asked: None,
            heard: None,
            accepted: false,
            met: false,
            datagram: [0; MAX_READ],
        };
        (line, Look(shared))
    }

    fn say(&self, state: State) {
        let mut said = self.shared.state.lock();
        if *said != state {
            *said = state;
        }
    }

    /// Ask the relay for what this end wants of it, or say that it still does.
    fn ask(&mut self, at: Whereabouts, now: Instant) {
        let (near, cookie) = (at.near, self.cookie.as_slice());
        let message = match self.end {
            End::Host { key } => Message::Open { key, near, cookie },
            End::Player { code, token } => Message::Join {
                code,
                token,
                near,
                cookie,
            },
        };
        let _ = self.io.send_to(&message.write(), at.relay);
        self.asked = Some(now);
    }

    /// Do what is due.
    fn step(&mut self, now: Instant) {
        let since = |then: Instant| now.saturating_duration_since(then);
        if self.stepped.is_some_and(|at| since(at) < STEP) {
            return;
        }
        self.stepped = Some(now);
        if let Relay::Sought(answer) = &self.relay {
            match answer.try_recv() {
                Ok(Ok(at)) => {
                    self.shared.routes.write().relay = Some(at.relay);
                    self.heard = Some(now);
                    self.relay = Relay::At(at);
                }
                Ok(Err(error)) => {
                    self.relay = Relay::Nowhere;
                    self.say(State::Failed(error.to_string()));
                }
                Err(TryRecvError::Disconnected) => {
                    self.relay = Relay::Nowhere;
                    self.say(State::Failed("The relay was not found".to_owned()));
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Relay::At(at) = self.relay {
            let patience = if self.accepted { SILENT_LATER } else { SILENT };
            let silent = self.heard.is_some_and(|heard| since(heard) >= patience);
            if silent {
                self.accepted = false;
                self.say(State::Failed("The relay does not answer".to_owned()));
            }
            // The host may not have heard of a player it has not answered.
            let waits = matches!(self.end, End::Player { .. }) && !self.met;
            let settled = self.accepted && !waits;
            let every = match settled {
                _ if silent => RETRY,
                true => STAY,
                false => ASK,
            };
            if self.asked.is_none_or(|asked| since(asked) >= every) {
                self.ask(at, now);
            }
        }
        self.knock(now);
    }

    /// Knock at the other ends' doors, and forget who is gone.
    fn knock(&mut self, now: Instant) {
        let due = |way: &Way| {
            let every = way.knock_every(now);
            (way.knocked).is_none_or(|at| now.saturating_duration_since(at) >= every)
        };
        if !self.shared.routes.read().ways.values().any(due) {
            return;
        }
        let mut routes = self.shared.routes.write();
        let hosts = matches!(self.end, End::Host { .. });
        let Routes {
            ways,
            known,
            numbers,
            ..
        } = &mut *routes;
        ways.retain(|_, way| {
            let quiet = now.saturating_duration_since(way.called) >= FORGOTTEN;
            !hosts || !quiet || way.direct(now).is_some()
        });
        known.retain(|_, of| ways.contains_key(of));
        numbers.retain(|_, of| ways.contains_key(of));
        for way in ways.values_mut().filter(|way| due(way)) {
            way.knocked = Some(now);
            let token = way.token;
            for &Door { at, nonce } in &way.doors {
                let probe = Message::Probe { token, nonce };
                let _ = self.io.send_to(&probe.write(), at);
            }
        }
    }

    /// Take in a message about the way. `Some`: it carries a datagram, which is
    /// this long now and at the front, from this end. `Err`: it is none of ours.
    fn hear(
        &mut self,
        length: usize,
        from: SocketAddr,
        now: Instant,
    ) -> Result<Option<(usize, SocketAddr)>, ()> {
        let message = Message::read(&self.datagram[..length]).ok_or(())?;
        let relay = match self.relay {
            Relay::At(at) if at.relay == from => at,
            _ => return self.hear_directly(message.owned().ok_or(())?, from, now),
        };
        self.heard = Some(now);
        let carried = match message {
            Message::Pass(datagram) if matches!(self.end, End::Player { .. }) => {
                self.met = true;
                Some((datagram.len(), HOST))
            }
            Message::PassOf(number, datagram) => {
                let routes = self.shared.routes.read();
                let player = routes.numbers.get(&number);
                player.map(|player| (datagram.len(), *player))
            }
            other => {
                if let Message::Cookie(cookie) = other {
                    // One answer for each: this cannot go round in circles.
                    if self.cookie != cookie {
                        self.cookie = cookie.to_vec();
                        self.ask(relay, now);
                    }
                } else if let Some(other) = other.owned() {
                    self.hear_relay(other, relay, now);
                }
                None
            }
        };
        if let Some((carried, _)) = carried {
            self.datagram.copy_within(length - carried..length, 0);
        }
        Ok(carried)
    }

    fn hear_relay(&mut self, message: Message<'static>, relay: Whereabouts, now: Instant) {
        match (message, &mut self.end) {
            (Message::Opened(code), End::Host { .. }) => {
                self.accepted = true;
                self.say(State::Ready(code));
            }
            (Message::Found { host, near }, &mut End::Player { code, token }) => {
                self.accepted = true;
                self.say(State::Ready(code));
                let mut routes = self.shared.routes.write();
                let way = routes.ways.entry(HOST);
                let way = way.or_insert_with(|| Way::new(token, 0, now));
                way.called = now;
                for door in [Some(host), near].into_iter().flatten() {
                    way.may_be_at(door);
                }
            }
            (
                Message::Caller {
                    number,
                    token,
                    player,
                    near,
                },
                End::Host { .. },
            ) => {
                let mut routes = self.shared.routes.write();
                let way = routes.ways.entry(player);
                let way = way.or_insert_with(|| Way::new(token, number, now));
                if way.token != token {
                    *way = Way::new(token, number, now);
                }
                let before = std::mem::replace(&mut way.number, number);
                way.called = now;
                for door in [Some(player), near].into_iter().flatten() {
                    way.may_be_at(door);
                }
                if before != number && routes.numbers.get(&before) == Some(&player) {
                    routes.numbers.remove(&before);
                }
                routes.numbers.insert(number, player);
            }
            // It started anew, or a router did: ask at once.
            (Message::Unknown, _) => {
                if std::mem::take(&mut self.accepted) {
                    self.ask(relay, now);
                }
            }
            (Message::Refused(Refusal::Taken), End::Host { key }) => {
                if let Ok(other) = random() {
                    *key = other;
                }
            }
            (Message::Refused(why), _) => {
                self.accepted = false;
                // Ask again, but not as if there had been no answer.
                self.asked = Some(now + STAY - ASK);
                self.say(State::Failed(match why {
                    Refusal::NoGame | Refusal::Taken => "No game has this code".to_owned(),
                    Refusal::Full => "The relay is full".to_owned(),
                }));
            }
            _ => {}
        }
    }

    /// Something came that did not pass the relay.
    fn hear_directly(
        &mut self,
        message: Message<'static>,
        from: SocketAddr,
        now: Instant,
    ) -> Result<Option<(usize, SocketAddr)>, ()> {
        let (Message::Probe { token, .. } | Message::Heard { token, .. }) = message else {
            return Err(());
        };
        let mut routes = self.shared.routes.write();
        let Routes { ways, known, .. } = &mut *routes;
        let Some((name, way)) = ways.iter_mut().find(|(_, way)| way.token == token) else {
            // Of somebody the relay did not speak of yet, or does no longer.
            return Ok(None);
        };
        match message {
            Message::Probe { nonce, .. } => {
                let answer = Message::Heard { token, nonce };
                let _ = self.io.send_to(&answer.write(), from);
                // Some routers use another port for each address: this is the
                // one for us.
                way.may_be_at(from);
                known.insert(from, *name);
            }
            Message::Heard { nonce, .. } => {
                let at_door = |door: &Door| door.at == from && door.nonce == nonce;
                if way.doors.iter().any(at_door) {
                    // The first that answers is kept while it does.
                    if way.direct(now).is_none_or(|at| at == from) {
                        way.answered = Some((from, now));
                    }
                    known.insert(from, *name);
                }
            }
            _ => {}
        }
        Ok(None)
    }
}

impl Message<'_> {
    /// The message, if it is not one that carries bytes.
    fn owned(self) -> Option<Message<'static>> {
        Some(match self {
            Message::Opened(code) => Message::Opened(code),
            Message::Found { host, near } => Message::Found { host, near },
            Message::Caller {
                number,
                token,
                player,
                near,
            } => Message::Caller {
                number,
                token,
                player,
                near,
            },
            Message::Refused(why) => Message::Refused(why),
            Message::Unknown => Message::Unknown,
            Message::Probe { token, nonce } => Message::Probe { token, nonce },
            Message::Heard { token, nonce } => Message::Heard { token, nonce },
            _ => return None,
        })
    }
}

impl<D: Datagrams> Datagrams for Line<D> {
    fn send_to(&mut self, buf: &[u8], to: SocketAddr) -> io::Result<usize> {
        send(&mut self.io, &self.shared, buf, to)
    }

    fn recv_from(&mut self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        let now = Instant::now();
        self.step(now);
        for _ in 0..MAX_ASIDE {
            let (length, from) = self.io.recv_from(&mut self.datagram)?;
            let mut length = length.min(self.datagram.len());
            let mut name = from;
            if self.datagram[..length].starts_with(MAGIC) {
                match self.hear(length, from, now) {
                    Ok(None) => continue,
                    Ok(Some(carried)) => (length, name) = carried,
                    Err(()) => {}
                }
            } else {
                let routes = self.shared.routes.read();
                if let Some(known) = routes.known.get(&from) {
                    name = *known;
                    self.met = true;
                }
            }
            let length = length.min(buf.len());
            buf[..length].copy_from_slice(&self.datagram[..length]);
            return Ok((length, name));
        }
        // There may be more: the caller asks again.
        Err(io::ErrorKind::Interrupted.into())
    }

    fn another(&self) -> Option<Box<dyn Datagrams>> {
        Some(Box::new(Outward {
            io: self.io.another()?,
            shared: Arc::clone(&self.shared),
        }))
    }

    fn room(&self) -> usize {
        self.io.room()
    }

    fn headers(&self) -> usize {
        self.io.headers()
    }
}

impl<D: Datagrams> Drop for Line<D> {
    fn drop(&mut self) {
        if let (Relay::At(at), End::Host { key }) = (&self.relay, &self.end) {
            let _ = self.io.send_to(&Message::Close(*key).write(), at.relay);
        }
    }
}
