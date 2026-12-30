//! The unreliable-sequenced lane for pose and state frames on a direct
//! connection: authenticated datagrams that are never retransmitted, never
//! delivered late and never delivered twice, with automatic fallback to the
//! TCP lossy lane when UDP does not get through.
//!
//! * **Keys**: derived from the TCP handshake (`secure.rs`), one per
//!   direction, so a datagram authenticates under the same secret and the same
//!   session as the connection. The public session id in the header only routes
//!   a datagram to its connection.
//! * **Datagram**: `sid (8) | seq (8, big endian) | ChaCha20-Poly1305(kind | payload)`;
//!   the nonce is the sequence number, the header is associated data. At most
//!   [`MAX_DATAGRAM`] bytes (under a 1280-byte IPv6 minimum MTU less IP and UDP
//!   headers), so a datagram is never fragmented.
//! * **Sequencing**: a datagram is accepted only if its sequence number is
//!   greater than the highest accepted so far (checked before decrypting).
//!   That drops late, reordered and replayed datagrams, which is what a pose
//!   stream wants: an older sample is worthless after a newer one arrived. A
//!   lane made with [`UdpLane::with_late`] takes late ones too, each once.
//! * **Fallback**: the lane is *up* while an authenticated datagram arrived
//!   within [`LIVE`]. The client probes at start (every [`PROBE_EVERY`] for
//!   `probe_timeout`), keeps the lane alive with a probe each [`KEEPALIVE`],
//!   and after giving up probes every [`RETRY`] so a path that comes back is
//!   found. While the lane is not up, [`ClientUdp::send`] and the host report
//!   "not sent" and the caller uses the TCP lossy lane.
//!
//! NAT and firewall behaviour (hole punching, port remapping, blocked UDP)
//! cannot be verified from a development machine: the loopback tests use an
//! in-memory shim that drops, duplicates and reorders. A NAT that remaps the
//! client's port is followed (the host answers to the last address an
//! authenticated, newer datagram came from); one that blocks UDP shows as the
//! probe timeout and the TCP fallback.

use crate::clock::Instant;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::time::Duration;

use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305};

use super::secure::UdpKeys;

/// Largest datagram, header and tag included.
pub const MAX_DATAGRAM: usize = 1200;
/// Bytes of the IP and UDP headers.
pub const HEADERS: usize = 28;
const HEADER: usize = 16;
const TAG: usize = 16;
/// Largest payload one datagram carries; bigger frames take the TCP lane.
pub const MAX_PAYLOAD: usize = MAX_DATAGRAM - HEADER - 1 - TAG;
/// The lane is up while something authentic arrived this recently.
pub const LIVE: Duration = Duration::from_secs(3);
/// Probe spacing while looking for the path.
pub const PROBE_EVERY: Duration = Duration::from_millis(250);
/// Probe spacing while up.
pub const KEEPALIVE: Duration = Duration::from_secs(1);
/// Probe spacing after giving up.
pub const RETRY: Duration = Duration::from_secs(5);
/// Datagrams read per poll (bounds the work of a flood; the socket drops the rest).
const MAX_READS: usize = 128;

const PROBE: u8 = 0;
const ACK: u8 = 1;
const DATA: u8 = 2;

/// A datagram socket, non-blocking (a real socket, or a test shim).
pub trait Datagrams: Send {
    /// Send one datagram to `to`.
    fn send_to(&mut self, buf: &[u8], to: SocketAddr) -> io::Result<usize>;
    /// `WouldBlock` when nothing is waiting.
    fn recv_from(&mut self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)>;
    /// Another handle that sends from the same place, for another thread to
    /// use at the same time. `None` when there can only be this one.
    fn another(&self) -> Option<Box<dyn Datagrams>> {
        None
    }
    /// Bytes a datagram may have to go in one piece. One of [`MAX_DATAGRAM`]
    /// always goes.
    fn room(&self) -> usize {
        MAX_DATAGRAM
    }
    /// Bytes that come around each datagram on the way, those of IP and UDP
    /// among them.
    fn headers(&self) -> usize {
        HEADERS
    }
}

impl Datagrams for Box<dyn Datagrams> {
    fn send_to(&mut self, buf: &[u8], to: SocketAddr) -> io::Result<usize> {
        (**self).send_to(buf, to)
    }
    fn recv_from(&mut self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        (**self).recv_from(buf)
    }
    fn another(&self) -> Option<Box<dyn Datagrams>> {
        (**self).another()
    }
    fn room(&self) -> usize {
        (**self).room()
    }
    fn headers(&self) -> usize {
        (**self).headers()
    }
}

impl Datagrams for UdpSocket {
    fn send_to(&mut self, buf: &[u8], to: SocketAddr) -> io::Result<usize> {
        UdpSocket::send_to(self, buf, to)
    }
    fn recv_from(&mut self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        UdpSocket::recv_from(self, buf)
    }
    fn another(&self) -> Option<Box<dyn Datagrams>> {
        Some(Box::new(self.try_clone().ok()?))
    }
}

/// Why a datagram was not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Too short, too long, or addressed to another session.
    Shape,
    /// Not newer than one already accepted (late, reordered or replayed).
    Late,
    /// Failed authentication (edited, or sealed under another key).
    Auth,
    /// Authentic but of a kind this lane does not know.
    Kind,
}

/// What an accepted datagram was.
#[derive(Debug, PartialEq, Eq)]
pub enum Opened {
    /// The sender is looking for the path, or keeping it alive.
    Probe,
    /// Answer to a probe.
    Ack,
    /// A payload.
    Data(Vec<u8>),
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
/// Counters of one lane.
pub struct UdpStats {
    /// Datagrams sealed.
    pub sent: u64,
    /// Datagrams accepted.
    pub received: u64,
    /// Datagrams refused as late or replayed.
    pub late: u64,
    /// Datagrams refused for any other reason.
    pub rejected: u64,
    /// Frames the caller had to send over TCP because the lane was down or the frame too big.
    pub fell_back: u64,
}

/// How far behind the newest a late datagram may be.
const LATE: u64 = 1024;

/// Which sequence numbers were accepted.
struct Seen {
    high: u64,
    /// Those of the last [`LATE`], by the low bits of their number; `None`:
    /// only newer ones than the highest are accepted.
    late: Option<Box<[u64; LATE as usize / 64]>>,
}

impl Seen {
    fn place(seq: u64) -> (usize, u64) {
        ((seq % LATE / 64) as usize, 1 << (seq % 64))
    }

    fn refuses(&self, seq: u64) -> bool {
        if seq > self.high {
            return false;
        }
        let (word, bit) = Self::place(seq);
        let late = self.late.as_ref().filter(|_| self.high - seq < LATE);
        seq == 0 || late.is_none_or(|late| late[word] & bit != 0)
    }

    fn accept(&mut self, seq: u64) {
        if let Some(late) = &mut self.late {
            for passed in (self.high + 1..=seq).take(LATE as usize) {
                let (word, bit) = Self::place(passed);
                late[word] &= !bit;
            }
            let (word, bit) = Self::place(seq);
            late[word] |= bit;
        }
        self.high = self.high.max(seq);
    }
}

/// One connection's keys, counters and liveness.
pub struct UdpLane {
    sid: [u8; 8],
    send: LessSafeKey,
    recv: LessSafeKey,
    send_seq: u64,
    seen: Seen,
    /// Where the last accepted datagram came from.
    pub peer: Option<SocketAddr>,
    heard: Option<Instant>,
    /// What the lane counted.
    pub stats: UdpStats,
}

fn key(k: &[u8; 32]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, k).expect("32-byte key"))
}

fn nonce(seq: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&seq.to_be_bytes());
    Nonce::assume_unique_for_key(n)
}

impl UdpLane {
    /// A lane with strict newest-only replay protection.
    pub fn new(keys: &UdpKeys) -> UdpLane {
        UdpLane {
            sid: keys.sid,
            send: key(&keys.send),
            recv: key(&keys.recv),
            send_seq: 0,
            seen: Seen {
                high: 0,
                late: None,
            },
            peer: None,
            heard: None,
            stats: UdpStats::default(),
        }
    }

    /// A lane that takes a datagram that was overtaken, once.
    pub fn with_late(keys: &UdpKeys) -> UdpLane {
        let mut lane = UdpLane::new(keys);
        lane.seen.late = Some(Box::default());
        lane
    }

    /// Bytes a sealed datagram has more than what it carries.
    pub const fn overhead() -> usize {
        HEADER + TAG
    }

    /// The public session id.
    pub fn sid(&self) -> [u8; 8] {
        self.sid
    }

    /// The session id of a datagram (routing only; nothing is trusted yet).
    pub fn sid_of(dg: &[u8]) -> Option<[u8; 8]> {
        dg.get(..8).and_then(|s| s.try_into().ok())
    }

    /// Whether an authentic datagram arrived within [`LIVE`].
    pub fn up(&self, now: Instant) -> bool {
        self.heard
            .is_some_and(|h| now.saturating_duration_since(h) < LIVE)
    }

    fn seal(&mut self, kind: u8, payload: &[u8]) -> Option<Vec<u8>> {
        let mut dg = Vec::new();
        self.seal_parts(&[&[kind], payload], &mut dg)?;
        Some(dg)
    }

    /// Make `dg` the datagram that carries `parts`, one after the other. Its
    /// sequence number, or `None` when they do not fit one: [`MAX_PAYLOAD`]
    /// and one byte.
    pub fn seal_parts(&mut self, parts: &[&[u8]], dg: &mut Vec<u8>) -> Option<u64> {
        let length: usize = parts.iter().map(|part| part.len()).sum();
        if length > MAX_PAYLOAD + 1 || self.send_seq == u64::MAX {
            return None;
        }
        self.send_seq += 1;
        dg.clear();
        dg.reserve(HEADER + length + TAG);
        dg.extend_from_slice(&self.sid);
        dg.extend_from_slice(&self.send_seq.to_be_bytes());
        for part in parts {
            dg.extend_from_slice(part);
        }
        let (header, body) = dg.split_at_mut(HEADER);
        let tag = self
            .send
            .seal_in_place_separate_tag(nonce(self.send_seq), Aad::from(header), body)
            .ok()?;
        dg.extend_from_slice(tag.as_ref());
        self.stats.sent += 1;
        Some(self.send_seq)
    }

    /// Seal a probe.
    pub fn seal_probe(&mut self) -> Option<Vec<u8>> {
        self.seal(PROBE, &[])
    }
    /// Seal the answer to a probe.
    pub fn seal_ack(&mut self) -> Option<Vec<u8>> {
        self.seal(ACK, &[])
    }
    /// `None` if the payload does not fit one datagram.
    pub fn seal_data(&mut self, payload: &[u8]) -> Option<Vec<u8>> {
        self.seal(DATA, payload)
    }

    /// Check and open one received datagram. Never panics on any input.
    pub fn open(&mut self, dg: &[u8], from: SocketAddr, now: Instant) -> Result<Opened, Refused> {
        let mut dg = dg.to_vec();
        let (_, plain) = self.unseal(&mut dg, from, now)?;
        match plain.first() {
            Some(&PROBE) => Ok(Opened::Probe),
            Some(&ACK) => Ok(Opened::Ack),
            Some(&DATA) => Ok(Opened::Data(plain[1..].to_vec())),
            _ => {
                self.stats.received -= 1;
                self.stats.rejected += 1;
                Err(Refused::Kind)
            }
        }
    }

    /// Check and open one received datagram where it is: its sequence number
    /// and what [`Self::seal_parts`] put into it, at least one byte. Never
    /// panics on any input.
    pub fn unseal<'a>(
        &mut self,
        dg: &'a mut [u8],
        from: SocketAddr,
        now: Instant,
    ) -> Result<(u64, &'a [u8]), Refused> {
        let opened = self.unseal_inner(dg, from, now);
        match opened {
            Err(Refused::Late) => self.stats.late += 1,
            Err(_) => self.stats.rejected += 1,
            Ok(_) => self.stats.received += 1,
        }
        opened
    }

    fn unseal_inner<'a>(
        &mut self,
        dg: &'a mut [u8],
        from: SocketAddr,
        now: Instant,
    ) -> Result<(u64, &'a [u8]), Refused> {
        if dg.len() < HEADER + 1 + TAG || dg.len() > MAX_DATAGRAM || dg[..8] != self.sid {
            return Err(Refused::Shape);
        }
        let (header, body) = dg.split_at_mut(HEADER);
        let seq = u64::from_be_bytes(header[8..].try_into().map_err(|_| Refused::Shape)?);
        if self.seen.refuses(seq) {
            return Err(Refused::Late);
        }
        let plain = self
            .recv
            .open_in_place(nonce(seq), Aad::from(header), body)
            .map_err(|_| Refused::Auth)?;
        // Authentic and newer: only now does it move the window, the peer address and the clock.
        if seq > self.seen.high {
            self.peer = Some(from);
        }
        self.seen.accept(seq);
        self.heard = Some(now);
        Ok((seq, plain))
    }

    /// Count a frame sent over TCP instead.
    pub fn note_fallback(&mut self) {
        self.stats.fell_back += 1;
    }
}

/// The client's end: a socket, the lane and the probing clock.
pub struct ClientUdp {
    io: Box<dyn Datagrams>,
    dest: SocketAddr,
    /// The keys, counters and liveness.
    pub lane: UdpLane,
    started: Instant,
    probe_timeout: Duration,
    last_probe: Option<Instant>,
}

impl ClientUdp {
    /// A client lane that starts probing `dest`.
    pub fn new(
        io: Box<dyn Datagrams>,
        dest: SocketAddr,
        keys: &UdpKeys,
        now: Instant,
        probe_timeout: Duration,
    ) -> ClientUdp {
        ClientUdp {
            io,
            dest,
            lane: UdpLane::new(keys),
            started: now,
            probe_timeout,
            last_probe: None,
        }
    }

    /// Whether the lane currently carries traffic.
    pub fn is_up(&self, now: Instant) -> bool {
        self.lane.up(now)
    }

    /// True once the initial probing ran out without an answer.
    pub fn gave_up(&self, now: Instant) -> bool {
        !self.lane.up(now) && now.saturating_duration_since(self.started) >= self.probe_timeout
    }

    /// Read what arrived (data frames go to `inbox`) and send due probes.
    pub fn poll(&mut self, now: Instant, inbox: &mut Vec<Vec<u8>>) {
        let mut buf = [0u8; MAX_DATAGRAM + 1];
        for _ in 0..MAX_READS {
            match self.io.recv_from(&mut buf) {
                Ok((n, from)) => {
                    // Only the host's address answers; anything else is noise.
                    if from != self.dest {
                        self.lane.stats.rejected += 1;
                        continue;
                    }
                    if let Ok(Opened::Data(d)) = self.lane.open(&buf[..n.min(buf.len())], from, now)
                    {
                        inbox.push(d);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        let gap = if self.lane.up(now) {
            KEEPALIVE
        } else if now.saturating_duration_since(self.started) < self.probe_timeout {
            PROBE_EVERY
        } else {
            RETRY
        };
        if self
            .last_probe
            .is_none_or(|t| now.saturating_duration_since(t) >= gap)
        {
            self.last_probe = Some(now);
            if let Some(p) = self.lane.seal_probe() {
                let _ = self.io.send_to(&p, self.dest);
            }
        }
    }

    /// Send a lossy frame on UDP. False means "use the TCP lossy lane": the
    /// lane is down, or the frame does not fit one datagram.
    pub fn send(&mut self, payload: &[u8], now: Instant) -> bool {
        if !self.lane.up(now) {
            self.lane.note_fallback();
            return false;
        }
        match self.lane.seal_data(payload) {
            Some(dg) if self.io.send_to(&dg, self.dest).is_ok() => true,
            _ => {
                self.lane.note_fallback();
                false
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
