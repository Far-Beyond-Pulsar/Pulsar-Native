//! Cost of the replication path: bytes per entity per snapshot and CPU per
//! 1000 entities. No SceneDB, no network, no allocation counting: a sender
//! and a receiver exchanging datagrams in memory with instant acknowledgement
//! (the best case for size; loss only adds resends).
//!
//! `cargo bench -p pulsar_state_sync --bench replication`

use std::time::Instant;

use pulsar_state_sync::*;

struct Rng(u64);
impl Rng {
    fn unit(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn cfg(schema: std::sync::Arc<Schema>, viewer: Option<Viewer>) -> SessionConfig {
    let mut c = SessionConfig::new(vec![GroupSpec::new(
        "t",
        schema,
        Reliability::Lossy {
            max_sends: 2,
            refresh_us: 1_000_000,
        },
    )]);
    c.rate_bytes_per_s = u64::MAX / 4;
    c.burst_bytes = 1 << 40;
    c.mtu = 1200;
    c.viewer = viewer;
    c
}

/// Bytes per entity per snapshot and CPU for `n` entities at 60 Hz for 4 s.
fn run(label: &str, n: u64, moving_fraction: f64, step: f64, velocity: bool) {
    let schema = Schema::transform();
    let mut tx = Session::<u64>::new(cfg(schema.clone(), None));
    let mut rx = Session::<u64>::new(cfg(schema, None));
    let mut rng = Rng(7);
    let mut pos: Vec<[f64; 9]> = (0..n)
        .map(|i| [i as f64, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0])
        .collect();
    let vel: Vec<[f64; 3]> = (0..n)
        .map(|_| [(rng.unit() - 0.5) * 6.0, 0.0, (rng.unit() - 0.5) * 6.0])
        .collect();
    let (mut out, mut back) = (Vec::new(), Vec::new());
    let (mut bytes, mut snaps, mut ents) = (0u64, 0u64, 0u64);
    let (mut t_set, mut t_build, mut t_recv) = (0u128, 0u128, 0u128);
    let mut now = 0u64;
    for frame in 0..(60 * 4) {
        now += 16_667;
        tx.set_tick(frame as u32);
        let t = Instant::now();
        for (i, p) in pos.iter_mut().enumerate() {
            if rng.unit() < moving_fraction {
                if velocity {
                    for l in 0..3 {
                        p[l] += vel[i][l] / 60.0;
                    }
                } else {
                    for l in 0..3 {
                        p[l] += (rng.unit() - 0.5) * step;
                    }
                }
                tx.set(0, &(i as u64), p);
            } else if frame == 0 {
                tx.set(0, &(i as u64), p);
            }
        }
        t_set += t.elapsed().as_nanos();
        loop {
            let t = Instant::now();
            let sent = tx.build(now, &mut out);
            let dt = t.elapsed().as_nanos();
            if !sent {
                break;
            }
            t_build += dt;
            let t = Instant::now();
            rx.receive(&out, now, |_, _, _, _, _| {}, |_, _, _| {})
                .unwrap();
            t_recv += t.elapsed().as_nanos();
            if frame >= 60 {
                bytes += out.len() as u64;
            }
            // The acknowledgement comes straight back.
            while rx.build(now, &mut back) {
                tx.receive(&back, now, |_, _, _, _, _| {}, |_, _, _| {})
                    .unwrap();
            }
        }
        if frame >= 60 {
            snaps += 1;
            ents += (n as f64 * moving_fraction) as u64;
        }
    }
    let frames = 60.0 * 4.0;
    let per_1k = |ns: u128| ns as f64 / frames / (n as f64 / 1000.0) / 1000.0;
    eprintln!(
        "{label:<46} {:>5.2} B/entity/snapshot ({:>5.2} per moving entity) | CPU per 1k entities per snapshot: set {:>6.1} us, build {:>6.1} us, receive {:>6.1} us",
        bytes as f64 / snaps as f64 / n as f64,
        bytes as f64 / ents.max(1) as f64,
        per_1k(t_set),
        per_1k(t_build),
        per_1k(t_recv)
    );
}

fn interest_cost() {
    for n in [10_000u64, 100_000] {
        let mut map = InterestMap::<u64>::new();
        for i in 0..n {
            map.set_pos(&i, [(i % 1000) as f32, (i / 1000) as f32, 0.0]);
        }
        let mut pi = PeerInterest::new(
            0,
            Viewer {
                pos: [500.0, 50.0, 0.0],
                enter_radius: 120.0,
                exit_radius: 140.0,
                ..Viewer::default()
            },
        );
        pi.update(&map);
        let t = Instant::now();
        let reps = 20;
        for r in 0..reps {
            pi.viewer.pos[0] = 500.0 + r as f32;
            pi.update(&map);
        }
        let per = t.elapsed().as_secs_f64() / reps as f64;
        eprintln!(
            "interest update, {n} entities, 1 peer: {:.2} ms ({:.0} ns per entity), {} relevant",
            per * 1e3,
            per * 1e9 / n as f64,
            pi.relevant_count()
        );
    }
}

fn main() {
    eprintln!("-- bytes and CPU (transform schema: 9 lanes, 60 Hz, instant ack, lossless) --");
    run(
        "1000 entities, all moving, steady velocity",
        1000,
        1.0,
        0.0,
        true,
    );
    run(
        "1000 entities, all moving, random walk 10 cm",
        1000,
        1.0,
        0.2,
        false,
    );
    run(
        "1000 entities, 10 % moving, steady velocity",
        1000,
        0.1,
        0.0,
        true,
    );
    run(
        "10000 entities, 5 % moving, steady velocity",
        10_000,
        0.05,
        0.0,
        true,
    );
    run("1000 entities, none moving (idle)", 1000, 0.0, 0.0, true);
    eprintln!("-- interest --");
    interest_cost();
}
