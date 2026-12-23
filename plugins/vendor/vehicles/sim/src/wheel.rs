//! How fast a wheel spins.
//!
//! Interface only (phase V2 builds it): until then a wheel keeps its speed.

use crate::spec::WheelSpec;
use crate::tire::TireForce;

/// What turns a wheel, N m.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Torques {
    /// From the driveline, either way.
    pub drive: f32,
    /// The most the brakes hold, not negative.
    pub brake: f32,
    /// What slows it as it rolls ([`crate::tire::rolling_torque`]), not
    /// negative.
    pub rolling: f32,
}

/// The wheel's speed after `seconds`, rad/s: drive and tire first, then what
/// can only slow it ([`crate::coupling::hold`]).
pub fn spin(
    _wheel: &WheelSpec,
    speed: f32,
    _torques: Torques,
    _tire: &TireForce,
    _seconds: f32,
) -> f32 {
    speed
}
