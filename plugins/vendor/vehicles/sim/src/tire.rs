//! What a tire holds.
//!
//! Interface only (phase V2 builds it): until then every surface is
//! frictionless.

use glam::Vec2;

use crate::spec::{SurfaceIndex, TireSpec};

/// How a tire meets the ground during a step. Pairs are forwards and to the
/// right of the wheel, along the ground.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Patch {
    /// What presses it on the ground, N.
    pub load: f32,
    pub surface: SurfaceIndex,
    /// How fast the wheel's place on the body moves over the ground, m/s.
    pub velocity: Vec2,
    /// How easily a push there moves the body that way, 1/kg.
    pub inverse_mass: Vec2,
    /// How long the body will feel the force, seconds: the whole step, of
    /// which [`advance`] solves a part at a time.
    pub seconds: f32,
}

/// The force on the body, and how the tire comes to it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TireForce {
    /// N, forwards and to the right.
    pub force: Vec2,
    /// How much more the tire pushes forwards for a faster tread, N per m/s,
    /// never negative: what keeps [`crate::wheel::spin`] stable.
    pub slope: f32,
    /// [`crate::WheelReadout::slip`].
    pub slip: f32,
    /// [`crate::WheelReadout::slip_angle`].
    pub slip_angle: f32,
    /// [`crate::WheelReadout::grip_used`].
    pub grip_used: f32,
    /// [`crate::WheelReadout::skid_speed`].
    pub skid_speed: f32,
}

/// Drags the tread along for `seconds` and answers with the force.
/// `tread_speed` is the wheel's speed times its radius, m/s; `stretch` is
/// [`crate::state::WheelState::stretch`].
pub fn advance(
    _tire: &TireSpec,
    _patch: &Patch,
    _tread_speed: f32,
    _seconds: f32,
    _stretch: &mut Vec2,
) -> TireForce {
    TireForce::default()
}

/// The force of a tire that has rolled at one slip and slip angle for long,
/// N, forwards and to the right: the curves an editor draws. [`advance`]
/// comes to the same.
pub fn steady(
    _tire: &TireSpec,
    _surface: SurfaceIndex,
    _load: f32,
    _slip: f32,
    _slip_angle: f32,
) -> Vec2 {
    Vec2::ZERO
}

/// The torque that slows a rolling wheel of `radius`, N m, not negative:
/// rolling resistance and what the surface takes to push aside at `speed`
/// m/s.
pub fn rolling_torque(
    _tire: &TireSpec,
    _surface: SurfaceIndex,
    _load: f32,
    _speed: f32,
    _radius: f32,
) -> f32 {
    0.0
}
