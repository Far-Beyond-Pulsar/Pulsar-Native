//! The core against a simulated network: a deterministic clock and a link
//! that loses, duplicates, delays and reorders. No threads, no sockets.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

use pulsar_state_sync::{Endpoint, Interp, InterpConfig, Schema, StateKey, StateReceiver};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// One direction of a lossy link.
struct Link {
    q: BinaryHeap<Reverse<(u64, u64, Vec<u8>)>>,
    rng: Rng,
    loss: f64,
    dup: f64,
    latency: u64,
    jitter: u64,
    n: u64,
    sent_bytes: u64,
}

impl Link {
    fn new(seed: u64, loss: f64, dup: f64, latency: u64, jitter: u64) -> Self {
        Link {
            q: BinaryHeap::new(),
            rng: Rng(seed | 1),
            loss,
            dup,
            latency,
            jitter,
            n: 0,
            sent_bytes: 0,
        }
    }
    fn send(&mut self, now: u64, bytes: &[u8]) {
        self.sent_bytes += bytes.len() as u64;
        if self.rng.unit() < self.loss {
            return;
        }
        let copies = if self.rng.unit() < self.dup { 2 } else { 1 };
        for _ in 0..copies {
            let at = now + self.latency + (self.rng.unit() * self.jitter as f64) as u64;
            self.n += 1;
            self.q.push(Reverse((at, self.n, bytes.to_vec())));
        }
    }
    fn recv(&mut self, now: u64, mut f: impl FnMut(&[u8])) {
        while let Some(Reverse((at, _, _))) = self.q.peek() {
            if *at > now {
                break;
            }
            let Reverse((_, _, b)) = self.q.pop().expect("peeked");
            f(&b);
        }
    }
}

fn walk(rng: &mut Rng, v: &mut [f64]) {
    for x in v.iter_mut().take(3) {
        *x += (rng.unit() - 0.5) * 0.2;
    }
}

struct World {
    a: Endpoint<u64>,
    b: Endpoint<u64>,
    ab: Link,
    ba: Link,
    now: u64,
    got: BTreeMap<u64, Vec<f64>>,
}

impl World {
    fn new(seed: u64, loss: f64, dup: f64, latency: u64, jitter: u64) -> Self {
        let s = Schema::transform();
        World {
            a: Endpoint::new(s.clone()),
            b: Endpoint::new(s),
            ab: Link::new(seed, loss, dup, latency, jitter),
            ba: Link::new(seed ^ 0x9e37, loss, dup, latency, jitter),
            now: 0,
            got: BTreeMap::new(),
        }
    }

    /// Advance one `dt` microseconds: deliver, then both sides build.
    fn step(&mut self, dt: u64, max_bytes: usize) {
        self.now += dt;
        let now = self.now;
        let got = &mut self.got;
        let b = &mut self.b;
        self.ab.recv(now, |bytes| {
            let _ = b.receive(bytes, now, |k, _t, v| {
                got.insert(*k, v.to_vec());
            });
        });
        let a = &mut self.a;
        self.ba.recv(now, |bytes| {
            let _ = a.receive(bytes, now, |_, _, _| {});
        });
        let mut out = Vec::new();
        if self.a.build(now, max_bytes, &mut out, |_| true) {
            self.ab.send(now, &out);
        }
        if self.b.build(now, max_bytes, &mut out, |_| true) {
            self.ba.send(now, &out);
        }
    }
}

fn quantised(s: &Schema, v: &[f64]) -> Vec<f64> {
    v.iter()
        .enumerate()
        .map(|(i, x)| s.dequantise(i, s.quantise(i, *x)))
        .collect()
}

#[test]
fn converges_under_loss_duplication_and_reordering() {
    for seed in 1..=6u64 {
        let (loss, dup, jitter) = (0.05 * seed as f64, 0.05, 40_000);
        let mut w = World::new(seed, loss, dup, 20_000, jitter);
        let schema = Schema::transform();
        let mut rng = Rng(seed * 7919 + 1);
        let n = 300u64;
        let mut truth: Vec<Vec<f64>> = (0..n)
            .map(|i| vec![i as f64, 0.0, 0.0, 10.0, 20.0, 30.0, 1.0, 1.0, 1.0])
            .collect();
        // Five seconds of motion at 60 Hz, then two seconds of quiet.
        for frame in 0..(7 * 60) {
            if frame < 5 * 60 {
                for (i, v) in truth.iter_mut().enumerate() {
                    if rng.unit() < 0.5 {
                        walk(&mut rng, v);
                        v[4] = (v[4] + 3.7).rem_euclid(360.0);
                        w.a.tx.set(&(i as u64), v);
                    }
                }
            }
            w.step(16_666, 1200);
        }
        // Let the repair frames land.
        for _ in 0..200 {
            w.step(4_000, 1200);
        }
        assert_eq!(w.a.tx.pending(), 0, "seed {seed}: everything acknowledged");
        for (i, v) in truth.iter().enumerate() {
            let want = quantised(&schema, v);
            let got = w
                .got
                .get(&(i as u64))
                .unwrap_or_else(|| panic!("seed {seed}: entity {i} never arrived"));
            assert_eq!(*got, want, "seed {seed}: entity {i}");
        }
    }
}

#[test]
fn an_idle_entity_costs_nothing_and_a_quiet_link_is_silent() {
    let mut w = World::new(3, 0.0, 0.0, 1_000, 0);
    w.a.tx
        .set(&1, &[1.0, 2.0, 3.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
    for _ in 0..50 {
        w.step(16_666, 1200);
    }
    let sent = w.ab.sent_bytes + w.ba.sent_bytes;
    for _ in 0..600 {
        w.step(16_666, 1200);
    }
    assert_eq!(
        w.ab.sent_bytes + w.ba.sent_bytes,
        sent,
        "nothing is sent once acknowledged"
    );
}

#[test]
#[ignore = "manual measurement"]
fn bandwidth_per_moving_entity_count_at_60hz() {
    for (moving, loss) in [(100u64, 0.0), (1000, 0.0), (1000, 0.1)] {
        let mut w = World::new(11, loss, 0.0, 10_000, 0);
        let mut rng = Rng(5);
        let mut truth: Vec<Vec<f64>> = (0..moving)
            .map(|i| vec![i as f64, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0])
            .collect();
        // Warm up (definitions and first states are the dear part), then measure two seconds.
        let mut measured = 0u64;
        for frame in 0..(60 * 4) {
            for (i, v) in truth.iter_mut().enumerate() {
                walk(&mut rng, v);
                w.a.tx.set(&(i as u64), v);
            }
            let before = w.ab.sent_bytes + w.ba.sent_bytes;
            // 60 Hz, entries split into datagrams of at most 1200 bytes.
            w.now += 16_666;
            let now = w.now;
            let got = &mut w.got;
            let b = &mut w.b;
            w.ab.recv(now, |bytes| {
                let _ = b.receive(bytes, now, |k, _, v| {
                    got.insert(*k, v.to_vec());
                });
            });
            let a = &mut w.a;
            w.ba.recv(now, |bytes| {
                let _ = a.receive(bytes, now, |_, _, _| {});
            });
            let mut out = Vec::new();
            while w.a.tx.has_due(now) && w.a.build(now, 1200, &mut out, |_| true) {
                w.ab.send(now, &out);
            }
            if w.b.build(now, 1200, &mut out, |_| true) {
                w.ba.send(now, &out);
            }
            if frame >= 120 {
                measured += w.ab.sent_bytes + w.ba.sent_bytes - before;
            }
        }
        let per_s = measured / 2;
        eprintln!(
            "BANDWIDTH moving={moving} loss={loss}: {} bytes/s up, {:.1} bytes/entity/frame",
            per_s,
            per_s as f64 / (moving as f64 * 60.0)
        );
    }
}

#[test]
fn a_frame_is_cut_to_the_datagram_budget_and_the_rest_goes_next() {
    let mut w = World::new(2, 0.0, 0.0, 0, 0);
    for i in 0..500u64 {
        w.a.tx.set(
            &i,
            &[i as f64 * 1.5, 1.0, 2.0, 3.0, 4.0, 5.0, 1.0, 1.0, 1.0],
        );
    }
    let mut out = Vec::new();
    let mut frames = 0;
    while w.a.tx.has_due(0) && frames < 100 {
        assert!(w.a.build(0, 400, &mut out, |_| true));
        assert!(
            out.len() < 480,
            "a frame of {} bytes is over the budget",
            out.len()
        );
        frames += 1;
    }
    // Never acknowledged, yet every entity went out once: each frame moved on.
    assert!(
        frames > 1 && w.a.tx.stats().entries == 500,
        "{frames} frames, {} entries",
        w.a.tx.stats().entries
    );
}

#[test]
fn the_interest_hook_keeps_an_entity_out_of_a_peers_frames() {
    let mut w = World::new(2, 0.0, 0.0, 0, 0);
    w.a.tx.set(&1, &[1.0; 9]);
    w.a.tx.set(&2, &[2.0; 9]);
    let mut out = Vec::new();
    assert!(w.a.build(0, 1200, &mut out, |k| *k != 2));
    let mut rx: StateReceiver<u64> = StateReceiver::new(Schema::transform());
    let mut seen = Vec::new();
    rx.receive(&out, 0, |k, _, _| seen.push(*k)).unwrap();
    assert_eq!(seen, vec![1]);
    assert_eq!(w.a.tx.pending(), 2, "the refused entity is still owed");
}

#[test]
fn a_late_old_frame_never_overwrites_a_newer_state() {
    let s = Schema::transform();
    let mut tx = pulsar_state_sync::StateSender::<u64>::new(s.clone());
    let mut rx = StateReceiver::<u64>::new(s);
    let (mut f1, mut f2) = (Vec::new(), Vec::new());
    tx.set(&1, &[1.0; 9]);
    assert!(tx.build(0, (0, 0), false, 1200, &mut f1, |_| true));
    tx.set(&1, &[2.0; 9]);
    assert!(tx.build(10, (0, 0), false, 1200, &mut f2, |_| true));
    let mut last = 0.0;
    rx.receive(&f2, 10, |_, _, v| last = v[0]).unwrap();
    rx.receive(&f1, 11, |_, _, v| last = v[0]).unwrap();
    assert_eq!(last, 2.0);
    assert_eq!(rx.value_of(&1).unwrap()[0], 2.0);
}

#[test]
fn garbage_and_truncated_frames_decode_without_panic() {
    let s = Schema::transform();
    let mut rng = Rng(99);
    let mut rx = StateReceiver::<String>::new(s.clone());
    for _ in 0..30_000 {
        let n = (rng.next() % 200) as usize;
        let mut b: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
        if !b.is_empty() && rng.unit() < 0.7 {
            b[0] = 0xA1;
        }
        let _ = rx.receive(&b, 0, |_, _, _| {});
    }
    let mut tx = pulsar_state_sync::StateSender::<String>::new(s);
    for i in 0..20 {
        tx.set(&format!("object-{i}"), &[i as f64; 9]);
    }
    let mut frame = Vec::new();
    assert!(tx.build(5, (0, 0), false, 4000, &mut frame, |_| true));
    for cut in 0..frame.len() {
        let _ = rx.receive(&frame[..cut], 0, |_, _, _| {});
    }
    for i in 0..frame.len() {
        let mut m = frame.clone();
        m[i] ^= 0xff;
        let _ = rx.receive(&m, 0, |_, _, _| {});
    }
}

#[test]
fn string_keys_are_defined_once_and_then_cost_an_index() {
    let s = Schema::transform();
    let mut ep = Endpoint::<String>::new(s.clone());
    let mut peer = Endpoint::<String>::new(s);
    ep.tx
        .set(&"a-long-object-identifier-0001".to_string(), &[1.0; 9]);
    let mut out = Vec::new();
    assert!(ep.build(0, 1200, &mut out, |_| true));
    let first = out.len();
    peer.receive(&out, 1, |_, _, _| {}).unwrap();
    assert!(peer.build(2, 1200, &mut out, |_| true), "the ack goes back");
    ep.receive(&out, 3, |_, _, _| {}).unwrap();
    ep.tx
        .set(&"a-long-object-identifier-0001".to_string(), &[1.5; 9]);
    assert!(ep.build(4, 1200, &mut out, |_| true));
    assert!(
        out.len() < first,
        "second frame {} < first {}",
        out.len(),
        first
    );
}

#[test]
fn interpolation_is_smooth_through_jitter_and_settles_exactly() {
    let s = Schema::transform();
    let mut it = Interp::<u64>::new(s.clone(), InterpConfig::default());
    let mut rng = Rng(8);
    // An object moving 6 units/s along x, sampled at 60 Hz; arrival times jittered by up to 12 ms.
    let dt = 16_667u64;
    let mut arrivals: Vec<(u64, u64, f64)> = Vec::new();
    for i in 0..120u64 {
        let t = i * dt;
        let x = 6.0 * t as f64 / 1e6;
        arrivals.push((t + 5_000 + (rng.unit() * 12_000.0) as u64, t, x));
    }
    arrivals.sort_by_key(|a| (a.0, a.1));
    let mut shown: Vec<(u64, f64)> = Vec::new();
    let mut settled = None;
    let mut next = 0;
    let mut now = 0u64;
    while now < 3_000_000 {
        now += 2_000;
        while next < arrivals.len() && arrivals[next].0 <= now {
            let (_, t, x) = arrivals[next];
            it.push(&1, t + 5_000, &[x, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
            next += 1;
        }
        it.evaluate(now, |_, v, fin| {
            shown.push((now, v[0]));
            if fin {
                settled = Some(v[0]);
            }
        });
    }
    let last = 6.0 * (119 * dt) as f64 / 1e6;
    assert_eq!(settled, Some(last), "ends exactly on the newest sample");
    let mut worst_step: f64 = 0.0;
    for w in shown.windows(2) {
        assert!(w[1].1 >= w[0].1 - 1e-9, "never goes backwards");
        worst_step = worst_step.max((w[1].1 - w[0].1) / ((w[1].0 - w[0].0) as f64 / 1e6));
    }
    assert!(
        worst_step < 6.0 * 1.5,
        "speed stays near 6 u/s, worst {worst_step}"
    );
    assert_eq!(it.active(), 0);
}

#[test]
fn an_angle_lane_takes_the_short_way_round() {
    let s = Schema::transform();
    let mut it = Interp::<u64>::new(
        s,
        InterpConfig {
            delay_us: 0,
            hold_us: 1_000_000,
        },
    );
    it.push(&1, 0, &[0.0, 0.0, 0.0, 350.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
    it.push(&1, 100_000, &[0.0, 0.0, 0.0, 10.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
    let mut at = 0.0;
    it.evaluate(50_000, |_, v, _| at = v[3]);
    assert!(
        (at - 360.0).abs() < 1e-6 || at.abs() < 1e-6,
        "halfway between 350 and 10 is 0/360, got {at}"
    );
}

fn _key_bound<K: StateKey>() {}
