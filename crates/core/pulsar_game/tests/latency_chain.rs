//! An input followed through a tick and a frame, on the probe's real stamps.
//!
//! The probe is one per process and every `TickLoop` reports to it, so this is
//! the only test in its binary: a tick of another test would take the input.

use pulsar_game::latency::{
    frame_presented, frame_stage, frame_started, note_input, summary, tick_done, tick_scripts_done,
    tick_started, tick_systems_done, FrameStage,
};
use std::time::Duration;

/// Follow one input that waits `wait_ms` for its tick and 2 ms for its frame.
fn follow_one(wait_ms: u64) {
    note_input();
    std::thread::sleep(Duration::from_millis(wait_ms));
    let tick = tick_started();
    tick_systems_done(tick);
    tick_scripts_done(tick);
    tick_done(tick);
    std::thread::sleep(Duration::from_millis(2));
    let frame = frame_started();
    frame_stage(frame, FrameStage::Sampled);
    frame_stage(frame, FrameStage::Prepared);
    frame_stage(frame, FrameStage::Rendered);
    frame_presented(frame);
}

/// The sample's stages add up to its total, and the chain restarts with the
/// next input.
#[test]
fn a_chain_is_followed_end_to_end() {
    assert!(summary().is_none(), "nothing was followed yet");
    follow_one(3);
    let (mean, _) = summary().expect("a sample was kept");
    assert!(mean.stage_ms[0] >= 3.0, "wait_for_tick {:?}", mean.stage_ms);
    assert!(
        mean.stage_ms[4] >= 2.0,
        "wait_for_frame {:?}",
        mean.stage_ms
    );
    let sum: f32 = mean.stage_ms.iter().sum();
    assert!((sum - mean.total).abs() < 0.05, "{sum} vs {}", mean.total);

    let longer = mean.stage_ms[0].ceil() as u64 + 5;
    follow_one(longer);
    let (_, worst) = summary().expect("both samples were kept");
    assert!(
        worst.stage_ms[0] >= longer as f32,
        "the second input was followed too: {:?}",
        worst.stage_ms
    );
}
