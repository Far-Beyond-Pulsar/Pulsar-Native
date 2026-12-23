//! Gears, when they change, and the clutch that opens for it.
//!
//! Interface only (phase V3 builds it): until then it stays in neutral.

use crate::spec::{DriveSpec, GearboxSpec};
use crate::state::{Controls, GearState};

/// What a gearbox goes by when it picks a gear.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Driving {
    /// Of the engine, rad/s.
    pub engine_speed: f32,
    /// The driven wheels' mean, by their share of the torque, rad/s.
    pub wheel_speed: f32,
    /// Of the vehicle along its own forward, m/s.
    pub forward_speed: f32,
    /// A driven wheel spins: its speed says nothing about the vehicle's.
    pub spinning: bool,
}

/// Follows the lever once a step of `seconds`: picks the gear, times the
/// shift, and closes or opens the clutch ([`GearState::engaged`]), pedal
/// included.
pub fn advance(
    _drive: &DriveSpec,
    _controls: &Controls,
    _driving: &Driving,
    _seconds: f32,
    _state: &mut GearState,
) {
}

/// Turns of the engine for one of the wheels in `gear`, negative for reverse;
/// 0 in neutral and for a gear there is not.
pub fn ratio(gearbox: &GearboxSpec, gear: i8) -> f32 {
    let place = usize::from(gear.unsigned_abs());
    let (gears, way) = if gear < 0 {
        (&gearbox.reverse, -1.0)
    } else {
        (&gearbox.forward, 1.0)
    };
    let gear = place.checked_sub(1).and_then(|place| gears.get(place));
    gear.map_or(0.0, |ratio| way * ratio * gearbox.final_ratio)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample;

    #[test]
    fn a_gear_has_a_ratio_and_neutral_has_none() {
        let gearbox = sample::hatchback().drive.unwrap().gearbox;
        let ratios = [-2, -1, 0, 1, 5, 6].map(|gear| ratio(&gearbox, gear));
        assert_eq!(ratios, [0.0, -3.3 * 4.1, 0.0, 3.6 * 4.1, 0.82 * 4.1, 0.0]);
    }
}
