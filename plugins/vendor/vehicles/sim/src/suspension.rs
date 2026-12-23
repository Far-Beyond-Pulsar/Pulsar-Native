//! Springs, dampers, bump stops and anti-roll bars.
//!
//! Every spring force is the one of the **end** of the step (implicit Euler),
//! with the body's true mass and inertia coupling the wheels, so it cannot
//! blow up, only loses energy, and at rest is exactly the spring's own force
//! at any step length.

use glam::Vec3;

use crate::contact::Contact;
use crate::spec::{SuspensionSpec, VehicleSpec};
use crate::state::{BodyMotion, Step};

/// Rounds over all wheels; they are only weakly coupled.
const ROUNDS: usize = 16;

/// Faster than this a strut is not taken to move, m/s.
const FASTEST: f32 = 100.0;

/// How fast a wheel in the air drops, m/s. Only for show.
const FALL: f32 = 1.5;

/// What a wheel's spring does during a step.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Strut {
    /// What presses the wheel on the ground along the ground's normal, N,
    /// never negative.
    pub load: f32,
    /// How fast it is being compressed at the start of the step, m/s.
    pub speed: f32,
}

/// Solves every wheel's spring for its force at the end of the step, so that
/// no spring is too stiff for the step. All at once: an anti-roll bar joins
/// the wheels of an axle. `out` has one entry a wheel; one in the air gets
/// [`Strut::default`].
pub fn solve(
    spec: &VehicleSpec,
    body: &BodyMotion,
    step: &Step,
    contacts: &[Option<Contact>],
    out: &mut [Strut],
) {
    out.fill(Strut::default());
    let dt = step.seconds;
    for (contact, strut) in contacts.iter().zip(out.iter_mut()) {
        if let Some(contact) = contact {
            // d(compression)/dt = -v.n / (n.s): the ground is a plane.
            let closing = body.velocity_at(contact.point) - contact.ground_velocity;
            let speed = -closing.dot(contact.normal) / contact.normal.dot(contact.strut);
            strut.speed = speed.clamp(-FASTEST, FASTEST);
        }
    }

    // How the body's velocity changes this step by gravity and the loads.
    let mut linear = step.gravity * dt;
    let mut angular = Vec3::ZERO;
    for _ in 0..ROUNDS {
        for (index, wheel) in spec.wheels.iter().enumerate().take(out.len()) {
            let Some(contact) = contacts.get(index).and_then(Option::as_ref) else {
                continue;
            };
            let spring = &wheel.suspension;
            let along = contact.normal.dot(contact.strut);
            let change = linear + angular.cross(contact.point);
            let speed = out[index].speed - change.dot(contact.normal) / along;
            // How much the strut speed at the end drops per newton of spring.
            let ease =
                body.inverse_mass_at(contact.point, contact.normal) + contact.ground_inverse_mass;
            let give = dt * ease / (along * along);
            if !(give > 0.0 && give.is_finite()) {
                continue;
            }
            let held = out[index].load * along;
            let free = speed + give * held;

            let (bar, stiffness) = anti_roll(spec, index, contacts);
            let at = contact.compression;
            let force = spring.stiffness * at + spring.preload + bar;
            let past = at - (spring.bump + spring.droop);
            let new = end_force(
                force,
                spring.stiffness + stiffness,
                (spring.bump_damping, spring.rebound_damping),
                spring.bump_stop,
                past,
                free,
                give,
                dt,
            );
            let load = new / along;
            let push = contact.normal * ((load - out[index].load) * dt);
            out[index].load = load;
            linear += push / body.mass;
            angular += body.inverse_inertia * contact.point.cross(push);
        }
    }
}

/// The force of an anti-roll bar on wheel `index` and the stiffness it adds:
/// `k (x - x_other)`, with the mean of the other wheels of a wider axle. A
/// wheel in the air hangs at full droop.
fn anti_roll(spec: &VehicleSpec, index: usize, contacts: &[Option<Contact>]) -> (f32, f32) {
    let axle = spec.wheels[index].axle;
    let bar = spec.axles[axle].anti_roll;
    let at = |i: usize| contacts.get(i).and_then(|c| c.map(|c| c.compression));
    let (mut sum, mut count) = (0.0, 0.0);
    for (other, _) in spec.wheels_of(axle).filter(|(other, _)| *other != index) {
        sum += at(other).unwrap_or(0.0);
        count += 1.0;
    }
    if count == 0.0 || bar <= 0.0 {
        return (0.0, 0.0);
    }
    (bar * (at(index).unwrap_or(0.0) - sum / count), bar)
}

/// The spring force at the end of the step: `F = f(x + dt u) + c u` with the
/// strut speed at the end `u = free - give F`, and `f` the spring (`force`,
/// `stiffness` here) plus `stop * past^2` past the bump stop. Monotonic in
/// `u`, so it has one solution.
#[allow(clippy::too_many_arguments)]
fn end_force(
    force: f32,
    stiffness: f32,
    damping: (f32, f32),
    stop: f32,
    past: f32,
    free: f32,
    give: f32,
    dt: f32,
) -> f32 {
    let now = force + stop * past.max(0.0) * past.max(0.0);
    // The sign of the end speed picks the damper.
    let damping = if free / give > now {
        damping.0
    } else {
        damping.1
    };
    let slope = stiffness * dt + damping + 1.0 / give;
    let mut speed = (free / give - force) / slope;
    if stop > 0.0 && past + dt * speed > 0.0 {
        // The stop is met: the same equation with its square, a quadratic.
        let a = stop * dt * dt;
        let b = slope + 2.0 * stop * past * dt;
        let c = force + stop * past * past - free / give;
        let root = (b * b - 4.0 * a * c).max(0.0).sqrt();
        speed = if b > 0.0 {
            -2.0 * c / (b + root)
        } else {
            (root - b) / (2.0 * a)
        };
    }
    let result = (free - speed) / give;
    if result.is_finite() {
        result.max(0.0)
    } else {
        0.0
    }
}

/// The compression of a wheel in the air `seconds` later: it falls to full
/// droop. Only for show; a wheel has no weight of its own.
pub fn fall(spring: &SuspensionSpec, compression: f32, seconds: f32) -> f32 {
    let most = spring.droop + spring.bump;
    (compression - FALL * seconds.max(0.0)).max(0.0).min(most)
}
