//! What an engine or a motor puts out.
//!
//! Interface only (phase V3 builds it): until then it starts and gives
//! nothing.

use std::f32::consts::TAU;

use crate::spec::EngineSpec;
use crate::state::{EngineMode, EngineState};

/// Radians per second.
pub fn from_rpm(rpm: f32) -> f32 {
    rpm * TAU / 60.0
}

/// Turns per minute.
pub fn to_rpm(speed: f32) -> f32 {
    speed * 60.0 / TAU
}

/// Follows the key once a step: started, turned off, stalled, and off again
/// before the next start ([`EngineMode`]).
pub fn switch(_engine: &EngineSpec, on: bool, state: &mut EngineState) {
    state.mode = if on {
        EngineMode::Running
    } else {
        EngineMode::Off
    };
}

/// How far the throttle really opens at `pedal`: kept above idle, closed past
/// the limit and while the engine is not running. 0 to 1.
pub fn throttle(_engine: &EngineSpec, _state: &EngineState, _pedal: f32) -> f32 {
    0.0
}

/// The torque at the crankshaft, N m; negative while the engine brakes.
pub fn torque(_engine: &EngineSpec, _state: &EngineState, _throttle: f32) -> f32 {
    0.0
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
