//! Drag and downforce in still air: `F = 1/2 rho C A v^2`.

use glam::Vec3;

use crate::spec::AeroSpec;
use crate::state::{BodyImpulse, BodyMotion};

/// Of air at sea level, kg/m³.
pub const AIR_DENSITY: f32 = 1.225;

/// Faster than this no air is taken to stream, m/s.
const FASTEST: f32 = 1.0e3;

/// What still air does to the body in `seconds`.
///
/// Drag opposes the motion of the centre of pressure; downforce is across it,
/// as lift is, so it takes no energy and gives none.
pub fn impulse(
    aero: &AeroSpec,
    center_of_mass: Vec3,
    body: &BodyMotion,
    seconds: f32,
) -> BodyImpulse {
    let mut out = BodyImpulse::default();
    let flow = |at: Vec3| {
        let place = body.rotation * (at - center_of_mass);
        let velocity = body.velocity_at(place).clamp_length_max(FASTEST);
        (place, velocity)
    };

    let (place, velocity) = flow(aero.center);
    if let Some(way) = velocity.try_normalize() {
        let speed = velocity.length();
        let k = 0.5 * AIR_DENSITY * aero.drag_area;
        // Implicit, so it slows and never turns the motion round.
        let ease = body.inverse_mass_at(place, way);
        let push = k * speed * speed * seconds / (1.0 + k * speed * seconds * ease);
        out.add_at(-way * push, place);
    }

    for wing in &aero.downforce {
        let (place, velocity) = flow(wing.at);
        let forward = velocity.dot(body.rotation * Vec3::NEG_Z);
        let down = body.rotation * Vec3::NEG_Y;
        let way = velocity.normalize_or_zero();
        let across = down - way * down.dot(way);
        let push = 0.5 * AIR_DENSITY * wing.area * forward * forward * seconds;
        // No more than would turn the body's own speed in one step.
        let most = velocity.length() * body.mass;
        out.add_at(across * push.clamp(-most, most), place);
    }
    if !(out.linear.is_finite() && out.angular.is_finite()) {
        return BodyImpulse::default();
    }
    out
}
