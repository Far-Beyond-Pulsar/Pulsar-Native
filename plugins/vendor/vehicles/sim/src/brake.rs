//! Pedal, handbrake and hold.
//!
//! Interface only (phase V2 builds it): until then nothing brakes.

use crate::spec::AxleSpec;
use crate::state::Controls;

/// The most each wheel's brake on `axle` holds, N m, before ABS. `hold`: the
/// vehicle keeps itself from rolling away ([`crate::assist::holds`]).
pub fn torque(_axle: &AxleSpec, _controls: &Controls, _hold: bool) -> f32 {
    0.0
}
