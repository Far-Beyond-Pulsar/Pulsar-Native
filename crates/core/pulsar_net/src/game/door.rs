//! Who gets in: the handshake as the host sees it.
//!
//! ```text
//! C -> S  1: hello                    answered with a cookie; nothing is kept
//! S -> C  5: cookie
//! C -> S  1: hello | cookie           now the client is where it says it is
//! S -> C  2: challenge
//! C -> S  3: proof
//! S -> C  4: the server's proof
//! ```
//!
//! A hello costs one hash until its cookie is back, so a flood of hellos from
//! made-up addresses takes no memory and no key exchange. The cookie is a MAC
//! of the address and the hello under a secret of this host's, and holds for
//! ten to twenty seconds. The answer is shorter than the hello, so a host is of
//! no use to flood somebody else. What clients do who are where they say is
//! limited by address and in all.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use ring::hmac;
use ring::rand::SystemRandom;

use super::handshake_datagram;
use super::status::{ASK, MAX_STATUS, NONCE};
use crate::secure::{Established, Roster, SecureError, ServerHandshake};
use crate::udp::Datagrams;

/// Handshakes in progress at once.
const MAX_PENDING: usize = 4096;
const PENDING_US: u64 = 5_000_000;
/// A cookie holds in the span it was made in and in the next.
const COOKIE_US: u64 = 10_000_000;
/// Bytes of a cookie.
pub const COOKIE: usize = 16;
/// Handshakes one address may begin each second, and at once.
const FROM_ONE_PER_S: f64 = 5.0;
const FROM_ONE: f64 = 20.0;
/// The same for all of them. One is about 0.1 ms of work.
const FROM_ALL_PER_S: f64 = 2000.0;
/// Addresses remembered.
const MAX_ADDRESSES: usize = 16_384;

/// So many a second, and some at once.
pub struct Allowance {
    left: f64,
    as_of_us: u64,
}

impl Allowance {
    /// All of `most` is there at first.
    pub fn new(most: f64, now_us: u64) -> Self {
        Self {
            left: most,
            as_of_us: now_us,
        }
    }

    fn take(&mut self, per_s: f64, most: f64, now_us: u64) -> bool {
        self.take_many(1.0, per_s, most, now_us)
    }

    /// Whether `many` may go now, of `per_s` a second and `most` at once.
    pub fn take_many(&mut self, many: f64, per_s: f64, most: f64, now_us: u64) -> bool {
        let since = now_us.saturating_sub(self.as_of_us) as f64 / 1e6;
        self.as_of_us = now_us;
        self.left = (self.left + since * per_s).min(most);
        let may = self.left >= many;
        if may {
            self.left -= many;
        }
        may
    }
}

struct Pending {
    hello: Vec<u8>,
    challenge: Vec<u8>,
    state: ServerHandshake,
    since_us: u64,
}

/// A client that proved it knows the password.
pub(super) struct Entrant {
    pub established: Established,
    /// The host's own proof, for the client.
    pub proof: Vec<u8>,
}

/// Shows that who is asking is at the address they ask from, without keeping
/// anything: a MAC of the address and the message, which only this end can
/// make.
pub struct Cookies(hmac::Key);

impl Cookies {
    /// Cookies under a secret of their own.
    pub fn new() -> Result<Self, SecureError> {
        hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new())
            .map(Self)
            .map_err(|_| SecureError::Entropy)
    }

    /// The cookie for `message` from there.
    pub fn make(&self, message: &[u8], from: SocketAddr, now_us: u64) -> [u8; COOKIE] {
        self.of(message, from, now_us / COOKIE_US)
    }

    fn of(&self, message: &[u8], from: SocketAddr, span: u64) -> [u8; COOKIE] {
        let mut mac = hmac::Context::with_key(&self.0);
        mac.update(&span.to_be_bytes());
        match from.ip() {
            IpAddr::V4(ip) => mac.update(&ip.octets()),
            IpAddr::V6(ip) => mac.update(&ip.octets()),
        }
        mac.update(&from.port().to_be_bytes());
        mac.update(message);
        let mut cookie = [0; COOKIE];
        cookie.copy_from_slice(&mac.sign().as_ref()[..COOKIE]);
        cookie
    }

    /// Whether `cookie` is one of ours, for this message from there. A guess
    /// is one in 2^128, so how long the comparison takes says nothing of use.
    pub fn holds(&self, cookie: &[u8], message: &[u8], from: SocketAddr, now_us: u64) -> bool {
        let span = now_us / COOKIE_US;
        let is_of = |span| self.of(message, from, span) == *cookie;
        is_of(span) || is_of(span.wrapping_sub(1))
    }
}

pub(super) struct Door {
    roster: Roster,
    cookies: Cookies,
    pending: HashMap<SocketAddr, Pending>,
    admission: Admission,
    /// What a question is answered with; empty: it is not.
    status: Vec<u8>,
    questions: Admission,
}

/// How many handshakes may begin, from one address and in all.
pub struct Admission {
    everyone: Allowance,
    addresses: HashMap<IpAddr, Allowance>,
}

/// What one customer of a provider has: an IPv4 address, or an IPv6 /64.
pub fn customer(address: SocketAddr) -> IpAddr {
    match address.ip().to_canonical() {
        IpAddr::V6(ip) => {
            let network = ip.to_bits() >> 64 << 64;
            IpAddr::V6(network.into())
        }
        ip => ip,
    }
}

impl Default for Admission {
    fn default() -> Self {
        Self {
            everyone: Allowance {
                left: FROM_ALL_PER_S,
                as_of_us: 0,
            },
            addresses: HashMap::new(),
        }
    }
}

impl Admission {
    /// Whether one more handshake may begin.
    pub fn admits(&mut self, from: SocketAddr, now_us: u64) -> bool {
        // Players on this machine come from one address, however many.
        let near = [
            Ipv4Addr::LOCALHOST.into(),
            IpAddr::from(Ipv6Addr::LOCALHOST),
        ];
        if !near.contains(&from.ip().to_canonical()) {
            if self.addresses.len() >= MAX_ADDRESSES {
                let rested = |a: &mut Allowance| now_us < a.as_of_us + 1_000_000;
                self.addresses.retain(|_, address| rested(address));
            }
            let known = self.addresses.len() < MAX_ADDRESSES;
            let customer = customer(from);
            if !known && !self.addresses.contains_key(&customer) {
                return false;
            }
            let address = self.addresses.entry(customer).or_insert(Allowance {
                left: FROM_ONE,
                as_of_us: now_us,
            });
            if !address.take(FROM_ONE_PER_S, FROM_ONE, now_us) {
                return false;
            }
        }
        self.everyone.take(FROM_ALL_PER_S, FROM_ALL_PER_S, now_us)
    }
}

impl Door {
    pub fn new(roster: Roster) -> Result<Self, SecureError> {
        Ok(Self {
            roster,
            cookies: Cookies::new()?,
            pending: HashMap::new(),
            admission: Admission::default(),
            status: Vec::new(),
            questions: Admission::default(),
        })
    }

    pub fn set_status(&mut self, status: &[u8]) {
        if status.len() <= MAX_STATUS {
            self.status.clear();
            self.status.extend_from_slice(status);
        }
    }

    /// Someone asks what this host says of itself ([`super::status`]).
    pub fn ask(&mut self, io: &mut dyn Datagrams, message: &[u8], from: SocketAddr, now_us: u64) {
        if message.len() != ASK || self.status.is_empty() || !self.questions.admits(from, now_us) {
            return;
        }
        let answer = [&message[..NONCE], &self.status[..]].concat();
        let _ = io.send_to(&handshake_datagram(7, &answer), from);
    }

    /// Forget who began and did not go on.
    pub fn sweep(&mut self, now_us: u64) {
        self.pending.retain(|_, p| now_us < p.since_us + PENDING_US);
    }

    /// Have room for one more handshake. Who has waited longest had two
    /// seconds at least to go on.
    fn make_room(&mut self) {
        if self.pending.len() >= MAX_PENDING {
            let since = |(_, pending): &(&SocketAddr, &Pending)| pending.since_us;
            if let Some(oldest) = self.pending.iter().min_by_key(since).map(|(from, _)| *from) {
                self.pending.remove(&oldest);
            }
        }
    }

    /// A client says hello.
    pub fn hello(&mut self, io: &mut dyn Datagrams, message: &[u8], from: SocketAddr, now_us: u64) {
        let length = ServerHandshake::HELLO;
        if message.len() != length && message.len() != length + COOKIE {
            return;
        }
        let (hello, cookie) = message.split_at(length);
        if let Some(known) = self.pending.get(&from).filter(|p| p.hello == hello) {
            let _ = io.send_to(&handshake_datagram(2, &known.challenge), from);
            return;
        }
        if cookie.is_empty() {
            let cookie = self.cookies.make(hello, from, now_us);
            let _ = io.send_to(&handshake_datagram(5, &cookie), from);
            return;
        }
        if !self.cookies.holds(cookie, hello, from, now_us) || !self.admission.admits(from, now_us)
        {
            return;
        }
        if let Ok((state, challenge)) = ServerHandshake::on_client_hello(hello, &self.roster) {
            let _ = io.send_to(&handshake_datagram(2, &challenge), from);
            self.make_room();
            self.pending.insert(
                from,
                Pending {
                    hello: hello.to_vec(),
                    challenge,
                    state,
                    since_us: now_us,
                },
            );
        }
    }

    /// Whether a client there is on its way in.
    pub fn expects(&self, from: SocketAddr) -> bool {
        self.pending.contains_key(&from)
    }

    /// A client's proof. `None`: it is wrong, and the client starts over.
    pub fn prove(&mut self, message: &[u8], from: SocketAddr) -> Option<Entrant> {
        let pending = self.pending.remove(&from)?;
        let (proof, established) = pending.state.on_client_proof(message, &self.roster).ok()?;
        Some(Entrant { established, proof })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secure::{ClientHandshake, Secret};
    use crate::udp::tests::{addr, shim_pair, Shim};

    const LATER: u64 = 1_000_000_000;

    fn answers(io: &mut Shim) -> Vec<Vec<u8>> {
        let mut buffer = [0; 256];
        let read = || {
            io.recv_from(&mut buffer)
                .map(|(n, _)| buffer[4..n].to_vec())
        };
        std::iter::from_fn({
            let mut read = read;
            move || read().ok()
        })
        .collect()
    }

    fn hello() -> Vec<u8> {
        ClientHandshake::start(Secret::parse("x"))
            .expect("entropy")
            .1
    }

    #[test]
    fn a_hello_is_kept_only_with_its_own_cookie() {
        let (mut near, mut far, _) = shim_pair(0, 0, 0);
        let mut door = Door::new(Roster::new(Some("x"))).expect("entropy");
        let (here, there) = (addr("1.2.3.4:5"), addr("1.2.3.4:6"));
        let message = hello();
        door.hello(&mut near, &message, here, LATER);
        assert!(door.pending.is_empty() && door.admission.addresses.is_empty());
        let answer = answers(&mut far).remove(0);
        assert_eq!((answer[0], answer.len()), (5, 1 + COOKIE));
        assert!(answer.len() < message.len(), "it makes nothing larger");

        let cookie = &answer[1..];
        let with = |hello: &[u8]| [hello, cookie].concat();
        door.hello(&mut near, &with(&message), there, LATER);
        door.hello(&mut near, &with(&hello()), here, LATER);
        door.hello(&mut near, &with(&message), here, LATER + 2 * COOKIE_US);
        door.hello(
            &mut near,
            &[&message[..], &[0; COOKIE]].concat(),
            here,
            LATER,
        );
        assert!(door.pending.is_empty() && door.admission.addresses.is_empty());
        assert!(answers(&mut far).is_empty());

        door.hello(&mut near, &with(&message), here, LATER + COOKIE_US);
        assert!(door.expects(here));
        assert_eq!(answers(&mut far)[0][0], 2);
        door.sweep(LATER + COOKIE_US + PENDING_US);
        assert!(!door.expects(here));
    }

    #[test]
    fn one_address_does_not_begin_too_often() {
        let (mut near, mut far, _) = shim_pair(0, 0, 0);
        let mut door = Door::new(Roster::new(Some("x"))).expect("entropy");
        let mut begin = |ip: &str, port: u16, now| {
            let from = SocketAddr::new(ip.parse().expect("an address"), port);
            let message = hello();
            let cookie = door.cookies.make(&message, from, now);
            let message = [&message[..], &cookie].concat();
            door.hello(&mut near, &message, from, now);
            door.expects(from)
        };
        let count = |begun: Vec<bool>| begun.into_iter().filter(|begun| *begun).count();
        let mut many = |ip: &str, from: u16, now| {
            count(
                (from..from + 100)
                    .map(|port| begin(ip, port, now))
                    .collect(),
            )
        };
        assert_eq!(many("5.5.5.5", 1000, LATER), FROM_ONE as usize);
        assert_eq!(many("5.5.5.5", 2000, LATER + 1_000_000), 5);
        assert_eq!(many("5.5.5.6", 1000, LATER + 1_000_000), FROM_ONE as usize);
        // Every address of an IPv6 network is one customer's.
        assert_eq!(many("2001:db8::1", 1000, LATER), FROM_ONE as usize);
        assert_eq!(many("2001:db8::2", 1000, LATER), 0);
        // Players on this machine are not held back.
        assert_eq!(many("127.0.0.1", 1000, LATER), 100);
        assert!(!answers(&mut far).is_empty());
    }
}
