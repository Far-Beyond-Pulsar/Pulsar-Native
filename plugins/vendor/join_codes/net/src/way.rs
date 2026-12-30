//! The ways to the other ends: directly, or through the relay.

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::{Mutex, RwLock};

use super::line::State;
use super::{random, Message, Secret, HOST};
use std::time::Instant;
use pulsar_net::udp::Datagrams;

/// How often another end is knocked at: at first, once it answers, and when it
/// did not for a while.
const KNOCK: Duration = Duration::from_millis(200);
const KNOCK_DIRECT: Duration = Duration::from_secs(1);
const KNOCK_LATER: Duration = Duration::from_secs(10);
/// How long "at first" is.
const AT_FIRST: Duration = Duration::from_secs(5);
/// Without an answer for this long, the relay carries everything again.
const DIRECT_LASTS: Duration = Duration::from_millis(3500);
/// Addresses another end is knocked at.
const MAX_DOORS: usize = 4;

/// An address the other end may be reached at.
pub(super) struct Door {
    pub at: SocketAddr,
    /// What was sent there and nowhere else: who says it back is there.
    pub nonce: u64,
}

/// The way to another end.
pub(super) struct Way {
    pub token: Secret,
    /// What the relay calls the player (host's end).
    pub number: u32,
    pub doors: Vec<Door>,
    /// Where it answered, and when it last did.
    pub answered: Option<(SocketAddr, Instant)>,
    since: Instant,
    /// When the relay last spoke of it.
    pub called: Instant,
    pub knocked: Option<Instant>,
}

impl Way {
    pub fn new(token: Secret, number: u32, now: Instant) -> Self {
        Self {
            token,
            number,
            doors: Vec::new(),
            answered: None,
            since: now,
            called: now,
            knocked: None,
        }
    }

    pub fn direct(&self, now: Instant) -> Option<SocketAddr> {
        let (at, when) = self.answered?;
        (now.saturating_duration_since(when) < DIRECT_LASTS).then_some(at)
    }

    /// The other end may be at `at` too.
    pub fn may_be_at(&mut self, at: SocketAddr) {
        if self.doors.len() < MAX_DOORS && self.doors.iter().all(|door| door.at != at) {
            if let Ok(nonce) = random() {
                let nonce = u64::from_be_bytes(nonce);
                self.doors.push(Door { at, nonce });
            }
        }
    }

    pub fn knock_every(&self, now: Instant) -> Duration {
        if self.direct(now).is_some() {
            KNOCK_DIRECT
        } else if now.saturating_duration_since(self.since) < AT_FIRST {
            KNOCK
        } else {
            KNOCK_LATER
        }
    }
}

#[derive(Default)]
pub(super) struct Routes {
    pub relay: Option<SocketAddr>,
    /// By the address the owner knows the other end by.
    pub ways: HashMap<SocketAddr, Way>,
    /// The player with each of the relay's numbers (host's end).
    pub numbers: HashMap<u32, SocketAddr>,
    /// The other end at each address it was heard from directly.
    pub known: HashMap<SocketAddr, SocketAddr>,
}

#[derive(Default)]
pub(super) struct Shared {
    pub state: Mutex<State>,
    pub routes: RwLock<Routes>,
}

/// Send `datagram` the best way there is.
pub(super) fn send(
    io: &mut dyn Datagrams,
    shared: &Shared,
    datagram: &[u8],
    to: SocketAddr,
) -> io::Result<usize> {
    let routes = shared.routes.read();
    let Some(way) = routes.ways.get(&to) else {
        drop(routes);
        // The host is not found yet: lost, and said again.
        return match to {
            HOST => Ok(datagram.len()),
            _ => io.send_to(datagram, to),
        };
    };
    if let Some(at) = way.direct(Instant::now()) {
        drop(routes);
        return io.send_to(datagram, at);
    }
    let message = match to {
        HOST => Message::Pass(datagram),
        _ => Message::PassOf(way.number, datagram),
    };
    let relay = routes.relay;
    drop(routes);
    if let Some(relay) = relay {
        io.send_to(&message.write(), relay)?;
    }
    Ok(datagram.len())
}

/// Another handle on a [`Line`], to send with.
pub(super) struct Outward {
    pub io: Box<dyn Datagrams>,
    pub shared: Arc<Shared>,
}

impl Datagrams for Outward {
    fn send_to(&mut self, buf: &[u8], to: SocketAddr) -> io::Result<usize> {
        send(self.io.as_mut(), &self.shared, buf, to)
    }

    fn recv_from(&mut self, _: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        Err(io::ErrorKind::WouldBlock.into())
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
