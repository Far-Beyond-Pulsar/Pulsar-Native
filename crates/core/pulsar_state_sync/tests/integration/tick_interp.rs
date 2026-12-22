//! Interpolation by server tick, over a link that loses, delays and reorders.

use crate::common::Link;
use pulsar_state_sync::*;

fn pos_schema() -> std::sync::Arc<Schema> {
    Schema::new(vec![Lane::linear(1.0 / 1024.0); 3])
}

const DT: u64 = 16_667;

#[test]
fn tick_interpolation_ignores_loss_jitter_reordering_and_resend_timing() {
    let schema = pos_schema();
    let mut server = Endpoint::<u64>::new(schema.clone());
    let mut client = Endpoint::<u64>::new(schema.clone());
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
            server.tx.set_tick(tick);
            for e in 0..5u64 {
                server.tx.set(
                    &e,
                    &[speed * tick as f64 / 60.0 + e as f64 * 10.0, 0.0, 0.0],
                );
            }
        }
        up.recv(now, |b| {
            let _ = server.receive(b, now, |_, _, _| {});
        });
        down.recv(now, |b| {
            let _ = client.receive_ticked(b, now, |k, _, t, v| it.push(k, t, v));
        });
        if server.build(now, 1200, &mut out, |_| true) {
            down.send(now, &out);
        }
        if client.build(now, 1200, &mut out, |_| true) {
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
