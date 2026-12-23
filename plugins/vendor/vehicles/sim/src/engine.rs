//! What an engine or a motor puts out.
//!
//! `T = throttle * T_full(n) - (1 - throttle) * T_drag(n)`: the usual
//! mean-value engine, its full-load curve and a friction and pumping loss that
//! fades as the throttle opens.

use std::f32::consts::TAU;

use crate::spec::EngineSpec;
use crate::state::{EngineMode, EngineState};

/// How hard the idle controller opens the throttle: the share of it for a
/// speed short of idle by the whole idle speed.
const IDLE_GAIN: f32 = 4.0;

/// The limiter fades the fuel out over this share of the limit, below it.
const LIMITER_BAND: f32 = 0.02;

/// The largest torque counted, N m: far past any engine, so that absurd
/// curves stay finite.
pub(crate) const MOST_TORQUE: f32 = 1.0e7;

/// Radians per second.
pub fn from_rpm(rpm: f32) -> f32 {
    rpm * TAU / 60.0
}

/// Turns per minute.
pub fn to_rpm(speed: f32) -> f32 {
    speed * 60.0 / TAU
}

/// Full-load torque and drag at `speed`, both not negative.
pub(crate) fn curves(engine: &EngineSpec, speed: f32) -> (f32, f32) {
    let tidy = |torque: f32| {
        if torque.is_finite() {
            torque.clamp(0.0, MOST_TORQUE)
        } else {
            0.0
        }
    };
    (tidy(engine.torque.at(speed)), tidy(engine.drag.at(speed)))
}

/// Follows the key once a step: started, turned off, stalled, and off again
/// before the next start ([`EngineMode`]). A started engine is at its idle
/// speed: the starter motor is not simulated.
pub fn switch(engine: &EngineSpec, on: bool, state: &mut EngineState) {
    match (on, state.mode) {
        (false, _) => state.mode = EngineMode::Off,
        (true, EngineMode::Off) => {
            state.mode = EngineMode::Running;
            state.speed = state
                .speed
                .max(engine.idle.max(engine.stall).min(engine.limit));
        }
        (true, _) => {}
    }
}

/// How far the throttle really opens at `pedal`: on top of what holds idle, closed past
/// the limit and while the engine is not running. 0 to 1.
pub fn throttle(engine: &EngineSpec, state: &EngineState, pedal: f32) -> f32 {
    if state.mode != EngineMode::Running {
        return 0.0;
    }
    let mut open = if pedal.is_finite() {
        pedal.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if engine.idle > 0.0 {
        // The opening that makes no net torque at idle, plus a proportional
        // part for the speed that is missing.
        let (full, drag) = curves(engine, state.speed);
        let level = drag / (full + drag).max(1.0e-6);
        let short = (engine.idle - state.speed) / engine.idle;
        let hold = (level + IDLE_GAIN * short).clamp(0.0, 1.0);
        // The pedal adds to what holds idle, so no travel of it is dead.
        open = hold + open * (1.0 - hold);
    }
    let band = (LIMITER_BAND * engine.limit).max(1.0e-3);
    open * ((engine.limit - state.speed) / band).clamp(0.0, 1.0)
}

/// The torque at the crankshaft, N m; negative while the engine brakes.
pub fn torque(engine: &EngineSpec, state: &EngineState, throttle: f32) -> f32 {
    let (full, drag) = curves(engine, state.speed);
    let open = if state.mode == EngineMode::Running {
        throttle.clamp(0.0, 1.0)
    } else {
        0.0
    };
    // Friction does nothing to what stands still.
    let drag = if state.speed > 0.0 { drag } else { 0.0 };
    open * full - (1.0 - open) * drag
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rpm_and_back() {
        assert!((from_rpm(60.0) - TAU).abs() < 1.0e-6);
        assert!((to_rpm(from_rpm(6600.0)) - 6600.0).abs() < 1.0e-2);
    }
}
