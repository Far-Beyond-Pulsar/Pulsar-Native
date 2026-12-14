//! A radial menu in the scene: where it opens, and which slice the dominant
//! hand picks.
//!
//! It opens along the hand's ray, facing the head, and stays there. A slice is
//! picked by pointing into it, or by pushing the thumbstick toward it; the
//! middle picks nothing, so letting go there cancels. Slices are numbered
//! clockwise from the top.

use glam::{DVec2, DVec3};

use crate::Ray;

/// The disc's radius, metres.
pub const RADIUS: f64 = 0.16;
/// Pointing this close to the middle picks nothing, metres.
pub const DEAD_ZONE: f64 = 0.045;
/// How far along the hand's ray the menu opens, metres.
const REACH: f64 = 0.55;
/// A stick pushed past this picks, whatever the hand points at.
const STICK_PICK: f64 = 0.5;

/// Where an open menu is. `right` and `up` are on its face; `normal` points
/// out of it, toward the head it opened for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RadialPlace {
    pub center: DVec3,
    pub right: DVec3,
    pub up: DVec3,
    pub normal: DVec3,
}

impl RadialPlace {
    /// Along `hand`, facing `head`, upright.
    pub fn open(hand: Ray, head: DVec3) -> Self {
        let center = hand.at(REACH);
        let normal = (head - center).normalize_or(DVec3::Z);
        // Looking straight up or down there is no upright: any right will do.
        let right = DVec3::Y.cross(normal).normalize_or(DVec3::X);
        Self {
            center,
            right,
            up: normal.cross(right).normalize_or(DVec3::Y),
            normal,
        }
    }

    /// The point `offset` (right, up) metres from the middle.
    pub fn at(&self, offset: DVec2) -> DVec3 {
        self.center + self.right * offset.x + self.up * offset.y
    }

    /// The corners of the square around the disc: top left, top right, bottom
    /// left, bottom right.
    pub fn corners(&self) -> [DVec3; 4] {
        [(-1.0, 1.0), (1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)]
            .map(|(x, y)| self.at(DVec2::new(x, y) * RADIUS))
    }

    /// Where `ray` crosses the menu's plane ahead of it, as (right, up)
    /// metres from the middle.
    pub fn crossed_by(&self, ray: Ray) -> Option<DVec2> {
        let toward = ray.direction.dot(self.normal);
        if toward.abs() < 1e-6 {
            return None;
        }
        let distance = (self.center - ray.origin).dot(self.normal) / toward;
        (distance > 0.0).then(|| {
            let from_middle = ray.at(distance) - self.center;
            DVec2::new(from_middle.dot(self.right), from_middle.dot(self.up))
        })
    }

    /// The slice of `count` picked by `stick` pushed far enough, else by
    /// `ray`.
    pub fn pick(&self, ray: Option<Ray>, stick: DVec2, count: usize) -> Option<usize> {
        if count == 0 {
            return None;
        }
        if stick.length() > STICK_PICK {
            return Some(slice_toward(stick, count));
        }
        let offset = self.crossed_by(ray?)?;
        (offset.length() >= DEAD_ZONE).then(|| slice_toward(offset, count))
    }
}

/// The slice of `count` that `direction` (right, up) points into.
pub fn slice_toward(direction: DVec2, count: usize) -> usize {
    let clockwise_from_top = direction.x.atan2(direction.y);
    let turn = clockwise_from_top / std::f64::consts::TAU;
    // Slice 0 is centred on the top.
    (turn * count as f64).round().rem_euclid(count as f64) as usize
}

/// The middle of slice `index` of `count`, as a unit (right, up) direction.
pub fn slice_direction(index: usize, count: usize) -> DVec2 {
    let angle = std::f64::consts::TAU * index as f64 / count.max(1) as f64;
    DVec2::new(angle.sin(), angle.cos())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Opened straight ahead of a head at the origin looking along -Z.
    fn place() -> RadialPlace {
        RadialPlace::open(
            Ray {
                origin: DVec3::new(0.0, -0.1, 0.0),
                direction: DVec3::new(0.0, 0.1, -0.5).normalize(),
            },
            DVec3::ZERO,
        )
    }

    fn pointing_at(point: DVec3) -> Option<Ray> {
        let origin = DVec3::new(0.0, -0.1, 0.0);
        Some(Ray {
            origin,
            direction: (point - origin).normalize(),
        })
    }

    #[test]
    fn slices_run_clockwise_from_the_top() {
        for (direction, slice) in [
            (DVec2::new(0.0, 1.0), 0),
            (DVec2::new(1.0, 1.0), 1),
            (DVec2::new(1.0, 0.0), 2),
            (DVec2::new(0.0, -1.0), 4),
            (DVec2::new(-1.0, 0.0), 6),
            (DVec2::new(-1.0, 1.0), 7),
        ] {
            assert_eq!(slice_toward(direction, 8), slice, "{direction:?}");
        }
        for index in 0..8 {
            assert_eq!(slice_toward(slice_direction(index, 8), 8), index);
        }
    }

    #[test]
    fn it_faces_the_head_with_its_right_to_the_users_right() {
        let place = place();
        assert!(place.normal.dot(-place.center) > 0.0);
        assert!(place.right.x > 0.9 && place.up.y > 0.9);
    }

    #[test]
    fn pointing_picks_a_slice_and_the_middle_picks_nothing() {
        let place = place();
        let ray = pointing_at(place.center);
        assert_eq!(place.pick(ray, DVec2::ZERO, 8), None);
        let right = pointing_at(place.at(DVec2::new(0.1, 0.0)));
        assert_eq!(place.pick(right, DVec2::ZERO, 8), Some(2));
        // Past the disc's edge the slice still holds.
        let below = pointing_at(place.at(DVec2::new(0.0, -0.4)));
        assert_eq!(place.pick(below, DVec2::ZERO, 8), Some(4));
        // Pointing away from the menu picks nothing.
        let away = Some(Ray {
            origin: DVec3::ZERO,
            direction: DVec3::Z,
        });
        assert_eq!(place.pick(away, DVec2::ZERO, 8), None);
    }

    #[test]
    fn a_pushed_stick_wins_over_the_hand_and_a_resting_one_does_not() {
        let place = place();
        let right = pointing_at(place.at(DVec2::new(0.1, 0.0)));
        assert_eq!(place.pick(right, DVec2::new(-0.9, 0.0), 8), Some(6));
        assert_eq!(place.pick(right, DVec2::new(-0.3, 0.0), 8), Some(2));
        assert_eq!(place.pick(None, DVec2::new(0.0, 0.9), 8), Some(0));
        assert_eq!(place.pick(right, DVec2::ZERO, 0), None);
    }
}
