//! A panel held at the bottom centre of the view, relative to the head.

use glam::{DQuat, DVec2, DVec3};

use crate::Pose;

/// The most room it takes, metres.
pub const BOX: DVec2 = DVec2::new(0.75, 0.30);
/// How far ahead of the eyes it sits, metres.
const DISTANCE: f64 = 0.75;
/// How far its middle rests below the eyes' level, metres: low in the
/// view, clear of what is looked at straight ahead.
const DROP: f64 = 0.30;
/// How much further down it starts as it slides in, metres.
const SLIDE: f64 = 0.40;
/// How long the slide takes, seconds.
pub const SLIDE_SECONDS: f64 = 0.25;

/// Where the panel is, relative to the head, `shown_for` seconds after it
/// was opened: rising from below the view, then at rest, its face turned
/// to the eyes.
pub fn bottom(shown_for: f64) -> Pose {
    scaled_bottom(shown_for, 1.0)
}

/// The same placement with vertical clearance scaled to match the panel size.
pub fn scaled_bottom(shown_for: f64, scale: f64) -> Pose {
    let left = 1.0 - (shown_for / SLIDE_SECONDS).clamp(0.0, 1.0);
    // Fast at first, easing to rest.
    let y = (-DROP - SLIDE * left * left * left) * scale;
    let tilt = (y / DISTANCE).atan();
    Pose::new(DVec3::new(0.0, y, -DISTANCE), DQuat::from_rotation_x(tilt))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_rises_from_below_to_rest_low_in_the_middle_of_the_view() {
        let start = bottom(0.0).position;
        let rest = bottom(SLIDE_SECONDS).position;
        assert!((start.y - (rest.y - SLIDE)).abs() < 1e-9);
        assert_eq!((rest.x, rest.y, rest.z), (0.0, -DROP, -DISTANCE));
        assert_eq!(bottom(10.0).position, rest);
        let halfway = bottom(SLIDE_SECONDS / 2.0).position.y;
        assert!(start.y < halfway && halfway < rest.y);
    }

    #[test]
    fn its_face_is_turned_to_the_eyes() {
        for (at, scale) in [(0.0, 1.0), (0.1, 0.75), (1.0, 1.75)] {
            let pose = scaled_bottom(at, scale);
            let toward_eyes = -pose.position.normalize();
            assert!((pose.rotation * DVec3::Z).abs_diff_eq(toward_eyes, 1e-9));
        }
    }
}
