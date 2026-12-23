//! From the steering wheel to each wheel's angle.
//!
//! Interface only (phase V2 builds it): until then every wheel points
//! forwards.

use crate::spec::{SteeringSpec, VehicleSpec};
use crate::state::BodyMotion;

/// The steering angle `seconds` after `angle`, radians, positive to the
/// right: towards `input` (-1 to 1) of the largest angle at this speed, as
/// fast as the wheels turn, with the counter-steering help.
pub fn advance(
    _steering: &SteeringSpec,
    _input: f32,
    _body: &BodyMotion,
    angle: f32,
    _seconds: f32,
) -> f32 {
    angle
}

/// The angle of wheel `index` at the steering angle `angle`, radians: its
/// axle's share, turned more on the inside of the bend.
pub fn wheel_angle(_spec: &VehicleSpec, _index: usize, _angle: f32) -> f32 {
    0.0
}
