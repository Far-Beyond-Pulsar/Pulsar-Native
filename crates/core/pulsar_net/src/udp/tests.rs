use super::super::secure::tests_support::keys_pair;
use super::*;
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
    let mk = |out: Q, inq: Q, from: &str, seed| Shim {
        out,
        inq,
        from: addr(from),
        rng: Rng(seed),
        drop,
        dup,
        swap,
        cut: cut.clone(),
        held: None,
    };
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
                Ok((
                    n,
                    if self.from == addr(A) {
                        addr(B)
                    } else {
                        addr(A)
                    },
                ))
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

fn setup(
    drop: u64,
    dup: u64,
    swap: u64,
    probe: Duration,
) -> (ClientUdp, HostEnd, Arc<Mutex<bool>>, Instant) {
    let (ck, sk) = keys_pair();
    let (c, s, cut) = shim_pair(drop, dup, swap);
    let now = Instant::now();
    // The client's destination is the host's address (B); the host sees the client as A.
    (
        ClientUdp::new(Box::new(c), addr(B), &ck, now, probe),
        HostEnd {
            io: s,
            lane: UdpLane::new(&sk),
            got: Vec::new(),
        },
        cut,
        now,
    )
}

#[test]
fn probe_is_answered_and_data_flows_both_ways() {
    let (mut c, mut h, _, t0) = setup(0, 0, 0, Duration::from_secs(2));
    let mut inbox = Vec::new();
    c.poll(t0, &mut inbox);
    h.poll(t0);
    assert!(!c.is_up(t0));
    c.poll(t0 + Duration::from_millis(5), &mut inbox);
    assert!(
        c.is_up(t0 + Duration::from_millis(5)),
        "the ack brings the lane up"
    );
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
    assert!(
        !c.send(&vec![7u8; MAX_PAYLOAD + 1], t0),
        "one byte over: TCP lane"
    );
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
    let seen: Vec<u32> = h
        .got
        .iter()
        .map(|d| u32::from_be_bytes(d[..4].try_into().unwrap()))
        .collect();
    assert!(
        !seen.is_empty() && seen.len() < sent as usize,
        "some were lost: {}",
        seen.len()
    );
    assert!(
        seen.windows(2).all(|w| w[0] < w[1]),
        "strictly increasing: nothing late, nothing twice"
    );
    assert!(
        h.lane.stats.late > 0,
        "reordered and duplicated datagrams were dropped as late"
    );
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
    assert_eq!(
        s.open(&dg, addr(A), now),
        Ok(Opened::Data(b"hello".to_vec()))
    );
    assert_eq!(s.open(&dg, addr(A), now), Err(Refused::Late), "replay");
    let d2 = c.seal_data(b"two").unwrap();
    let d3 = c.seal_data(b"three").unwrap();
    assert!(s.open(&d3, addr(A), now).is_ok());
    assert_eq!(
        s.open(&d2, addr(A), now),
        Err(Refused::Late),
        "older than one accepted"
    );
    // Sealed under the receiver's own send key is not accepted (direction separation).
    let mut s2 = UdpLane::new(&sk);
    let mine = s2.seal_data(b"reflect").unwrap();
    assert!(
        UdpLane::new(&sk).open(&mine, addr(A), now).is_err(),
        "a reflected datagram"
    );
    // Another session's.
    let (ck2, _) = keys_pair();
    let other = UdpLane::new(&ck2).seal_data(b"x").unwrap();
    assert_eq!(
        UdpLane::new(&sk).open(&other, addr(A), now),
        Err(Refused::Shape)
    );
    // A refused datagram does not move the peer address or the clock.
    let mut fresh = UdpLane::new(&sk);
    let mut bad = c.seal_data(b"z").unwrap();
    let last = bad.len() - 1;
    bad[last] ^= 1;
    let _ = fresh.open(&bad, addr(A), now);
    assert!(fresh.peer.is_none() && !fresh.up(now));
}

#[test]
fn a_lane_with_late_ones_takes_each_once() {
    let (client, server) = keys_pair();
    let mut near = UdpLane::new(&client);
    let mut far = UdpLane::with_late(&server);
    let now = Instant::now();
    let sent: Vec<Vec<u8>> = (0..3000u32)
        .map(|i| near.seal_data(&i.to_be_bytes()).expect("a counter"))
        .collect();
    let mut open = |i: usize| match far.open(&sent[i], addr(A), now) {
        Ok(Opened::Data(data)) => {
            assert_eq!(data, (i as u32).to_be_bytes());
            Ok(())
        }
        Ok(other) => panic!("{other:?}"),
        Err(refused) => Err(refused),
    };
    for i in [5, 3, 4, 900, 7, 0, 1000] {
        assert_eq!(open(i), Ok(()), "{i}");
        assert_eq!(open(i), Err(Refused::Late), "{i} again");
    }
    // Too old to say whether it came before.
    assert_eq!(open(2999), Ok(()));
    assert_eq!(open(1), Err(Refused::Late));
    assert_eq!(open(2998), Ok(()));
}

#[test]
fn a_nat_rebinding_is_followed_by_the_host() {
    let (ck, sk) = keys_pair();
    let mut c = UdpLane::new(&ck);
    let mut s = UdpLane::new(&sk);
    let now = Instant::now();
    s.open(&c.seal_probe().unwrap(), addr("1.1.1.1:1"), now)
        .unwrap();
    assert_eq!(s.peer, Some(addr("1.1.1.1:1")));
    s.open(&c.seal_probe().unwrap(), addr("2.2.2.2:2"), now)
        .unwrap();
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
