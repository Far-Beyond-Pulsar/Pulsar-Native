//! How fast a wheel spins.

use crate::coupling::{self, Side};
use crate::spec::WheelSpec;
use crate::tire::TireForce;

/// Faster than this no wheel turns, rad/s.
const FASTEST: f32 = 1.0e4;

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
///
/// The tire's force is taken at the end of the part, `F + slope R dw`: the
/// slope adds to the inertia as `h R^2 slope`, which keeps a light wheel on a
/// stiff tire stable.
pub fn spin(
    wheel: &WheelSpec,
    speed: f32,
    torques: Torques,
    tire: &TireForce,
    seconds: f32,
) -> f32 {
    if !(seconds > 0.0) {
        return speed;
    }
    let inertia = wheel.inertia + seconds * wheel.radius * wheel.radius * tire.slope.max(0.0);
    let turning = torques.drive - tire.force.x * wheel.radius;
    let free = Side {
        speed: speed + seconds * turning / inertia,
        inertia,
        torque: 0.0,
    };
    let limit = torques.brake.max(0.0) + torques.rolling.max(0.0);
    let result = free.speed + seconds * coupling::hold(free, limit, seconds) / inertia;
    if result.is_finite() {
        result.clamp(-FASTEST, FASTEST)
    } else {
        0.0
    }
}
