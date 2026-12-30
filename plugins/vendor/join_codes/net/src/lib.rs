//! Joining by a code, when neither end has an address the other can call.
//!
//! ```text
//! host   ── open ──▶ relay            and hears its code
//! player ── join, code ──▶ relay      each hears where the other is
//! player ◀──────── relay ────────▶ host     at once, whatever the routers
//! player ◀─────────────────────────▶ host   once a probe has gone both ways
//! ```
//!
//! A home's router lets in only what answers something that went out. The
//! relay ([`Switchboard`]) is a server on the internet that both ends call. It
//! passes their datagrams on, and tells each where the other is, so that both
//! can knock at the other's router at the same time. When that works the relay
//! is out of the way; when it does not, or stops working, the relay goes on
//! carrying the session.
//!
//! Each end's part is a [`Line`]: a [`Datagrams`](pulsar_net::udp::Datagrams) around
//! its socket. A [`Host`](pulsar_net::game::Host) or [`Client`](pulsar_net::game::Client)
//! is not aware of it. To a host, a player has the address that the relay sees
//! them at, however their datagrams travel; a player calls the host
//! [`HOST`]. So a connection does not notice when its way changes. Players who
//! know a host's address use the same socket as ever.
//!
//! What passes is sealed by the two ends. A relay sees who plays with whom and
//! how much they send. Only a session with a password that nobody guesses is
//! also safe from a relay that lies ([`secure`](pulsar_net::secure)): without one,
//! it may take the host's part.
//!
//! Every message is `PRL1 | kind (1) | body`; [`Message`] lists them.

mod line;
mod switchboard;
#[cfg(test)]
mod tests;
mod way;

use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};

use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};

use pulsar_net::secure::SecureError;

pub use line::{Line, Look, State};
pub use switchboard::{Limits, Load, Switchboard};

/// The UDP port of a relay whose address names none.
pub const PORT: u16 = 7000;
/// What a player calls the host it joins by a code. Nothing is sent there.
pub const HOST: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 1);

const MAGIC: &[u8; 4] = b"PRL1";

/// What a player types to join a game: eight letters and digits, `7KQ2-M9XD`.
///
/// It is made from a secret that only the host has, so a host keeps its code
/// when the relay starts anew, and nobody else can ask for it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Code([u8; 5]);

/// No I, L, O or U: they look like others, or make words.
const LETTERS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

impl Code {
    const LENGTH: usize = 8;

    /// Read what a player typed: in either case, with or without the dash, and
    /// with the letters that look like digits. `None`: it is no code. An
    /// address with a port never is one.
    pub fn parse(text: &str) -> Option<Self> {
        let mut bits = 0_u64;
        let mut length = 0;
        for letter in text.trim().chars() {
            let letter = match letter.to_ascii_uppercase() {
                '-' | ' ' => continue,
                'O' => '0',
                'I' | 'L' => '1',
                letter => letter,
            };
            let value = LETTERS.iter().position(|l| char::from(*l) == letter)?;
            length += 1;
            if length > Self::LENGTH {
                return None;
            }
            bits = bits << 5 | value as u64;
        }
        let [_, _, _, code @ ..] = bits.to_be_bytes();
        (length == Self::LENGTH).then_some(Self(code))
    }

    fn of(key: &Secret) -> Self {
        let mut hash = digest::Context::new(&digest::SHA256);
        hash.update(b"pulsar join code");
        hash.update(key);
        let mut code = [0; 5];
        code.copy_from_slice(&hash.finish().as_ref()[..5]);
        Self(code)
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e] = self.0;
        let bits = u64::from_be_bytes([0, 0, 0, a, b, c, d, e]);
        for place in (0..Self::LENGTH).rev() {
            let letter = LETTERS[(bits >> (5 * place) & 31) as usize];
            write!(f, "{}", char::from(letter))?;
            if place == Self::LENGTH / 2 {
                f.write_str("-")?;
            }
        }
        Ok(())
    }
}

impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

type Secret = [u8; 16];

fn random<const N: usize>() -> Result<[u8; N], SecureError> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| SecureError::Entropy)?;
    Ok(bytes)
}

/// Where a relay is, and where this machine is to its own network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Whereabouts {
    /// The relay.
    pub relay: SocketAddr,
    /// This end's socket as others in the same home reach it.
    pub near: Option<SocketAddr>,
}

/// Why a relay's address leads nowhere.
#[derive(Debug)]
pub enum LocateError {
    /// No machine has this name.
    NotFound(String, io::Error),
    /// It has one, of a kind that the socket cannot call (IPv4 or IPv6).
    OtherKind(String),
}

impl fmt::Display for LocateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(relay, error) => {
                write!(f, "The relay `{relay}` was not found: {error}")
            }
            Self::OtherKind(relay) => {
                write!(f, "The relay `{relay}` has no address this game can use")
            }
        }
    }
}

impl std::error::Error for LocateError {}

/// Find the relay at `address` (`host` or `host:port`) for a socket bound to
/// `bound`. Asks the system's name service, which may take seconds.
pub fn locate(address: &str, bound: SocketAddr) -> Result<Whereabouts, LocateError> {
    let named = format!("{address}:{PORT}");
    let found = address
        .to_socket_addrs()
        .or_else(|_| named.to_socket_addrs())
        .map_err(|error| LocateError::NotFound(address.to_owned(), error))?;
    let relay = found
        .into_iter()
        .find(|relay| relay.is_ipv4() == bound.is_ipv4())
        .ok_or_else(|| LocateError::OtherKind(address.to_owned()))?;
    Ok(Whereabouts {
        relay,
        near: near(relay, bound.port()),
    })
}

/// The address of this machine that a call to `relay` goes out from. Nothing is
/// sent to find it.
fn near(relay: SocketAddr, port: u16) -> Option<SocketAddr> {
    let any: IpAddr = if relay.is_ipv4() {
        Ipv4Addr::UNSPECIFIED.into()
    } else {
        Ipv6Addr::UNSPECIFIED.into()
    };
    let socket = UdpSocket::bind((any, 0)).ok()?;
    socket.connect(relay).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(SocketAddr::new(ip, port))
}

/// Why a relay does not do what it was asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
    /// No host has this code.
    NoGame,
    /// It has all the hosts or players it takes.
    Full,
    /// Another host has this code: one in a million million.
    Taken,
}

/// What the two ends and the relay tell each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Message<'a> {
    /// Host to relay, now and then: take players for me. The code is the
    /// key's ([`Code::of`]).
    Open {
        key: Secret,
        near: Option<SocketAddr>,
        cookie: &'a [u8],
    },
    /// Player to relay, now and then: connect me to the host with this code.
    Join {
        code: Code,
        token: Secret,
        near: Option<SocketAddr>,
        cookie: &'a [u8],
    },
    /// Relay to either: say that again, with this.
    Cookie(&'a [u8]),
    /// Relay to host: players find you by this code.
    Opened(Code),
    /// Relay to player: the host is there.
    Found {
        host: SocketAddr,
        near: Option<SocketAddr>,
    },
    /// Relay to host: this player is there. `number` is what the relay calls
    /// them.
    Caller {
        number: u32,
        token: Secret,
        player: SocketAddr,
        near: Option<SocketAddr>,
    },
    Refused(Refusal),
    /// A datagram on its way through the relay, player's end.
    Pass(&'a [u8]),
    /// The same, host's end.
    PassOf(u32, &'a [u8]),
    /// Relay to either: I do not know you (any more).
    Unknown,
    /// Host to relay: no more players.
    Close(Secret),
    /// One end to the other, not through the relay: does this arrive?
    Probe {
        token: Secret,
        nonce: u64,
    },
    /// It did.
    Heard {
        token: Secret,
        nonce: u64,
    },
}

fn put_address(out: &mut Vec<u8>, address: Option<SocketAddr>) {
    let Some(address) = address else {
        return out.push(0);
    };
    match address.ip().to_canonical() {
        IpAddr::V4(ip) => {
            out.push(4);
            out.extend(ip.octets());
        }
        IpAddr::V6(ip) => {
            out.push(6);
            out.extend(ip.octets());
        }
    }
    out.extend(address.port().to_be_bytes());
}

/// Reads a message from the front.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (taken, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*taken)
    }

    /// `Some(None)`: there is none, and the message says so.
    fn address(&mut self) -> Option<Option<SocketAddr>> {
        let [kind] = self.take()?;
        let ip: IpAddr = match kind {
            0 => return Some(None),
            4 => self.take::<4>()?.into(),
            6 => self.take::<16>()?.into(),
            _ => return None,
        };
        let port = u16::from_be_bytes(self.take()?);
        Some(Some(SocketAddr::new(ip, port)))
    }
}

impl<'a> Message<'a> {
    fn write(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64);
        out.extend(MAGIC);
        match *self {
            Self::Open { key, near, cookie } => {
                out.push(1);
                out.extend(key);
                put_address(&mut out, near);
                out.extend(cookie);
            }
            Self::Join {
                code,
                token,
                near,
                cookie,
            } => {
                out.push(2);
                out.extend(code.0);
                out.extend(token);
                put_address(&mut out, near);
                out.extend(cookie);
            }
            Self::Cookie(cookie) => {
                out.push(3);
                out.extend(cookie);
            }
            Self::Opened(code) => {
                out.push(4);
                out.extend(code.0);
            }
            Self::Found { host, near } => {
                out.push(5);
                put_address(&mut out, Some(host));
                put_address(&mut out, near);
            }
            Self::Caller {
                number,
                token,
                player,
                near,
            } => {
                out.push(6);
                out.extend(number.to_be_bytes());
                out.extend(token);
                put_address(&mut out, Some(player));
                put_address(&mut out, near);
            }
            Self::Refused(why) => {
                out.push(7);
                out.push(match why {
                    Refusal::NoGame => 0,
                    Refusal::Full => 1,
                    Refusal::Taken => 2,
                });
            }
            Self::Pass(datagram) => {
                out.push(8);
                out.extend(datagram);
            }
            Self::PassOf(number, datagram) => {
                out.push(9);
                out.extend(number.to_be_bytes());
                out.extend(datagram);
            }
            Self::Unknown => out.push(10),
            Self::Close(key) => {
                out.push(11);
                out.extend(key);
            }
            Self::Probe { token, nonce } => {
                out.push(12);
                out.extend(token);
                out.extend(nonce.to_be_bytes());
            }
            Self::Heard { token, nonce } => {
                out.push(13);
                out.extend(token);
                out.extend(nonce.to_be_bytes());
            }
        }
        out
    }

    /// `None`: it is something else.
    fn read(datagram: &'a [u8]) -> Option<Self> {
        let mut body = Reader(datagram.strip_prefix(MAGIC.as_slice())?);
        let [kind] = body.take()?;
        Some(match kind {
            1 => Self::Open {
                key: body.take()?,
                near: body.address()?,
                cookie: body.0,
            },
            2 => Self::Join {
                code: Code(body.take()?),
                token: body.take()?,
                near: body.address()?,
                cookie: body.0,
            },
            3 => Self::Cookie(body.0),
            4 => Self::Opened(Code(body.take()?)),
            5 => Self::Found {
                host: body.address()??,
                near: body.address()?,
            },
            6 => Self::Caller {
                number: u32::from_be_bytes(body.take()?),
                token: body.take()?,
                player: body.address()??,
                near: body.address()?,
            },
            7 => Self::Refused(match body.take()? {
                [0] => Refusal::NoGame,
                [1] => Refusal::Full,
                [2] => Refusal::Taken,
                _ => return None,
            }),
            8 => Self::Pass(body.0),
            9 => Self::PassOf(u32::from_be_bytes(body.take()?), body.0),
            10 => Self::Unknown,
            11 => Self::Close(body.take()?),
            12 => Self::Probe {
                token: body.take()?,
                nonce: u64::from_be_bytes(body.take()?),
            },
            13 => Self::Heard {
                token: body.take()?,
                nonce: u64::from_be_bytes(body.take()?),
            },
            _ => return None,
        })
    }
}
