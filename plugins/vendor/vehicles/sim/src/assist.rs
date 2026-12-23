//! ABS, traction control and hold.
//!
//! Interface only (phase V3 builds it): until then nobody helps.

use crate::spec::VehicleSpec;
use crate::state::{BodyMotion, Controls};
use crate::tire::TireForce;

/// How far ABS lets go of a brake, 0 to 1, given how far it had
/// ([`crate::state::WheelState::released`]): open once the wheel brakes past
/// its tire's `peak_slip`, closed again below it. Off when slow, where a
/// locked wheel stops the vehicle anyway.
pub fn abs(
    _peak_slip: f32,
    _tire: &TireForce,
    _forward_speed: f32,
    _released: f32,
    _seconds: f32,
) -> f32 {
    0.0
}

/// The share of the pedal traction control leaves, 0 to 1: less the further a
/// driven wheel spins past its peak. `tires` by wheel.
pub fn traction(_spec: &VehicleSpec, _tires: &[TireForce]) -> f32 {
    1.0
}

/// Whether the vehicle holds its own brakes: it stands and nobody touches a
/// pedal.
pub fn holds(_controls: &Controls, _body: &BodyMotion) -> bool {
    false
}
