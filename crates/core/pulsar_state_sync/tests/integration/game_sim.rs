//! The game-level layers against a simulated lossy link: interest, budgets
//! and priority, tick snapshots, prediction and reconciliation, per-property
//! policy, delta coded fields, and all of it together.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::common::{Link, Rng};
use pulsar_state_sync::*;

fn quantised(s: &Schema, v: &[f64]) -> Vec<f64> {
    v.iter()
        .enumerate()
        .map(|(i, x)| s.dequantise(i, s.quantise(i, *x)))
        .collect()
}

fn pos_schema() -> std::sync::Arc<Schema> {
    Schema::new(vec![
        Lane::linear(1.0 / 1024.0),
        Lane::linear(1.0 / 1024.0),
        Lane::linear(1.0 / 1024.0),
    ])
}

const DT: u64 = 16_667;

fn nop4(_: usize, _: &u64, _: u64, _: u32, _: &[f64]) {}
fn nop3(_: &u64, _: u8, _: &[u8]) {}

// ---------------------------------------------------------------- interest

#[test]
fn a_peer_only_gets_the_entities_it_should_and_gets_them_exactly() {
    for seed in 1..=4u64 {
        let schema = pos_schema();
        let mut map = InterestMap::<u64>::new();
        let mut servers = Vec::new();
        let mut clients = Vec::new();
        for p in 0..3u32 {
            let mut cfg = SessionConfig::new(vec![GroupSpec::new(
                "pos",
                schema.clone(),
                Reliability::Reliable,
            )]);
            cfg.peer = p;
            cfg.rate_bytes_per_s = 1_000_000;
            cfg.burst_bytes = 20_000;
            cfg.viewer = Some(Viewer {
                pos: [p as f32 * 400.0, 0.0, 0.0],
                enter_radius: 150.0,
                exit_radius: 170.0,
                ..Viewer::default()
            });
            servers.push(Session::<u64>::new(cfg.clone()));
            cfg.viewer = None;
            clients.push(Session::<u64>::new(cfg));
        }
        let mut up: Vec<Link> = (0..3)
            .map(|p| Link::new(seed * 10 + p, 0.15, 0.05, 20_000, 30_000))
            .collect();
        let mut down: Vec<Link> = (0..3)
            .map(|p| Link::new(seed * 77 + p, 0.15, 0.05, 20_000, 30_000))
            .collect();
        let n = 300u64;
        let mut truth: HashMap<u64, [f64; 3]> = HashMap::new();
        for i in 0..n {
            let x = i as f64 * 4.0;
            truth.insert(i, [x, 0.0, 0.0]);
            map.set_pos(&i, [x as f32, 0.0, 0.0]);
        }
        map.set_owner(&150, Some(1));
        let mut rng = Rng(seed * 31 + 7);
        let mut got: Vec<BTreeMap<u64, Vec<f64>>> = vec![BTreeMap::new(); 3];
        let mut ever: Vec<HashSet<u64>> = vec![HashSet::new(); 3];
        let mut now = 0u64;
        let mut out = Vec::new();
        for frame in 0..(6 * 60 + 200) {
            now += DT;
            if frame < 6 * 60 {
                for i in 0..n {
                    if frame == 0 || rng.unit() < 0.3 {
                        let t = truth.get_mut(&i).unwrap();
                        if frame > 0 {
                            t[0] += (rng.unit() - 0.5) * 0.4;
                            t[1] = (rng.unit() - 0.5) * 3.0;
                        }
                        map.set_pos(&i, [t[0] as f32, t[1] as f32, 0.0]);
                        for s in servers.iter_mut() {
                            s.set(0, &i, t);
                        }
                    }
                }
                // Peer 2 walks toward peer 1's area halfway through.
                if frame % 6 == 0 {
                    let x = if frame < 180 {
                        800.0
                    } else {
                        800.0 - (frame as f32 - 180.0) * 0.8
                    };
                    servers[2].set_viewer_pos([x, 0.0, 0.0]);
                }
            }
            if frame % 6 == 0 {
                for (p, s) in servers.iter_mut().enumerate() {
                    s.update_interest(&map);
                    for k in 0..n {
                        if s.interest().unwrap().relevant(&k) {
                            ever[p].insert(k);
                        }
                    }
                }
            }
            for p in 0..3 {
                let g = &mut got[p];
                let cl = &mut clients[p];
                down[p].recv(now, |b| {
                    let _ = cl.receive(
                        b,
                        now,
                        |_, k, _, _, v| {
                            g.insert(*k, v.to_vec());
                        },
                        nop3,
                    );
                });
                let sv = &mut servers[p];
                up[p].recv(now, |b| {
                    let _ = sv.receive(b, now, nop4, nop3);
                });
                if servers[p].build(now, &mut out) {
                    down[p].send(now, &out);
                }
                if clients[p].build(now, &mut out) {
                    up[p].send(now, &out);
                }
            }
        }
        for p in 0..3 {
            for k in got[p].keys() {
                assert!(
                    ever[p].contains(k),
                    "seed {seed} peer {p} got entity {k} it never had interest in"
                );
            }
            let i = servers[p].interest().unwrap();
            let mut checked = 0;
            for k in 0..n {
                if i.relevant(&k) {
                    let want = quantised(&schema, &truth[&k]);
                    assert_eq!(
                        got[p].get(&k),
                        Some(&want),
                        "seed {seed} peer {p} entity {k}"
                    );
                    checked += 1;
                }
            }
            assert!(
                checked > 20,
                "peer {p} should see a neighbourhood, saw {checked}"
            );
            assert!(
                checked < 200,
                "peer {p} saw {checked}: interest did not cut anything"
            );
        }
        assert!(servers[1].interest().unwrap().relevant(&150));
        assert!(
            !got[0].contains_key(&299),
            "peer 0 is nowhere near entity 299"
        );
    }
}

#[test]
fn interest_has_hysteresis_and_reports_enter_and_exit() {
    let mut map = InterestMap::<u64>::new();
    map.set_pos(&1, [100.0, 0.0, 0.0]);
    let mut pi = PeerInterest::new(
        0,
        Viewer {
            enter_radius: 100.0,
            exit_radius: 120.0,
            ..Viewer::default()
        },
    );
    assert_eq!(
        pi.update(&map),
        vec![Change {
            key: 1,
            entered: true
        }]
    );
    map.set_pos(&1, [110.0, 0.0, 0.0]); // between the radii: stays
    assert!(pi.update(&map).is_empty() && pi.relevant(&1));
    map.set_pos(&1, [121.0, 0.0, 0.0]);
    assert_eq!(
        pi.update(&map),
        vec![Change {
            key: 1,
            entered: false
        }]
    );
    map.set_pos(&1, [110.0, 0.0, 0.0]); // between the radii, outside: stays out
    assert!(pi.update(&map).is_empty() && !pi.relevant(&1));
    // Cap: nearest wins; always-relevant bypasses distance; never wins over all.
    let mut map = InterestMap::<u64>::new();
    for i in 0..10u64 {
        map.set_pos(&i, [i as f32, 0.0, 0.0]);
    }
    map.set_pos(&99, [5000.0, 0.0, 0.0]);
    let mut pi = PeerInterest::new(
        0,
        Viewer {
            max_entities: 4,
            ..Viewer::default()
        },
    );
    pi.set.always.insert(99);
    pi.set.never.insert(0);
    pi.update(&map);
    assert!(pi.relevant(&99) && !pi.relevant(&0));
    assert_eq!((1..10).filter(|k| pi.relevant(k)).count(), 4);
    assert!(pi.relevant(&1) && pi.relevant(&4) && !pi.relevant(&9));
}

// ----------------------------------------------------------------- budgets

#[test]
fn the_budget_holds_over_every_window_and_nothing_starves() {
    let schema = pos_schema();
    let rate = 30_000u64;
    let burst = 3_000u64;
    let mut cfg = SessionConfig::new(vec![GroupSpec::new(
        "pos",
        schema.clone(),
        Reliability::Lossy {
            max_sends: 1,
            refresh_us: 500_000,
        },
    )]);
    cfg.rate_bytes_per_s = rate;
    cfg.burst_bytes = burst;
    cfg.viewer = Some(Viewer {
        enter_radius: 1000.0,
        exit_radius: 1100.0,
        falloff: 50.0,
        ..Viewer::default()
    });
    let mut server = Session::<u64>::new(cfg.clone());
    cfg.viewer = None;
    let mut client = Session::<u64>::new(cfg);
    let mut map = InterestMap::<u64>::new();
    let n = 600u64;
    for i in 0..n {
        map.set_pos(&i, [i as f32, 0.0, 0.0]);
    }
    let mut down = Link::new(5, 0.05, 0.0, 15_000, 10_000);
    let mut up = Link::new(6, 0.05, 0.0, 15_000, 10_000);
    let mut rng = Rng(9);
    let mut count: HashMap<u64, u32> = HashMap::new();
    let mut last_seen: HashMap<u64, u64> = HashMap::new();
    let (mut now, mut tick) = (0u64, 0u32);
    let mut out = Vec::new();
    for frame in 0..(10 * 60) {
        now += DT;
        tick += 1;
        server.set_tick(tick);
        // Everything moves every tick: far more than the budget carries.
        for i in 0..n {
            server.set(
                0,
                &i,
                &[
                    i as f64 + (frame as f64) * 0.01 + rng.unit() * 0.001,
                    0.0,
                    0.0,
                ],
            );
        }
        if frame % 6 == 0 {
            server.update_interest(&map);
        }
        up.recv(now, |b| {
            let _ = server.receive(b, now, nop4, nop3);
        });
        down.recv(now, |b| {
            let _ = client.receive(
                b,
                now,
                |_, k, _, _, _| {
                    *count.entry(*k).or_default() += 1;
                    last_seen.insert(*k, now);
                },
                nop3,
            );
        });
        if server.build(now, &mut out) {
            assert!(out.len() <= 1200);
            down.send(now, &out);
        }
        if client.build(now, &mut out) {
            up.send(now, &out);
        }
    }
    let w1 = down.max_window_bytes(1_000_000);
    let w01 = down.max_window_bytes(100_000);
    assert!(w1 <= burst + rate, "1 s window {w1} over {}", burst + rate);
    assert!(
        w01 <= burst + rate / 10,
        "100 ms window {w01} over {}",
        burst + rate / 10
    );
    assert!(
        down.sent_bytes as f64 > 0.8 * (rate as f64 * 10.0),
        "the budget is used, sent only {}",
        down.sent_bytes
    );
    for i in 0..n {
        assert!(
            count.get(&i).copied().unwrap_or(0) >= 3,
            "entity {i} starved: {:?}",
            count.get(&i)
        );
        assert!(
            now - last_seen[&i] < 4_000_000,
            "entity {i} last heard {} us ago",
            now - last_seen[&i]
        );
    }
    let near: u32 = (0..50).map(|i| count[&i]).sum::<u32>() / 50;
    let far: u32 = (550..600).map(|i| count[&i]).sum::<u32>() / 50;
    assert!(
        near > far,
        "near entities are refreshed more often: near {near} far {far}"
    );
}

// --------------------------------------------------------- tick snapshots

#[test]
fn tick_interpolation_ignores_loss_jitter_reordering_and_resend_timing() {
    let schema = pos_schema();
    let mut cfg = SessionConfig::new(vec![GroupSpec::new(
        "pos",
        schema.clone(),
        Reliability::Lossy {
            max_sends: 2,
            refresh_us: 1_000_000,
        },
    )]);
    cfg.rate_bytes_per_s = 500_000;
    cfg.burst_bytes = 10_000;
    let mut server = Session::<u64>::new(cfg.clone());
    let mut client = Session::<u64>::new(cfg);
    let mut down = Link::new(21, 0.2, 0.1, 25_000, 40_000);
    let mut up = Link::new(22, 0.2, 0.0, 25_000, 40_000);
    let mut it = TickInterp::<u64>::new(
        schema,
        TickInterpConfig {
            tick_hz: 60.0,
            delay_ticks: 6.0,
            max_extrapolate_ticks: 2.0,
            ..Default::default()
        },
    );
    let speed = 5.0;
    let mut out = Vec::new();
    let (mut now, mut tick) = (0u64, 0u32);
    let (mut worst, mut samples, mut backwards) = (0.0f64, 0, 0);
    let mut prev = f64::MIN;
    for frame in 0..(8 * 120) {
        now += DT / 2; // 120 Hz frames; the server ticks every other one (60 Hz)
        if frame % 2 == 0 {
            tick += 1;
            server.set_tick(tick);
            for e in 0..5u64 {
                server.set(
                    0,
                    &e,
                    &[speed * tick as f64 / 60.0 + e as f64 * 10.0, 0.0, 0.0],
                );
            }
        }
        up.recv(now, |b| {
            let _ = server.receive(b, now, nop4, nop3);
        });
        down.recv(now, |b| {
            let _ = client.receive(b, now, |_, k, _, t, v| it.push(k, t, v), nop3);
        });
        if server.build(now, &mut out) {
            down.send(now, &out);
        }
        if client.build(now, &mut out) {
            up.send(now, &out);
        }
        let warm = frame > 120;
        let mut shown = None;
        it.evaluate(now, |k, v, _| {
            if *k == 2 {
                shown = Some(v[0]);
            }
        });
        if let (Some(x), true) = (shown, warm) {
            // Linear motion: interpolating across a lost sample is exact.
            let want = speed * it.render_tick() / 60.0 + 20.0;
            worst = worst.max((x - want).abs());
            samples += 1;
            if x < prev - 1e-9 {
                backwards += 1;
            }
            prev = x;
        }
    }
    assert!(samples > 400, "{samples} samples");
    assert_eq!(backwards, 0, "never moves backwards");
    assert!(worst < 0.02, "worst deviation from the true path {worst}");
}

#[test]
fn extrapolation_is_capped_and_an_idle_entity_settles_exactly() {
    let schema = pos_schema();
    let mut it = TickInterp::<u64>::new(
        schema,
        TickInterpConfig {
            tick_hz: 60.0,
            delay_ticks: 0.0,
            max_extrapolate_ticks: 2.0,
            hold_ticks: 10.0,
            ..Default::default()
        },
    );
    it.push(&1, 0, &[0.0, 0.0, 0.0]);
    it.push(&1, 1, &[1.0, 0.0, 0.0]);
    let mut last = 0.0;
    let mut settled = false;
    let mut peak = 0.0f64;
    for k in 1..200u64 {
        it.evaluate(k * DT, |_, v, s| {
            last = v[0];
            peak = peak.max(v[0]);
            settled |= s;
        });
    }
    assert!(
        peak <= 3.0 + 1e-9,
        "extrapolation stays within 2 ticks past the newest sample, peak {peak}"
    );
    assert!(
        settled && last == 1.0,
        "settles exactly on the newest sample: {last}"
    );
    assert_eq!(it.active(), 0);
}

// ------------------------------------------------------------- prediction

struct Mover;
impl Simulation for Mover {
    type Input = (i8, i8);
    fn step(&self, s: &mut [f64], i: &(i8, i8)) {
        s[0] += f64::from(i.0) * 0.05;
        s[1] += f64::from(i.1) * 0.05;
    }
}

struct PredictionRun {
    max_err_when_exact: f64,
    final_visual_err: f64,
    max_frame_jump: f64,
    stats: PredictStats,
}

/// A server and a predicting client over a lossy link. `push` is a hidden
/// force (server ticks `from..to`) the client's model does not know about.
fn run_prediction(seed: u64, loss: f64, push: Option<(u32, u32)>) -> PredictionRun {
    let schema = Schema::new(vec![Lane::linear(1.0 / 4096.0), Lane::linear(1.0 / 4096.0)]);
    let mut cfg = SessionConfig::new(vec![GroupSpec::new(
        "me",
        schema,
        Reliability::Lossy {
            max_sends: 1,
            refresh_us: 500_000,
        },
    )]);
    cfg.rate_bytes_per_s = 200_000;
    cfg.burst_bytes = 8_000;
    let mut server = Session::<u64>::new(cfg.clone());
    let mut client = Session::<u64>::new(cfg);
    let mut s2c = Link::new(seed * 3, loss, 0.05, 30_000, 30_000);
    let mut c2s = Link::new(seed * 5, loss, 0.05, 30_000, 30_000);
    let mut pred = Predictor::new(
        Mover,
        &[0.0, 0.0],
        PredictConfig {
            deadband: 0.002,
            smooth_half_life_s: 0.1,
            snap_distance: 10.0,
            ..Default::default()
        },
    );
    let mut server_state = [0.0f64, 0.0];
    let mut rng = Rng(seed);
    let (mut now, mut tick) = (0u64, 0u32);
    let mut out = Vec::new();
    let mut latest: Option<(u32, Vec<f64>)> = None;
    let (mut max_exact, mut max_jump) = (0.0f64, 0.0f64);
    let mut prev_vis = [0.0f64; 2];
    let mut vis = [0.0f64; 2];
    let total = 12 * 60u32;
    for _ in 0..(total + 240) {
        now += DT;
        tick += 1;
        let input: (i8, i8) = if tick <= total {
            (
                ((tick / 40) % 3) as i8 - 1,
                (((tick / 55) % 3) as i8 - 1) * if rng.unit() < 0.02 { -1 } else { 1 },
            )
        } else {
            (0, 0)
        };
        pred.apply_input(tick, input);
        client.push_input(tick, &[input.0 as u8, input.1 as u8]);
        for (_, b) in server.take_inputs() {
            Mover.step(&mut server_state, &(b[0] as i8, b[1] as i8));
        }
        if let Some((a, b)) = push {
            if tick >= a && tick < b {
                server_state[0] += 0.02;
            }
        }
        server.set_tick(tick);
        server.set(0, &1, &server_state);
        c2s.recv(now, |b| {
            let _ = server.receive(b, now, nop4, nop3);
        });
        s2c.recv(now, |b| {
            let _ = client.receive(
                b,
                now,
                |_, _, _, t, v| {
                    if latest.as_ref().is_none_or(|(lt, _)| t >= *lt) {
                        latest = Some((t, v.to_vec()));
                    }
                },
                nop3,
            );
            if let Some((_, v)) = latest.take() {
                pred.reconcile(client.last_datagram_input_ack(), &v);
            }
        });
        if server.build(now, &mut out) {
            s2c.send(now, &out);
        }
        if client.build(now, &mut out) {
            c2s.send(now, &out);
        }
        pred.smooth(DT as f64 / 1e6);
        pred.visual(&mut vis);
        max_jump =
            max_jump.max(((vis[0] - prev_vis[0]).powi(2) + (vis[1] - prev_vis[1]).powi(2)).sqrt());
        prev_vis = vis;
        if push.is_none() && tick > 120 {
            max_exact = max_exact.max(pred.stats().last_error);
        }
    }
    PredictionRun {
        max_err_when_exact: max_exact,
        final_visual_err: pred.visual_error(),
        max_frame_jump: max_jump,
        stats: pred.stats(),
    }
}

#[test]
fn prediction_agrees_with_the_server_when_the_model_is_right() {
    for (seed, loss) in [(1u64, 0.0), (2, 0.1), (3, 0.25)] {
        let r = run_prediction(seed, loss, None);
        assert!(
            r.stats.reconciles > 100,
            "seed {seed}: {} reconciles",
            r.stats.reconciles
        );
        assert!(
            r.max_err_when_exact < 1e-3,
            "seed {seed} loss {loss}: error {}",
            r.max_err_when_exact
        );
        assert_eq!(r.stats.snaps, 0);
        assert!(
            r.max_frame_jump < 0.075,
            "seed {seed}: visual jump {}",
            r.max_frame_jump
        );
    }
}

#[test]
fn a_server_correction_is_replayed_then_smoothed_and_the_error_converges() {
    for (seed, loss) in [(4u64, 0.0), (5, 0.1), (6, 0.2)] {
        let r = run_prediction(seed, loss, Some((200, 260)));
        assert!(r.stats.corrections > 0, "the hidden force must be noticed");
        assert!(r.stats.max_error > 0.02, "max error {}", r.stats.max_error);
        assert!(
            r.final_visual_err < 1e-3,
            "seed {seed}: visual error left {}",
            r.final_visual_err
        );
        assert_eq!(r.stats.snaps, 0);
        assert!(
            r.max_frame_jump < 0.1,
            "seed {seed}: visual jump {}",
            r.max_frame_jump
        );
        assert_eq!(r.stats.history_overflow, 0);
    }
}

#[test]
fn a_large_error_snaps_and_history_is_bounded() {
    struct Slide;
    impl Simulation for Slide {
        type Input = i32;
        fn step(&self, s: &mut [f64], i: &i32) {
            s[0] += f64::from(*i);
        }
    }
    let mut p = Predictor::new(
        Slide,
        &[0.0],
        PredictConfig {
            max_history: 8,
            snap_distance: 5.0,
            ..Default::default()
        },
    );
    for t in 1..=100u32 {
        p.apply_input(t, 1);
    }
    assert_eq!(p.unacked(), 8);
    assert_eq!(p.stats().history_overflow, 92);
    p.reconcile(95, &[1000.0]); // teleport
    assert_eq!(p.stats().snaps, 1);
    assert_eq!(p.visual_error(), 0.0);
    let mut v = [0.0];
    p.visual(&mut v);
    assert_eq!(v[0], 1005.0, "server state plus the 5 inputs after 95");
    p.reconcile(90, &[0.0]); // a stale acknowledgement is ignored
    assert_eq!(p.stats().reconciles, 1);
}

// ------------------------------------------------------ per-property policy

#[test]
fn lossy_lanes_do_not_resend_and_reliable_lanes_always_land() {
    let pos = pos_schema();
    let health = Schema::new(vec![Lane::linear(1.0)]);
    let mut cfg = SessionConfig::new(vec![
        GroupSpec::new(
            "pos",
            pos,
            Reliability::Lossy {
                max_sends: 1,
                refresh_us: 400_000,
            },
        ),
        GroupSpec::new("health", health, Reliability::Reliable),
    ]);
    cfg.rate_bytes_per_s = 400_000;
    cfg.burst_bytes = 20_000;
    let mut server = Session::<u64>::new(cfg.clone());
    let mut client = Session::<u64>::new(cfg);
    let mut down = Link::new(3, 0.3, 0.0, 20_000, 20_000);
    let mut up = Link::new(4, 0.3, 0.0, 20_000, 20_000);
    let n = 50u64;
    for i in 0..n {
        server.set(0, &i, &[i as f64, 1.0, 2.0]);
        server.set(1, &i, &[100.0 + i as f64]);
    }
    let mut got_pos: HashMap<u64, Vec<f64>> = HashMap::new();
    let mut got_hp: HashMap<u64, Vec<f64>> = HashMap::new();
    let (mut now, mut out) = (0u64, Vec::new());
    let mut hp_done = false;
    for _ in 0..(5 * 60) {
        now += DT;
        up.recv(now, |b| {
            let _ = server.receive(b, now, nop4, nop3);
        });
        down.recv(now, |b| {
            let _ = client.receive(
                b,
                now,
                |g, k, _, _, v| {
                    if g == 0 {
                        got_pos.insert(*k, v.to_vec());
                    } else {
                        got_hp.insert(*k, v.to_vec());
                    }
                },
                nop3,
            );
        });
        if server.build(now, &mut out) {
            down.send(now, &out);
        }
        if client.build(now, &mut out) {
            up.send(now, &out);
        }
        hp_done |= got_hp.len() == n as usize && (0..n).all(|i| got_hp[&i][0] == 100.0 + i as f64);
    }
    assert!(hp_done, "reliable health must arrive for all at 30% loss");
    assert_eq!(
        server.group(1).tx.pending(),
        0,
        "reliable values are acknowledged"
    );
    // A 5 s run at a 0.4 s refresh: at most ~13 sends per entity, no resend-until-acked traffic.
    let lossy_entries = server.group(0).tx.stats().entries;
    assert!(
        lossy_entries <= n * 14,
        "lossy sent {lossy_entries} entries"
    );
    let exact = (0..n)
        .filter(|i| got_pos.get(i).is_some_and(|v| v[0] == *i as f64))
        .count();
    assert!(
        exact >= n as usize - 1,
        "{exact}/{n} lossy values exact after 5 s of refreshes"
    );
}

#[test]
fn quantisation_is_per_lane_and_per_group() {
    let mut a = StateSender::<u64>::new(Schema::new(vec![Lane::linear(0.5)]));
    let mut b = StateSender::<u64>::new(Schema::new(vec![Lane::linear(1.0 / 4096.0)]));
    a.set(&1, &[1234.567]);
    b.set(&1, &[1234.567]);
    let (mut fa, mut fb) = (Vec::new(), Vec::new());
    assert!(a.build(0, (0, 0), false, 100, &mut fa, |_| true));
    assert!(b.build(0, (0, 0), false, 100, &mut fb, |_| true));
    assert!(
        fa.len() < fb.len(),
        "coarse {} < fine {}",
        fa.len(),
        fb.len()
    );
}

// --------------------------------------------------------------- fields

#[test]
fn a_changed_letter_in_a_long_string_costs_a_few_bytes() {
    let mut cfg = SessionConfig::new(vec![GroupSpec::new(
        "pos",
        pos_schema(),
        Reliability::Reliable,
    )]);
    cfg.fields = true;
    let mut a = Session::<u64>::new(cfg.clone());
    let mut b = Session::<u64>::new(cfg);
    let name = b"assets/characters/hero/skin_variant_forest_green.mat";
    a.set_field(&7, 1, name);
    let (mut out, mut back) = (Vec::new(), Vec::new());
    assert!(a.build(0, &mut out));
    let first = out.len();
    b.receive(&out, 1, nop4, nop3).unwrap();
    assert!(b.build(2, &mut back), "the ack goes back");
    a.receive(&back, 3, nop4, nop3).unwrap();
    let mut edited = name.to_vec();
    edited[30] = b'X';
    a.set_field(&7, 1, &edited);
    assert!(a.build(100_000, &mut out));
    assert!(
        out.len() < first / 2,
        "delta frame {} vs full {}",
        out.len(),
        first
    );
    assert!(
        out.len() < 24,
        "a one letter edit costs {} bytes",
        out.len()
    );
    let mut seen = Vec::new();
    b.receive(&out, 100_001, nop4, |k, f, v| {
        seen.push((*k, f, v.to_vec()))
    })
    .unwrap();
    assert_eq!(seen, vec![(7, 1, edited.clone())]);
    assert_eq!(b.field_value(&7, 1), Some(edited.as_slice()));
}

#[test]
fn fields_converge_under_loss_with_random_edits() {
    for seed in 1..=5u64 {
        let mut cfg = SessionConfig::new(vec![GroupSpec::new(
            "pos",
            pos_schema(),
            Reliability::Reliable,
        )]);
        cfg.fields = true;
        cfg.rate_bytes_per_s = 100_000;
        cfg.burst_bytes = 6_000;
        let mut a = Session::<String>::new(cfg.clone());
        let mut b = Session::<String>::new(cfg);
        let mut down = Link::new(seed, 0.1 * seed as f64, 0.1, 20_000, 40_000);
        let mut up = Link::new(seed + 100, 0.1 * seed as f64, 0.1, 20_000, 40_000);
        let mut rng = Rng(seed * 13 + 1);
        let mut truth: HashMap<(String, u8), Vec<u8>> = HashMap::new();
        let (mut now, mut out) = (0u64, Vec::new());
        let nop4s = |_: usize, _: &String, _: u64, _: u32, _: &[f64]| {};
        let nop3s = |_: &String, _: u8, _: &[u8]| {};
        for frame in 0..(10 * 60) {
            now += DT;
            if frame < 6 * 60 {
                for _ in 0..4 {
                    let k = format!("entity-{}", rng.next() % 40);
                    let f = (rng.next() % 3) as u8;
                    let cur = truth.entry((k.clone(), f)).or_insert_with(|| {
                        format!("initial value of {k} field {f} padded padded").into_bytes()
                    });
                    let len = cur.len();
                    match rng.next() % 4 {
                        0 => {
                            let i = (rng.next() as usize) % len;
                            cur[i] = b'a' + (rng.next() % 26) as u8;
                        }
                        1 => cur.extend_from_slice(b"+"),
                        2 if len > 2 => {
                            cur.remove(0);
                        }
                        _ => cur.insert(len / 2, b'#'),
                    }
                    a.set_field(&k, f, cur);
                }
            }
            up.recv(now, |x| {
                let _ = a.receive(x, now, nop4s, nop3s);
            });
            down.recv(now, |x| {
                let _ = b.receive(x, now, nop4s, nop3s);
            });
            if a.build(now, &mut out) {
                down.send(now, &out);
            }
            if b.build(now, &mut out) {
                up.send(now, &out);
            }
        }
        for ((k, f), v) in &truth {
            assert_eq!(
                b.field_value(k, *f),
                Some(v.as_slice()),
                "seed {seed} {k} field {f}"
            );
        }
        let st = a.field_stats().unwrap();
        assert!(
            st.bytes < st.full_bytes,
            "deltas must beat full values: {} vs {}",
            st.bytes,
            st.full_bytes
        );
    }
}

#[test]
fn session_and_field_decoders_never_panic() {
    let mut cfg = SessionConfig::new(vec![GroupSpec::new(
        "pos",
        pos_schema(),
        Reliability::Reliable,
    )]);
    cfg.fields = true;
    let mut rx = Session::<String>::new(cfg.clone());
    let nop4s = |_: usize, _: &String, _: u64, _: u32, _: &[f64]| {};
    let nop3s = |_: &String, _: u8, _: &[u8]| {};
    let mut rng = Rng(77);
    for _ in 0..30_000 {
        let n = (rng.next() % 200) as usize;
        let mut b: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
        if !b.is_empty() && rng.unit() < 0.8 {
            b[0] = if rng.unit() < 0.5 { 0xA3 } else { 0xA2 };
        }
        let _ = rx.receive(&b, 0, nop4s, nop3s);
    }
    let mut tx = Session::<String>::new(cfg);
    tx.set(0, &"object-a".to_string(), &[1.0, 2.0, 3.0]);
    tx.set_field(&"object-a".to_string(), 3, b"hello world, a name");
    tx.push_input(5, &[1, 2, 3]);
    let mut frame = Vec::new();
    assert!(tx.build(10, &mut frame));
    for cut in 0..frame.len() {
        let _ = rx.receive(&frame[..cut], 0, nop4s, nop3s);
    }
    for i in 0..frame.len() {
        for flip in [0x01u8, 0x80, 0xff] {
            let mut m = frame.clone();
            m[i] ^= flip;
            let _ = rx.receive(&m, 0, nop4s, nop3s);
        }
    }
    // A field frame on its own, too.
    let mut fr = FieldReceiver::<u64>::new();
    let mut fs = FieldSender::<u64>::new();
    fs.set(&1, 0, b"abcdef");
    struct All;
    impl Select<u64> for All {
        fn allow(&mut self, _: &u64) -> bool {
            true
        }
    }
    let mut f = Vec::new();
    assert!(fs.build_with(0, (0, 0), false, 200, &mut f, &mut All));
    for cut in 0..f.len() {
        let _ = fr.receive(&f[..cut], |_, _, _| {});
    }
}

// ----------------------------------------------------------- everything

#[test]
fn a_soak_of_everything_converges_stays_in_budget_and_in_interest() {
    for seed in 1..=4u64 {
        let pos = pos_schema();
        let hp = Schema::new(vec![Lane::linear(1.0)]);
        let (rate, burst) = (60_000u64, 4_000u64);
        let mk = |viewer: Option<Viewer>, peer| {
            let mut cfg = SessionConfig::new(vec![
                GroupSpec {
                    min_share: 0.2,
                    ..GroupSpec::new("hp", hp.clone(), Reliability::Reliable)
                },
                GroupSpec::new(
                    "pos",
                    pos.clone(),
                    Reliability::Lossy {
                        max_sends: 2,
                        refresh_us: 600_000,
                    },
                ),
            ]);
            cfg.fields = true;
            cfg.rate_bytes_per_s = rate;
            cfg.burst_bytes = burst;
            cfg.peer = peer;
            cfg.viewer = viewer;
            Session::<u64>::new(cfg)
        };
        let vw = |x: f32| Viewer {
            pos: [x, 0.0, 0.0],
            enter_radius: 120.0,
            exit_radius: 140.0,
            ..Viewer::default()
        };
        let mut servers: Vec<Session<u64>> =
            (0..3).map(|p| mk(Some(vw(p as f32 * 150.0)), p)).collect();
        let mut clients: Vec<Session<u64>> = (0..3).map(|p| mk(None, p)).collect();
        let mut down: Vec<Link> = (0..3)
            .map(|p| Link::new(seed * 9 + p, 0.12, 0.05, 25_000, 35_000))
            .collect();
        let mut up: Vec<Link> = (0..3)
            .map(|p| Link::new(seed * 19 + p, 0.12, 0.05, 25_000, 35_000))
            .collect();
        let mut map = InterestMap::<u64>::new();
        let n = 200u64;
        let mut tpos: HashMap<u64, [f64; 3]> = HashMap::new();
        let mut thp: HashMap<u64, f64> = HashMap::new();
        let mut tname: HashMap<u64, Vec<u8>> = HashMap::new();
        for i in 0..n {
            tpos.insert(i, [i as f64 * 2.0, 0.0, 0.0]);
            map.set_pos(&i, [i as f32 * 2.0, 0.0, 0.0]);
            thp.insert(i, 100.0);
            tname.insert(i, format!("npc-{i}").into_bytes());
        }
        let mut rng = Rng(seed * 101);
        let mut got_pos: Vec<HashMap<u64, Vec<f64>>> = vec![HashMap::new(); 3];
        let mut got_hp: Vec<HashMap<u64, Vec<f64>>> = vec![HashMap::new(); 3];
        let mut ever: Vec<HashSet<u64>> = vec![HashSet::new(); 3];
        let (mut now, mut out, mut tick) = (0u64, Vec::new(), 0u32);
        for frame in 0..(12 * 60) {
            now += DT;
            tick += 1;
            for s in servers.iter_mut() {
                s.set_tick(tick);
            }
            if frame == 0 {
                for i in 0..n {
                    for s in servers.iter_mut() {
                        s.set(0, &i, &[thp[&i]]);
                        s.set(1, &i, &tpos[&i]);
                        s.set_field(&i, 0, &tname[&i]);
                    }
                }
            }
            if frame < 7 * 60 {
                for i in 0..n {
                    if rng.unit() < 0.4 {
                        let t = tpos.get_mut(&i).unwrap();
                        t[0] += (rng.unit() - 0.5) * 0.3;
                        t[1] += (rng.unit() - 0.5) * 0.1;
                        map.set_pos(&i, [t[0] as f32, t[1] as f32, 0.0]);
                        for s in servers.iter_mut() {
                            s.set(1, &i, t);
                        }
                    }
                    if rng.unit() < 0.01 {
                        let h = thp.get_mut(&i).unwrap();
                        *h = (*h - 7.0).max(0.0);
                        for s in servers.iter_mut() {
                            s.set(0, &i, &[*h]);
                        }
                    }
                    if rng.unit() < 0.003 {
                        let nm = tname.get_mut(&i).unwrap();
                        nm.push(b'!');
                        for s in servers.iter_mut() {
                            s.set_field(&i, 0, nm);
                        }
                    }
                }
            }
            if frame % 5 == 0 {
                for (p, s) in servers.iter_mut().enumerate() {
                    s.update_interest(&map);
                    for k in 0..n {
                        if s.interest().unwrap().relevant(&k) {
                            ever[p].insert(k);
                        }
                    }
                }
            }
            for p in 0..3 {
                let (gp, gh) = (&mut got_pos[p], &mut got_hp[p]);
                let cl = &mut clients[p];
                down[p].recv(now, |b| {
                    let _ = cl.receive(
                        b,
                        now,
                        |g, k, _, _, v| {
                            if g == 1 {
                                gp.insert(*k, v.to_vec());
                            } else {
                                gh.insert(*k, v.to_vec());
                            }
                        },
                        nop3,
                    );
                });
                let sv = &mut servers[p];
                up[p].recv(now, |b| {
                    let _ = sv.receive(b, now, nop4, nop3);
                });
                if servers[p].build(now, &mut out) {
                    assert!(out.len() <= 1200);
                    down[p].send(now, &out);
                }
                if clients[p].build(now, &mut out) {
                    up[p].send(now, &out);
                }
            }
        }
        for p in 0..3 {
            for k in got_pos[p].keys().chain(got_hp[p].keys()) {
                assert!(
                    ever[p].contains(k),
                    "seed {seed} peer {p}: entity {k} outside interest"
                );
            }
            let i = servers[p].interest().unwrap();
            let rel: Vec<u64> = (0..n).filter(|k| i.relevant(k)).collect();
            assert!(!rel.is_empty() && (rel.len() as u64) < n);
            for k in rel {
                assert_eq!(
                    got_hp[p].get(&k).map(|v| v[0]),
                    Some(thp[&k]),
                    "seed {seed} peer {p} hp {k}"
                );
                assert_eq!(
                    got_pos[p].get(&k),
                    Some(&quantised(&pos, &tpos[&k])),
                    "seed {seed} peer {p} pos {k}"
                );
                assert_eq!(
                    clients[p].field_value(&k, 0),
                    Some(tname[&k].as_slice()),
                    "seed {seed} peer {p} name {k}"
                );
            }
            let w = down[p].max_window_bytes(1_000_000);
            assert!(w <= burst + rate, "seed {seed} peer {p}: 1 s window {w}");
        }
    }
}
