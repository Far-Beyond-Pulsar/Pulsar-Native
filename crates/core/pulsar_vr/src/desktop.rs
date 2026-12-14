//! Standing in for a headset on a monitor: the editor camera is the head,
//! the mouse is where the right controller points, and the hands are held at
//! fixed places in front of the camera.
//!
//! The pointer is solved along the mouse's own ray from the eye, so what is
//! under the cursor is what is pointed at; only the drawn line starts at the
//! right hand.

use glam::{DMat3, DQuat, DVec2, DVec3};

use crate::{Hand, Pose, Ray};

/// The editor camera's vertical field of view, radians.
pub const FIELD_OF_VIEW: f64 = std::f64::consts::FRAC_PI_4;

/// The editor camera as a head pose: `yaw` about +Y (zero looks along -Z),
/// then `pitch` up.
pub fn head(position: DVec3, yaw: f64, pitch: f64) -> Pose {
    let (sin_yaw, cos_yaw) = yaw.sin_cos();
    let (sin_pitch, cos_pitch) = pitch.sin_cos();
    let forward = DVec3::new(sin_yaw * cos_pitch, sin_pitch, -cos_yaw * cos_pitch);
    let right = DVec3::new(cos_yaw, 0.0, sin_yaw);
    let up = right.cross(forward);
    Pose::new(
        position,
        DQuat::from_mat3(&DMat3::from_cols(right, up, -forward)).normalize(),
    )
}

/// The ray from the eye through `point` of a `width` by `height` view,
/// `point` running 0..=1 across and down.
pub fn mouse_ray(head: Pose, point: DVec2, aspect: f64) -> Ray {
    let half = (FIELD_OF_VIEW * 0.5).tan();
    let direction = head.forward()
        + head.right() * ((point.x * 2.0 - 1.0) * half * aspect)
        + head.up() * ((1.0 - point.y * 2.0) * half);
    Ray {
        origin: head.position,
        direction: direction.normalize(),
    }
}

/// Where a hand is held on a monitor: low in the view, to its side, turned
/// as the head is.
pub fn resting_hand(head: Pose, hand: Hand) -> Pose {
    let local = match hand {
        Hand::Left => DVec3::new(-0.34, -0.23, -0.75),
        Hand::Right => DVec3::new(0.20, -0.23, -0.65),
    };
    head.then(Pose::new(local, DQuat::IDENTITY))
}

/// A hand pose that aims exactly along `ray`, for solving the pointer.
pub fn aiming(ray: Ray, up: DVec3) -> Pose {
    Pose::looking_at(ray.origin, ray.at(1.0), up)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_middle_of_the_view_is_straight_ahead() {
        let head = head(DVec3::new(2.0, 1.6, 3.0), 0.8, -0.3);
        let ray = mouse_ray(head, DVec2::splat(0.5), 16.0 / 9.0);
        assert!(ray.direction.abs_diff_eq(head.forward(), 1e-9));
        assert!(aiming(ray, head.up())
            .forward()
            .abs_diff_eq(ray.direction, 1e-9));
    }

    #[test]
    fn the_head_matches_the_editor_cameras_yaw_and_pitch() {
        let head = head(DVec3::ZERO, std::f64::consts::FRAC_PI_2, 0.0);
        assert!(head.forward().abs_diff_eq(DVec3::X, 1e-9));
        assert!(head.right().abs_diff_eq(DVec3::Z, 1e-9));
        assert!(head.up().abs_diff_eq(DVec3::Y, 1e-9));
    }

    #[test]
    fn the_top_edge_is_half_the_field_of_view_up() {
        let head = head(DVec3::ZERO, 0.0, 0.0);
        let ray = mouse_ray(head, DVec2::new(0.5, 0.0), 1.0);
        let angle = ray.direction.angle_between(head.forward());
        assert!((angle - FIELD_OF_VIEW * 0.5).abs() < 1e-9);
        assert!(ray.direction.y > 0.0);
    }

    #[test]
    fn resting_hands_are_in_view_each_on_its_side() {
        let head = head(DVec3::new(0.0, 1.6, 0.0), 0.4, 0.1);
        for (hand, side) in [(Hand::Left, -1.0), (Hand::Right, 1.0)] {
            let offset = resting_hand(head, hand).position - head.position;
            assert!(offset.dot(head.forward()) > 0.3);
            assert!(offset.dot(head.right()) * side > 0.0);
            assert!(offset.dot(head.up()) < 0.0);
        }
    }
}
