//! Where each wheel touches the ground.
//!
//! Interface only (phase V2 builds it): until then no wheel finds ground.

use glam::Vec3;

use crate::spec::{SurfaceIndex, WheelSpec};
use crate::state::{BodyMotion, Probe, ProbeHit, ProbeShape};

/// A wheel on the ground. Places are from the centre of mass, everything in
/// world axes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Contact {
    pub point: Vec3,
    /// Out of the ground, one long.
    pub normal: Vec3,
    /// Where the wheel points, along the ground, one long.
    pub forward: Vec3,
    /// To its right, along the ground, one long.
    pub right: Vec3,
    /// Up the strut, one long.
    pub strut: Vec3,
    /// Of the spring, metres from full droop. More than `droop + bump` is
    /// into the bump stop.
    pub compression: f32,
    pub surface: SurfaceIndex,
    /// How fast the ground moves at the point, m/s.
    pub ground_velocity: Vec3,
    /// How easily a push along the normal moves the ground, 1/kg.
    pub ground_inverse_mass: f32,
}

/// Where to look for the ground under `wheel`, steered by `steer` radians:
/// from its centre at full bump, down the strut to full droop, and for a ray
/// its radius further.
pub fn probe(wheel: &WheelSpec, center_of_mass: Vec3, body: &BodyMotion, _steer: f32) -> Probe {
    let strut = body.rotation * wheel.suspension.up;
    Probe {
        start: body.rotation * (wheel.mount - center_of_mass),
        direction: -strut,
        length: 0.0,
        shape: ProbeShape::Point,
    }
}

/// What `hit`, the answer to [`probe`], means for a wheel steered by `steer`
/// radians. `None` for a hit that carries nothing: a wall beside the strut.
pub fn resolve(
    _wheel: &WheelSpec,
    _body: &BodyMotion,
    _hit: &ProbeHit,
    _steer: f32,
) -> Option<Contact> {
    None
}
