//! The short ease of the editor's fly camera: it gathers speed and coasts to a
//! stop, and the view follows the mouse a moment behind.
//!
//! Both are exponential and worked out exactly for the time that passed, so
//! they feel the same at any frame rate: the camera ends up where it would
//! have, and the view turns exactly as far as the mouse moved.

use glam::{Vec2, Vec3};

/// Seconds for the velocity to close all but 1/e of the way to what the keys
/// ask for, at strength 1.
const MOVE_TIME: f32 = 0.06;
/// The same for the view's turn: short, so the mouse never feels behind.
const LOOK_TIME: f32 = 0.015;
/// The most time one frame eases over: after a hitch the camera goes on from
/// where it was instead of leaping.
const LONGEST_STEP: f32 = 0.05;
/// A coasting camera slower than this (metres a second) is at rest.
const REST_SPEED: f32 = 0.05;
/// A turn left over smaller than this (radians) is made at once.
const REST_TURN: f32 = 1e-4;

/// The velocity `dt` seconds on, from `velocity` toward `target`, and the way
/// covered meanwhile. A `strength` of zero takes `target` at once.
pub(super) fn ease_velocity(velocity: Vec3, target: Vec3, strength: f32, dt: f32) -> (Vec3, Vec3) {
    if strength <= 0.0 {
        return (target, target * dt);
    }
    let dt = dt.min(LONGEST_STEP);
    let time = MOVE_TIME * strength;
    let left = (-dt / time).exp();
    let behind = velocity - target;
    let way = target * dt + behind * (time * (1.0 - left));
    let mut next = target + behind * left;
    if target == Vec3::ZERO && next.length() < REST_SPEED {
        next = Vec3::ZERO;
    }
    (next, way)
}

/// The part of the `pending` turn (yaw, pitch) to make in `dt` seconds, and
/// what is left for later. A `strength` of zero makes it all.
pub(super) fn ease_turn(pending: Vec2, strength: f32, dt: f32) -> (Vec2, Vec2) {
    if strength <= 0.0 {
        return (pending, Vec2::ZERO);
    }
    let left = (-dt.min(LONGEST_STEP) / (LOOK_TIME * strength)).exp();
    let later = pending * left;
    if later.length() < REST_TURN {
        return (pending, Vec2::ZERO);
    }
    (pending - later, later)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A second of a held key and then half a second of coasting, at `fps`.
    fn flown(fps: u32) -> Vec3 {
        let (mut velocity, mut position) = (Vec3::ZERO, Vec3::ZERO);
        let target = Vec3::new(0.0, 0.0, 10.0);
        for frame in 0..fps * 3 / 2 {
            let wanted = if frame < fps { target } else { Vec3::ZERO };
            let (next, way) = ease_velocity(velocity, wanted, 1.0, 1.0 / fps as f32);
            velocity = next;
            position += way;
        }
        assert_eq!(velocity, Vec3::ZERO);
        position
    }

    #[test]
    fn flight_is_the_same_at_any_frame_rate() {
        let (slow, fast) = (flown(30), flown(200));
        assert!((slow - fast).length() < 0.01, "{slow} {fast}");
        // What it loses setting off it makes up coasting.
        assert!((slow.z - 10.0).abs() < 0.01, "{slow}");
    }

    #[test]
    fn a_long_frame_does_not_leap() {
        let target = Vec3::X * 10.0;
        let (_, way) = ease_velocity(target, target, 1.0, 2.0);
        assert!(way.length() <= 10.0 * LONGEST_STEP + 1e-4, "{way}");
    }

    #[test]
    fn a_turn_is_made_in_full_and_soon() {
        for fps in [30, 200] {
            let mut pending = Vec2::new(0.2, -0.1);
            let mut turned = Vec2::ZERO;
            for _ in 0..fps / 10 {
                let (now, later) = ease_turn(pending, 1.0, 1.0 / fps as f32);
                turned += now;
                pending = later;
            }
            // Within a tenth of a second all but a sliver of it.
            assert!(
                (turned - Vec2::new(0.2, -0.1)).length() < 0.001,
                "{fps}: {turned}"
            );
        }
    }

    #[test]
    fn off_is_immediate() {
        let target = Vec3::X * 4.0;
        assert_eq!(
            ease_velocity(Vec3::Z, target, 0.0, 0.1),
            (target, target * 0.1)
        );
        let turn = Vec2::new(0.3, 0.2);
        assert_eq!(ease_turn(turn, 0.0, 0.1), (turn, Vec2::ZERO));
    }
}
