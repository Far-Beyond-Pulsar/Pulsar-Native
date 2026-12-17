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
//!   stream wants: an older sample is worthless after a newer one arrived.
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

use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305};

use super::secure::UdpKeys;

/// Largest datagram, header and tag included.
pub const MAX_DATAGRAM: usize = 1200;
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
    fn send_to(&mut self, buf: &[u8], to: SocketAddr) -> io::Result<usize>;
    /// `WouldBlock` when nothing is waiting.
    fn recv_from(&mut self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)>;
}

impl Datagrams for UdpSocket {
    fn send_to(&mut self, buf: &[u8], to: SocketAddr) -> io::Result<usize> {
        UdpSocket::send_to(self, buf, to)
    }
    fn recv_from(&mut self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        UdpSocket::recv_from(self, buf)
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
    Probe,
    Ack,
    Data(Vec<u8>),
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct UdpStats {
    pub sent: u64,
    pub received: u64,
    pub late: u64,
    pub rejected: u64,
    /// Frames the caller had to send over TCP because the lane was down or the frame too big.
    pub fell_back: u64,
}

/// One connection's keys, counters and liveness.
pub struct UdpLane {
    sid: [u8; 8],
    send: LessSafeKey,
    recv: LessSafeKey,
    send_seq: u64,
    high: u64,
    /// Where the last accepted datagram came from.
    pub peer: Option<SocketAddr>,
    heard: Option<Instant>,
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
    pub fn new(keys: &UdpKeys) -> UdpLane {
        UdpLane { sid: keys.sid, send: key(&keys.send), recv: key(&keys.recv), send_seq: 0, high: 0, peer: None, heard: None, stats: UdpStats::default() }
    }

    pub fn sid(&self) -> [u8; 8] {
        self.sid
    }

    /// The session id of a datagram (routing only; nothing is trusted yet).
    pub fn sid_of(dg: &[u8]) -> Option<[u8; 8]> {
        dg.get(..8).and_then(|s| s.try_into().ok())
    }

    pub fn up(&self, now: Instant) -> bool {
        self.heard.is_some_and(|h| now.saturating_duration_since(h) < LIVE)
    }

    fn seal(&mut self, kind: u8, payload: &[u8]) -> Option<Vec<u8>> {
        if payload.len() > MAX_PAYLOAD || self.send_seq == u64::MAX {
            return None;
        }
        self.send_seq += 1;
        let mut dg = Vec::with_capacity(HEADER + 1 + payload.len() + TAG);
        dg.extend_from_slice(&self.sid);
        dg.extend_from_slice(&self.send_seq.to_be_bytes());
        let aad = <[u8; HEADER]>::try_from(&dg[..]).expect("header");
        let mut body = Vec::with_capacity(1 + payload.len() + TAG);
        body.push(kind);
        body.extend_from_slice(payload);
        self.send.seal_in_place_append_tag(nonce(self.send_seq), Aad::from(aad), &mut body).ok()?;
        dg.extend_from_slice(&body);
        self.stats.sent += 1;
        Some(dg)
    }

    pub fn seal_probe(&mut self) -> Option<Vec<u8>> {
        self.seal(PROBE, &[])
    }
    pub fn seal_ack(&mut self) -> Option<Vec<u8>> {
        self.seal(ACK, &[])
    }
    /// `None` if the payload does not fit one datagram.
    pub fn seal_data(&mut self, payload: &[u8]) -> Option<Vec<u8>> {
        self.seal(DATA, payload)
    }

    /// Check and open one received datagram. Never panics on any input.
    pub fn open(&mut self, dg: &[u8], from: SocketAddr, now: Instant) -> Result<Opened, Refused> {
        let r = self.open_inner(dg, from, now);
        match r {
            Err(Refused::Late) => self.stats.late += 1,
            Err(_) => self.stats.rejected += 1,
            Ok(_) => self.stats.received += 1,
        }
        r
    }

    fn open_inner(&mut self, dg: &[u8], from: SocketAddr, now: Instant) -> Result<Opened, Refused> {
        if dg.len() < HEADER + 1 + TAG || dg.len() > MAX_DATAGRAM || dg[..8] != self.sid {
            return Err(Refused::Shape);
        }
        let seq = u64::from_be_bytes(dg[8..16].try_into().map_err(|_| Refused::Shape)?);
        if seq <= self.high {
            return Err(Refused::Late);
        }
        let aad = <[u8; HEADER]>::try_from(&dg[..HEADER]).map_err(|_| Refused::Shape)?;
        let mut body = dg[HEADER..].to_vec();
        let plain = self.recv.open_in_place(nonce(seq), Aad::from(aad), &mut body).map_err(|_| Refused::Auth)?;
        // Authentic and newer: only now does it move the window, the peer address and the clock.
        self.high = seq;
        self.peer = Some(from);
        self.heard = Some(now);
        match plain.first() {
            Some(&PROBE) => Ok(Opened::Probe),
            Some(&ACK) => Ok(Opened::Ack),
            Some(&DATA) => Ok(Opened::Data(plain[1..].to_vec())),
            _ => Err(Refused::Kind),
        }
    }

    pub fn note_fallback(&mut self) {
        self.stats.fell_back += 1;
    }
}

/// The client's end: a socket, the lane and the probing clock.
pub struct ClientUdp {
    io: Box<dyn Datagrams>,
    dest: SocketAddr,
    pub lane: UdpLane,
    started: Instant,
    probe_timeout: Duration,
    last_probe: Option<Instant>,
}

impl ClientUdp {
    pub fn new(io: Box<dyn Datagrams>, dest: SocketAddr, keys: &UdpKeys, now: Instant, probe_timeout: Duration) -> ClientUdp {
        ClientUdp { io, dest, lane: UdpLane::new(keys), started: now, probe_timeout, last_probe: None }
    }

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
                    if let Ok(Opened::Data(d)) = self.lane.open(&buf[..n.min(buf.len())], from, now) {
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
        if self.last_probe.is_none_or(|t| now.saturating_duration_since(t) >= gap) {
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
pub(crate) mod tests {
    use super::*;
    use super::super::secure::tests_support::keys_pair;
    use parking_lot::Mutex;
    use std::collections::VecDeque;
    use std::sync::Arc;

    pub(crate) const A: &str = "10.0.0.1:5000";
    pub(crate) const B: &str = "10.0.0.2:6000";

    pub(crate) fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    /// A deterministic generator.
    pub(crate) struct Rng(pub u64);
    impl Rng {
        pub fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        pub fn pct(&mut self, p: u64) -> bool {
            self.next() % 100 < p
        }
    }

    type Q = Arc<Mutex<VecDeque<Vec<u8>>>>;

    /// One end of an in-memory datagram path that drops, duplicates and
    /// reorders what it sends, and can be cut entirely.
    pub(crate) struct Shim {
        out: Q,
        inq: Q,
        from: SocketAddr,
        rng: Rng,
        pub drop: u64,
        pub dup: u64,
        pub swap: u64,
        pub cut: Arc<Mutex<bool>>,
        held: Option<Vec<u8>>,
    }

    pub(crate) fn shim_pair(drop: u64, dup: u64, swap: u64) -> (Shim, Shim, Arc<Mutex<bool>>) {
        let (q1, q2): (Q, Q) = (Default::default(), Default::default());
        let cut = Arc::new(Mutex::new(false));
        let mk = |out: Q, inq: Q, from: &str, seed| Shim { out, inq, from: addr(from), rng: Rng(seed), drop, dup, swap, cut: cut.clone(), held: None };
        (mk(q1.clone(), q2.clone(), A, 11), mk(q2, q1, B, 29), cut)
    }

    impl Datagrams for Shim {
        fn send_to(&mut self, buf: &[u8], _to: SocketAddr) -> io::Result<usize> {
            if *self.cut.lock() || self.rng.pct(self.drop) {
                return Ok(buf.len());
            }
            let mut out = self.out.lock();
            if self.rng.pct(self.swap) {
                // Hold this one back until the next send: it arrives after it.
                if let Some(h) = self.held.replace(buf.to_vec()) {
                    out.push_back(h);
                }
                return Ok(buf.len());
            }
            out.push_back(buf.to_vec());
            if let Some(h) = self.held.take() {
                out.push_back(h);
            }
            if self.rng.pct(self.dup) {
                out.push_back(buf.to_vec());
            }
            Ok(buf.len())
        }
        fn recv_from(&mut self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
            match self.inq.lock().pop_front() {
                Some(d) => {
                    let n = d.len().min(buf.len());
                    buf[..n].copy_from_slice(&d[..n]);
                    // The peer's address, as the receiver sees it.
                    Ok((n, if self.from == addr(A) { addr(B) } else { addr(A) }))
                }
                None => Err(io::ErrorKind::WouldBlock.into()),
            }
        }
    }

    /// The host's end for the tests: a lane that answers probes.
    struct HostEnd {
        io: Shim,
        lane: UdpLane,
        got: Vec<Vec<u8>>,
    }
    impl HostEnd {
        fn poll(&mut self, now: Instant) {
            let mut buf = [0u8; MAX_DATAGRAM + 1];
            while let Ok((n, from)) = self.io.recv_from(&mut buf) {
                match self.lane.open(&buf[..n], from, now) {
                    Ok(Opened::Probe) => {
                        let a = self.lane.seal_ack().unwrap();
                        let _ = self.io.send_to(&a, from);
                    }
                    Ok(Opened::Data(d)) => self.got.push(d),
                    _ => {}
                }
            }
        }
    }

    fn setup(drop: u64, dup: u64, swap: u64, probe: Duration) -> (ClientUdp, HostEnd, Arc<Mutex<bool>>, Instant) {
        let (ck, sk) = keys_pair();
        let (c, s, cut) = shim_pair(drop, dup, swap);
        let now = Instant::now();
        // The client's destination is the host's address (B); the host sees the client as A.
        (ClientUdp::new(Box::new(c), addr(B), &ck, now, probe), HostEnd { io: s, lane: UdpLane::new(&sk), got: Vec::new() }, cut, now)
    }

    #[test]
    fn probe_is_answered_and_data_flows_both_ways() {
        let (mut c, mut h, _, t0) = setup(0, 0, 0, Duration::from_secs(2));
        let mut inbox = Vec::new();
        c.poll(t0, &mut inbox);
        h.poll(t0);
        assert!(!c.is_up(t0));
        c.poll(t0 + Duration::from_millis(5), &mut inbox);
        assert!(c.is_up(t0 + Duration::from_millis(5)), "the ack brings the lane up");
        assert!(c.send(b"pose-1", t0 + Duration::from_millis(6)));
        h.poll(t0 + Duration::from_millis(7));
        assert_eq!(h.got, vec![b"pose-1".to_vec()]);
        // Host to client.
        let dg = h.lane.seal_data(b"pose-2").unwrap();
        h.io.send_to(&dg, addr(A)).unwrap();
        c.poll(t0 + Duration::from_millis(8), &mut inbox);
        assert_eq!(inbox, vec![b"pose-2".to_vec()]);
    }

    #[test]
    fn datagrams_are_mtu_safe_and_oversize_falls_back() {
        let (mut c, mut h, _, t0) = setup(0, 0, 0, Duration::from_secs(2));
        let mut inbox = Vec::new();
        c.poll(t0, &mut inbox);
        h.poll(t0);
        c.poll(t0, &mut inbox);
        assert!(c.send(&vec![7u8; MAX_PAYLOAD], t0));
        assert!(!c.send(&vec![7u8; MAX_PAYLOAD + 1], t0), "one byte over: TCP lane");
        assert_eq!(c.lane.stats.fell_back, 1);
        let dg = h.io.inq.lock().back().cloned().unwrap();
        assert!(dg.len() <= MAX_DATAGRAM);
    }

    #[test]
    fn loss_reorder_and_duplicates_deliver_each_frame_at_most_once_and_in_order() {
        let (mut c, mut h, _, t0) = setup(20, 15, 25, Duration::from_secs(2));
        let mut inbox = Vec::new();
        // Bring the lane up through the lossy path.
        let mut t = t0;
        for _ in 0..200 {
            c.poll(t, &mut inbox);
            h.poll(t);
            if c.is_up(t) {
                break;
            }
            t += Duration::from_millis(50);
        }
        assert!(c.is_up(t), "probes get through a 20% lossy path");
        let sent = 2000u32;
        for i in 0..sent {
            c.send(&i.to_be_bytes(), t);
            if i % 8 == 0 {
                h.poll(t);
            }
        }
        h.poll(t);
        let seen: Vec<u32> = h.got.iter().map(|d| u32::from_be_bytes(d[..4].try_into().unwrap())).collect();
        assert!(!seen.is_empty() && seen.len() < sent as usize, "some were lost: {}", seen.len());
        assert!(seen.windows(2).all(|w| w[0] < w[1]), "strictly increasing: nothing late, nothing twice");
        assert!(h.lane.stats.late > 0, "reordered and duplicated datagrams were dropped as late");
    }

    #[test]
    fn a_blocked_path_falls_back_after_the_probe_timeout_and_recovers() {
        let (mut c, mut h, cut, t0) = setup(0, 0, 0, Duration::from_secs(2));
        *cut.lock() = true;
        let mut inbox = Vec::new();
        let mut t = t0;
        while t < t0 + Duration::from_millis(1900) {
            c.poll(t, &mut inbox);
            h.poll(t);
            assert!(!c.send(b"x", t), "never claims UDP while nothing answered");
            t += Duration::from_millis(100);
        }
        assert!(!c.gave_up(t));
        t = t0 + Duration::from_millis(2100);
        c.poll(t, &mut inbox);
        assert!(c.gave_up(t), "timed out: TCP fallback");
        assert!(c.lane.stats.fell_back > 10);
        // The path comes back: the slow retry finds it and the lane comes up.
        *cut.lock() = false;
        let end = t + RETRY + Duration::from_secs(1);
        while t < end {
            c.poll(t, &mut inbox);
            h.poll(t);
            t += Duration::from_millis(100);
        }
        c.poll(t, &mut inbox);
        assert!(c.is_up(t));
        assert!(c.send(b"back", t));
    }

    #[test]
    fn a_lane_that_goes_quiet_drops_back_to_tcp() {
        let (mut c, mut h, cut, t0) = setup(0, 0, 0, Duration::from_secs(2));
        let mut inbox = Vec::new();
        c.poll(t0, &mut inbox);
        h.poll(t0);
        c.poll(t0, &mut inbox);
        assert!(c.is_up(t0));
        *cut.lock() = true;
        let t = t0 + LIVE + Duration::from_millis(1);
        assert!(!c.is_up(t));
        assert!(!c.send(b"x", t));
    }

    #[test]
    fn tamper_replay_late_wrong_key_and_foreign_session_are_refused() {
        let (ck, sk) = keys_pair();
        let mut c = UdpLane::new(&ck);
        let mut s = UdpLane::new(&sk);
        let now = Instant::now();
        let dg = c.seal_data(b"hello").unwrap();
        // Every single-byte edit is refused (header edits as Shape/Late/Auth, body as Auth).
        for i in 0..dg.len() {
            let mut e = UdpLane::new(&sk);
            let mut d = dg.clone();
            d[i] ^= 0x40;
            assert!(e.open(&d, addr(A), now).is_err(), "edit at {i} accepted");
        }
        assert_eq!(s.open(&dg, addr(A), now), Ok(Opened::Data(b"hello".to_vec())));
        assert_eq!(s.open(&dg, addr(A), now), Err(Refused::Late), "replay");
        let d2 = c.seal_data(b"two").unwrap();
        let d3 = c.seal_data(b"three").unwrap();
        assert!(s.open(&d3, addr(A), now).is_ok());
        assert_eq!(s.open(&d2, addr(A), now), Err(Refused::Late), "older than one accepted");
        // Sealed under the receiver's own send key is not accepted (direction separation).
        let mut s2 = UdpLane::new(&sk);
        let mine = s2.seal_data(b"reflect").unwrap();
        assert!(UdpLane::new(&sk).open(&mine, addr(A), now).is_err(), "a reflected datagram");
        // Another session's.
        let (ck2, _) = keys_pair();
        let other = UdpLane::new(&ck2).seal_data(b"x").unwrap();
        assert_eq!(UdpLane::new(&sk).open(&other, addr(A), now), Err(Refused::Shape));
        // A refused datagram does not move the peer address or the clock.
        let mut fresh = UdpLane::new(&sk);
        let mut bad = c.seal_data(b"z").unwrap();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        let _ = fresh.open(&bad, addr(A), now);
        assert!(fresh.peer.is_none() && !fresh.up(now));
    }

    #[test]
    fn a_nat_rebinding_is_followed_by_the_host() {
        let (ck, sk) = keys_pair();
        let mut c = UdpLane::new(&ck);
        let mut s = UdpLane::new(&sk);
        let now = Instant::now();
        s.open(&c.seal_probe().unwrap(), addr("1.1.1.1:1"), now).unwrap();
        assert_eq!(s.peer, Some(addr("1.1.1.1:1")));
        s.open(&c.seal_probe().unwrap(), addr("2.2.2.2:2"), now).unwrap();
        assert_eq!(s.peer, Some(addr("2.2.2.2:2")));
    }

    #[test]
    fn fuzz_garbage_datagrams_never_panic_or_open() {
        let (_, sk) = keys_pair();
        let mut s = UdpLane::new(&sk);
        let mut rng = Rng(0x1234_5678_9abc_def1);
        let now = Instant::now();
        for i in 0..20_000 {
            let n = (rng.next() % 1400) as usize;
            let mut d: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
            if i % 2 == 0 && d.len() >= 8 {
                d[..8].copy_from_slice(&s.sid()); // reach the sequence and decrypt checks
            }
            if i % 7 == 0 && d.len() >= 16 {
                d[8..16].copy_from_slice(&(1 + (rng.next() % 1000)).to_be_bytes());
            }
            assert!(s.open(&d, addr(A), now).is_err());
        }
        assert!(s.peer.is_none());
        assert!(UdpLane::sid_of(&[1, 2, 3]).is_none());
    }
}
