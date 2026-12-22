//! The crate's shared-access seams against a real SceneDB `World`: capture
//! through a coalesced change cursor, apply with shared writes and
//! `write_many`, interest evaluated inside `World::par_for_each`, and
//! reconciliation fanned out over threads. Each is checked for the same
//! result as the single-threaded path and timed against it (run with
//! `--nocapture` to see the numbers).
//!
//! The library has no SceneDB dependency; only this test does (a
//! dev-dependency), and the adapters below are what a host writes.
//!
//! Needs the SceneDB implementation libraries next to the test executable
//! (see `.agents/MULTIUSER_EDITING_PLAN.md`, section 17.8): feature `scenedb`.

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use pulsar_scenedb::{
    ChangeCursor, ChangeRead, ComponentChange, ComponentChangeKind, Entity, SharedCell,
    SharedPlain, SharedWorld, World,
};
use pulsar_state_sync::shared::*;
use pulsar_state_sync::*;

use common::Rng;

#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(C)]
struct Pos3 {
    x: f32,
    y: f32,
    z: f32,
}
unsafe impl SharedPlain for Pos3 {}

#[derive(Clone, Copy)]
struct Id(u64);

fn schema() -> Arc<Schema> {
    Schema::new(vec![
        Lane::linear(1.0 / 1024.0),
        Lane::linear(1.0 / 1024.0),
        Lane::linear(1.0 / 1024.0),
    ])
}

fn world_of(n: usize) -> (SharedWorld, Vec<Entity>) {
    let mut w = World::new();
    let es: Vec<Entity> = (0..n)
        .map(|i| {
            let e = w.spawn();
            w.insert(e, Id(e.0));
            w.insert(
                e,
                SharedCell::new(Pos3 {
                    x: i as f32 * 0.5,
                    y: 0.0,
                    z: (i % 97) as f32,
                }),
            );
            e
        })
        .collect();
    (SharedWorld::new(w), es)
}

// ---- the adapters a host writes ----

/// Capture: "what changed since the last snapshot", from a coalesced cursor.
struct WorldSource {
    world: Arc<SharedWorld>,
    cursor: ChangeCursor,
    changes: Vec<ComponentChange>,
    all: Vec<Entity>,
    reads: u64,
}

impl WorldSource {
    fn new(world: Arc<SharedWorld>, all: Vec<Entity>) -> Self {
        let cursor = world
            .shared()
            .open_change_cursor_coalesced::<SharedCell<Pos3>>();
        WorldSource {
            world,
            cursor,
            changes: Vec::new(),
            all,
            reads: 0,
        }
    }
}

impl ChangeSource<u64> for WorldSource {
    fn poll(&mut self, tick: u32, out: &mut SnapshotBuf<u64>) -> Poll {
        let g = self.world.shared();
        self.changes.clear();
        let read = g.read_changes(&mut self.cursor, &mut self.changes);
        let mut one = |e: Entity, out: &mut SnapshotBuf<u64>| {
            if let Ok(p) = g.read::<SharedCell<Pos3>>(e) {
                out.push(e.0, tick, &[f64::from(p.x), f64::from(p.y), f64::from(p.z)]);
            }
        };
        match read {
            ChangeRead::Complete => {
                for c in &self.changes {
                    if c.kind != ComponentChangeKind::Removed {
                        self.reads += 1;
                        one(c.entity, out);
                    }
                }
                Poll::Complete
            }
            ChangeRead::Overflowed => {
                for &e in &self.all {
                    one(e, out);
                }
                Poll::Full
            }
        }
    }
}

/// Apply: remote states written through shared writes, one gate entry per 64.
struct WorldStore(Arc<SharedWorld>);

impl StateStore<u64> for WorldStore {
    fn apply(&self, batch: &SnapshotBuf<u64>) -> usize {
        let items: Vec<(Entity, Pos3)> = batch
            .iter()
            .map(|(k, _, l)| {
                (
                    Entity::from_bits(*k),
                    Pos3 {
                        x: l[0] as f32,
                        y: l[1] as f32,
                        z: l[2] as f32,
                    },
                )
            })
            .collect();
        self.0.write_many::<SharedCell<Pos3>>(&items)
    }
}

/// Interest: positions visited in parallel inside the world.
struct WorldSpatial(Arc<SharedWorld>);

impl SpatialSource<u64> for WorldSpatial {
    fn par_scan(&mut self, threads: usize, f: &(dyn Fn(&u64, [f32; 3], f32, Option<u32>) + Sync)) {
        let mut g = self.0.exclusive();
        g.par_for_each::<(&Id, &SharedCell<Pos3>)>(threads, |(id, p)| {
            let p = p.load();
            f(&id.0, [p.x, p.y, p.z], 1.0, None)
        });
    }
}

// ---- tests ----

/// Whether the SceneDB implementation libraries load here. When they do not
/// (a plain `cargo test -p pulsar_state_sync` builds none of them) the tests say
/// so and return: run them as described in the plan, section 17.8.
fn scenedb_available() -> bool {
    static OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OK.get_or_init(|| {
        let ok = std::panic::catch_unwind(|| {
            let _ = World::new();
        })
        .is_ok();
        if !ok {
            eprintln!("SKIPPED: the SceneDB implementation libraries did not load (see .agents/MULTIUSER_EDITING_PLAN.md 17.8)");
        }
        ok
    })
}

#[test]
fn capture_reads_each_changed_entity_once_however_often_it_was_written() {
    if !scenedb_available() {
        return;
    }
    let n = 5_000;
    let (sw, es) = world_of(n);
    let sw = Arc::new(sw);
    let mut src = WorldSource::new(sw.clone(), es.clone());
    let mut buf = SnapshotBuf::<u64>::new(3);
    assert_eq!(src.poll(1, &mut buf), Poll::Complete);
    buf.clear();
    // Three rounds of writes to every entity between two captures.
    for round in 0..3 {
        let items: Vec<(Entity, Pos3)> = es
            .iter()
            .enumerate()
            .map(|(i, e)| {
                (
                    *e,
                    Pos3 {
                        x: i as f32 + round as f32,
                        y: 1.0,
                        z: 2.0,
                    },
                )
            })
            .collect();
        assert_eq!(sw.write_many::<SharedCell<Pos3>>(&items), 0);
    }
    assert_eq!(src.poll(2, &mut buf), Poll::Complete);
    assert_eq!(buf.len(), n, "one record per entity, not one per write");
    for (k, tick, l) in buf.iter() {
        assert_eq!(tick, 2);
        let i = es.iter().position(|e| e.0 == *k).unwrap();
        assert_eq!(l[0], i as f64 + 2.0, "the newest of the three writes");
    }
    buf.clear();
    assert_eq!(src.poll(3, &mut buf), Poll::Complete);
    assert!(buf.is_empty(), "nothing changed, nothing captured");
    // A cursor that lost its place (here: one from another world) gives a full snapshot.
    let (other, _) = world_of(1);
    src.cursor = other
        .shared()
        .open_change_cursor_coalesced::<SharedCell<Pos3>>();
    assert_eq!(src.poll(4, &mut buf), Poll::Full);
    assert_eq!(buf.len(), n);
}

#[test]
fn many_receivers_apply_into_one_world_with_shared_writes_while_a_renderer_takes_it() {
    if !scenedb_available() {
        return;
    }
    let clients = 8usize;
    let per = 2_500usize;
    let (sw, es) = world_of(clients * per);
    let sw = Arc::new(sw);
    let store = WorldStore(sw.clone());
    let schema = schema();
    // One server-side session per client, each owning a slice of the world.
    let mut rng = Rng(5);
    let mut truth: Vec<[f64; 3]> = Vec::new();
    let mut batches: Vec<SnapshotBuf<u64>> = Vec::new();
    for c in 0..clients {
        let mut cfg = SessionConfig::new(vec![GroupSpec::new(
            "pos",
            schema.clone(),
            Reliability::Reliable,
        )]);
        cfg.rate_bytes_per_s = 100_000_000;
        cfg.burst_bytes = 10_000_000;
        cfg.mtu = 1200;
        let mut tx = Session::<u64>::new(cfg.clone());
        let mut rx = Session::<u64>::new(cfg);
        for i in 0..per {
            let idx = c * per + i;
            let v = [rng.unit() * 100.0, rng.unit() * 100.0, rng.unit() * 100.0];
            truth.push(v);
            tx.set(0, &es[idx].0, &v);
        }
        let mut buf = SnapshotBuf::<u64>::new(3);
        let mut out = Vec::new();
        while tx.build(1_000, &mut out) {
            rx.receive(
                &out,
                1_000,
                |_, k, _, t, v| buf.push(*k, t, v),
                |_, _, _| {},
            )
            .unwrap();
        }
        assert_eq!(buf.len(), per);
        batches.push(buf);
    }
    // Renderer: takes the world exclusively while the appliers run.
    let stop = AtomicBool::new(false);
    let (mut worst_wait, mut frames) = (0u128, 0u64);
    let t0 = Instant::now();
    let mut skipped = 0;
    std::thread::scope(|s| {
        s.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                let t = Instant::now();
                let g = sw.exclusive();
                worst_wait = worst_wait.max(t.elapsed().as_nanos());
                let _ = g.is_alive(es[0]);
                drop(g);
                frames += 1;
                std::thread::sleep(std::time::Duration::from_micros(100));
            }
        });
        for _ in 0..20 {
            skipped += par_apply(&store, &batches, clients);
        }
        stop.store(true, Ordering::Relaxed);
    });
    let par = t0.elapsed();
    assert_eq!(skipped, 0);
    for (i, e) in es.iter().enumerate() {
        let want = quantised(&schema, &truth[i]);
        let p = sw.shared().read::<SharedCell<Pos3>>(*e).unwrap();
        assert_eq!(
            [p.x, p.y, p.z],
            [want[0] as f32, want[1] as f32, want[2] as f32],
            "entity {i}"
        );
    }
    // The same applies on one thread with one world lock held for the batch, for the comparison.
    let t1 = Instant::now();
    for _ in 0..20 {
        let mut g = sw.exclusive();
        for b in &batches {
            for (k, _, l) in b.iter() {
                let e = Entity::from_bits(*k);
                if let Some(mut p) = g.get_mut::<SharedCell<Pos3>>(e) {
                    p.set(Pos3 {
                        x: l[0] as f32,
                        y: l[1] as f32,
                        z: l[2] as f32,
                    });
                }
            }
        }
    }
    let single = t1.elapsed();
    let total = 20 * clients * per;
    eprintln!(
        "SCENEDB apply {total} states: 8 threads write_many {:.1} ms ({:.1} M/s) with a renderer taking the world {frames}x (worst wait {} us); one thread, exclusive get_mut {:.1} ms ({:.1} M/s)",
        par.as_secs_f64() * 1e3,
        total as f64 / par.as_secs_f64() / 1e6,
        worst_wait / 1000,
        single.as_secs_f64() * 1e3,
        total as f64 / single.as_secs_f64() / 1e6
    );
    assert!(frames > 5, "the renderer got the world {frames} times");
}

fn quantised(s: &Schema, v: &[f64]) -> Vec<f64> {
    v.iter()
        .enumerate()
        .map(|(i, x)| s.dequantise(i, s.quantise(i, *x)))
        .collect()
}

#[test]
fn interest_evaluated_inside_par_for_each_matches_the_single_threaded_result() {
    if !scenedb_available() {
        return;
    }
    let n = 40_000usize;
    let peers = 8usize;
    let (sw, es) = world_of(n);
    let sw = Arc::new(sw);
    let mk = |_: usize| {
        let mut sessions = Vec::new();
        for p in 0..peers {
            let mut cfg =
                SessionConfig::new(vec![GroupSpec::new("pos", schema(), Reliability::Reliable)]);
            cfg.peer = p as u32;
            cfg.viewer = Some(Viewer {
                pos: [p as f32 * 2000.0, 0.0, 50.0],
                enter_radius: 300.0,
                exit_radius: 330.0,
                max_entities: 500,
                ..Viewer::default()
            });
            sessions.push(Session::<u64>::new(cfg));
        }
        sessions
    };
    // Single-threaded reference: copy positions to an InterestMap, update each peer in turn.
    let mut a = mk(0);
    let t = Instant::now();
    let mut map = InterestMap::<u64>::new();
    {
        let g = sw.shared();
        for e in &es {
            let p = g.read::<SharedCell<Pos3>>(*e).unwrap();
            map.set_pos(&e.0, [p.x, p.y, p.z]);
        }
    }
    let mut ref_changes = Vec::new();
    for s in a.iter_mut() {
        ref_changes.push(s.update_interest(&map));
    }
    let single = t.elapsed();
    // Parallel: positions visited inside the world, every peer judged inside the visit.
    let mut b = mk(0);
    let mut src = WorldSpatial(sw.clone());
    let t = Instant::now();
    let par_changes = par_update_interest(&mut src, &mut b, 8);
    let par = t.elapsed();
    for p in 0..peers {
        let mut x: Vec<(u64, bool)> = ref_changes[p].iter().map(|c| (c.key, c.entered)).collect();
        let mut y: Vec<(u64, bool)> = par_changes[p].iter().map(|c| (c.key, c.entered)).collect();
        x.sort_unstable();
        y.sort_unstable();
        assert_eq!(x.len(), y.len(), "peer {p}");
        assert!(!x.is_empty() && x.len() <= 500);
        // Same relevant sets, except where the nearest-500 cap ties (equal distance picks differently).
        let (ra, rb) = (a[p].interest().unwrap(), b[p].interest().unwrap());
        assert_eq!(ra.relevant_count(), rb.relevant_count());
        let diff = es
            .iter()
            .filter(|e| ra.relevant(&e.0) != rb.relevant(&e.0))
            .count();
        assert!(
            diff <= 40,
            "peer {p}: {diff} entities differ (cap ties only)"
        );
    }
    // A second pass with nothing moved changes nothing.
    let again = par_update_interest(&mut src, &mut b, 8);
    assert!(
        again.iter().all(|c| c.is_empty()),
        "no movement, no changes"
    );
    eprintln!("SCENEDB interest, {n} entities x {peers} peers: single thread {:.1} ms; par_for_each + parallel commit {:.1} ms", single.as_secs_f64() * 1e3, par.as_secs_f64() * 1e3);
}

#[test]
fn reconciliation_fans_out_over_threads_with_the_same_result() {
    if !scenedb_available() {
        return;
    }
    struct Mover;
    impl Simulation for Mover {
        type Input = (i8, i8);
        fn step(&self, s: &mut [f64], i: &(i8, i8)) {
            s[0] += f64::from(i.0) * 0.05;
            s[1] += f64::from(i.1) * 0.05;
            // Some work per step, as a real movement model has.
            for _ in 0..40 {
                s[0] = (s[0] * 1.000001).sin().asin();
            }
        }
    }
    let n = 4_000usize;
    let mk = || -> Vec<(Predictor<Mover>, u32, Vec<f64>)> {
        (0..n)
            .map(|i| {
                let mut p = Predictor::new(Mover, &[0.0, 0.0], PredictConfig::default());
                for t in 1..=40u32 {
                    p.apply_input(t, (((t as usize + i) % 3) as i8 - 1, 1));
                }
                (p, 20, vec![0.1 * (i % 7) as f64, 0.2])
            })
            .collect()
    };
    let mut a = mk();
    let t = Instant::now();
    for _ in 0..10 {
        for (p, ack, st) in a.iter_mut() {
            *ack += 1;
            p.reconcile(*ack, st);
        }
    }
    let single = t.elapsed();
    let mut b = mk();
    let t = Instant::now();
    for _ in 0..10 {
        par_for_each_mut(&mut b, 8, |(p, ack, st)| {
            *ack += 1;
            p.reconcile(*ack, st);
        });
    }
    let par = t.elapsed();
    for ((pa, _, _), (pb, _, _)) in a.iter().zip(&b) {
        assert_eq!(pa.state(), pb.state());
        assert_eq!(pa.stats(), pb.stats());
    }
    eprintln!("RECONCILE {n} predictors x 10 rounds (each replays ~20 inputs): single thread {:.1} ms; 8 threads {:.1} ms", single.as_secs_f64() * 1e3, par.as_secs_f64() * 1e3);
}

#[test]
fn capture_and_fan_out_to_many_peers_in_parallel() {
    if !scenedb_available() {
        return;
    }
    let n = 20_000usize;
    let peers = 16usize;
    let (sw, es) = world_of(n);
    let sw = Arc::new(sw);
    let mut src = WorldSource::new(sw.clone(), es.clone());
    let mut buf = SnapshotBuf::<u64>::new(3);
    src.poll(0, &mut buf);
    buf.clear();
    let mk = || {
        (0..peers)
            .map(|p| {
                let mut cfg = SessionConfig::new(vec![GroupSpec::new(
                    "pos",
                    schema(),
                    Reliability::Reliable,
                )]);
                cfg.peer = p as u32;
                Session::<u64>::new(cfg)
            })
            .collect::<Vec<_>>()
    };
    let mut a = mk();
    let mut b = mk();
    // 25 % of the world moves; four writer threads move it.
    let mut rng = Rng(3);
    let mut moved: Vec<(Entity, Pos3)> = Vec::new();
    for e in &es {
        if rng.unit() < 0.25 {
            moved.push((
                *e,
                Pos3 {
                    x: rng.unit() as f32 * 100.0,
                    y: 1.0,
                    z: 2.0,
                },
            ));
        }
    }
    std::thread::scope(|s| {
        for chunk in moved.chunks(moved.len() / 4 + 1) {
            let sw = &sw;
            s.spawn(move || {
                sw.write_many::<SharedCell<Pos3>>(chunk);
            });
        }
    });
    let t = Instant::now();
    assert_eq!(src.poll(1, &mut buf), Poll::Complete);
    let capture = t.elapsed();
    assert_eq!(buf.len(), moved.len());
    let t = Instant::now();
    for s in a.iter_mut() {
        s.set_snapshot(0, &buf);
    }
    let single = t.elapsed();
    let t = Instant::now();
    par_fan_out(&mut b, 0, &buf, 8);
    let par = t.elapsed();
    for p in 0..peers {
        assert_eq!(a[p].group(0).tx.pending(), b[p].group(0).tx.pending());
        assert_eq!(b[p].group(0).tx.pending(), moved.len());
    }
    eprintln!(
        "SCENEDB capture {} changed of {n} (coalesced cursor): {:.2} ms; fan out to {peers} peers: one thread {:.1} ms, 8 threads {:.1} ms",
        moved.len(),
        capture.as_secs_f64() * 1e3,
        single.as_secs_f64() * 1e3,
        par.as_secs_f64() * 1e3
    );
}
