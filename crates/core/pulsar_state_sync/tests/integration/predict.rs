//! Prediction and reconciliation over a link that loses, delays and reorders.

use crate::common::{Link, Rng};
use pulsar_state_sync::*;

const DT: u64 = 16_667;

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
    let mut server = Endpoint::<u64>::new(schema.clone());
    let mut client = Endpoint::<u64>::new(schema);
    // The inputs the server did not acknowledge go with every datagram.
    let mut inputs: Vec<(u32, (i8, i8))> = Vec::new();
    let mut applied = 0u32;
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
        inputs.push((tick, input));
        let mut said = Vec::new();
        for (at, input) in &inputs {
            said.extend(at.to_le_bytes());
            said.extend([input.0 as u8, input.1 as u8]);
        }
        c2s.recv(now, |b| {
            let (acks, said) = b.split_at(1 + b[0] as usize);
            let _ = server.receive(&acks[1..], now, |_, _, _| {});
            for one in said.chunks_exact(6) {
                let at = u32::from_le_bytes([one[0], one[1], one[2], one[3]]);
                if at > applied {
                    applied = at;
                    Mover.step(&mut server_state, &(one[4] as i8, one[5] as i8));
                }
            }
        });
        if let Some((a, b)) = push {
            if tick >= a && tick < b {
                server_state[0] += 0.02;
            }
        }
        server.tx.set_tick(tick);
        server.tx.set(&1, &server_state);
        s2c.recv(now, |b| {
            let (head, frame) = b.split_at(4);
            let input_ack = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
            inputs.retain(|(at, _)| *at > input_ack);
            let _ = client.receive(frame, now, |_, _, v| pred.reconcile(input_ack, v));
        });
        if server.build(now, 1200, &mut out, |_| true) {
            s2c.send(now, &[&applied.to_le_bytes()[..], &out].concat());
        }
        if !client.build(now, 1200, &mut out, |_| true) {
            out.clear();
        }
        c2s.send(now, &[&[out.len() as u8], &out[..], &said].concat());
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
