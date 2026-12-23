//! Drag and downforce.
//!
//! Interface only (phase V2 builds it): until then there is no air.

use glam::Vec3;

use crate::spec::AeroSpec;
use crate::state::{BodyImpulse, BodyMotion};

/// Of air at sea level, kg/m³.
pub const AIR_DENSITY: f32 = 1.225;

/// What still air does to the body in `seconds`.
pub fn impulse(
    _aero: &AeroSpec,
    _center_of_mass: Vec3,
    _body: &BodyMotion,
    _seconds: f32,
) -> BodyImpulse {
    BodyImpulse::default()
}
