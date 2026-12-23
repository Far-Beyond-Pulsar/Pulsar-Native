//! Pedal, handbrake and hold.

use crate::spec::AxleSpec;
use crate::state::Controls;

/// The most each wheel's brake on `axle` holds, N m, before ABS. `hold`: the
/// vehicle keeps itself from rolling away ([`crate::assist::holds`]).
pub fn torque(axle: &AxleSpec, controls: &Controls, hold: bool) -> f32 {
    let pedal = if hold { 1.0 } else { controls.brake };
    axle.brake_torque * pedal + axle.handbrake_torque * controls.handbrake
}
