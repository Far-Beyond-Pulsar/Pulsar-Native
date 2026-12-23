//! Where each wheel touches the ground.

use std::f32::consts::FRAC_PI_2;

use glam::{Quat, Vec3};

use crate::spec::{ContactKind, SurfaceIndex, WheelSpec};
use crate::state::{BodyMotion, Probe, ProbeHit, ProbeShape};

/// A hit whose normal is further from the strut than this (cosine) is a wall
/// beside the wheel, for the body's own shapes to handle.
const WALL: f32 = 0.35;

/// How far above full bump a cylinder starts, as a share of the radius, so
/// that a sweep can tell how far past the bump stop the ground is. (A ray has
/// the wheel's radius for that.)
const HEADROOM: f32 = 0.25;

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

fn headroom(wheel: &WheelSpec) -> f32 {
    match wheel.contact {
        ContactKind::Cylinder => HEADROOM * wheel.radius,
        ContactKind::Ray => 0.0,
    }
}

/// The turn of a wheel steered by `steer` radians (positive to the right),
/// in body axes.
fn steering(wheel: &WheelSpec, steer: f32) -> Quat {
    let steer = if steer.is_finite() { steer } else { 0.0 };
    Quat::from_axis_angle(wheel.suspension.up.normalize_or(Vec3::Y), -steer)
}

/// Where to look for the ground under `wheel`, steered by `steer` radians:
/// from its centre at full bump (a cylinder a little above), down the strut
/// to full droop, and for a ray its radius further.
pub fn probe(wheel: &WheelSpec, center_of_mass: Vec3, body: &BodyMotion, steer: f32) -> Probe {
    let spring = &wheel.suspension;
    let above = spring.bump + headroom(wheel);
    let travel = above + spring.droop;
    let (length, shape) = match wheel.contact {
        ContactKind::Ray => (travel + wheel.radius, ProbeShape::Point),
        ContactKind::Cylinder => {
            // The cylinder stands along +Y; laid along the axle (body X).
            let rotation =
                body.rotation * steering(wheel, steer) * Quat::from_rotation_z(-FRAC_PI_2);
            let shape = ProbeShape::Cylinder {
                radius: wheel.radius,
                width: wheel.width,
                rotation,
            };
            (travel, shape)
        }
    };
    Probe {
        start: body.rotation * (wheel.mount - center_of_mass + spring.up * above),
        direction: -(body.rotation * spring.up).normalize_or(Vec3::Y),
        length,
        shape,
    }
}

/// What `hit`, the answer to [`probe`], means for a wheel steered by `steer`
/// radians. `None` for a hit that carries nothing: a wall beside the strut.
pub fn resolve(
    wheel: &WheelSpec,
    body: &BodyMotion,
    hit: &ProbeHit,
    steer: f32,
) -> Option<Contact> {
    let spring = &wheel.suspension;
    let strut = (body.rotation * spring.up).try_normalize()?;
    let normal = hit.normal.try_normalize()?;
    if normal.dot(strut) < WALL {
        return None;
    }
    let travel = spring.bump + spring.droop;
    let reach = match wheel.contact {
        ContactKind::Ray => travel + wheel.radius,
        ContactKind::Cylinder => travel + headroom(wheel),
    };
    let compression = reach - hit.distance.max(0.0);
    if compression < 0.0 {
        return None;
    }
    let pointing = body.rotation * steering(wheel, steer) * Vec3::NEG_Z;
    let forward = (pointing - normal * pointing.dot(normal)).try_normalize()?;
    Some(Contact {
        point: hit.point,
        normal,
        forward,
        right: forward.cross(normal),
        strut,
        compression: compression.min(travel + wheel.radius),
        surface: hit.surface,
        ground_velocity: hit.ground_velocity,
        ground_inverse_mass: hit.ground_inverse_mass.max(0.0),
    })
}
