//! Boxes and placements.

use glam::{DQuat, DVec3};

/// A box, in the world's frame or a source's own (`pulsar_solids::SolidSource::frame`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub min: DVec3,
    pub max: DVec3,
}

impl Region {
    pub const EVERYWHERE: Self = Self {
        min: DVec3::NEG_INFINITY,
        max: DVec3::INFINITY,
    };

    /// Whether they share a point.
    pub fn meets(&self, other: &Self) -> bool {
        self.min.cmple(other.max).all() && other.min.cmple(self.max).all()
    }

    /// Whether all of `other` is in this one.
    pub fn holds(&self, other: &Self) -> bool {
        self.min.cmple(other.min).all() && other.max.cmple(self.max).all()
    }

    /// The box around `centre`, `half` each way.
    pub fn around(centre: DVec3, half: DVec3) -> Self {
        Self {
            min: centre - half,
            max: centre + half,
        }
    }
}

/// Where something is in the world, and how it is turned.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Placement {
    pub position: DVec3,
    /// Of unit length.
    pub rotation: DQuat,
}

impl Placement {
    pub const IDENTITY: Self = Self {
        position: DVec3::ZERO,
        rotation: DQuat::IDENTITY,
    };

    /// A place in its frame, in the world.
    pub fn to_world(&self, local: DVec3) -> DVec3 {
        self.position + self.rotation * local
    }

    /// A place in the world, in its frame.
    pub fn to_local(&self, world: DVec3) -> DVec3 {
        self.rotation.inverse() * (world - self.position)
    }

    /// A placement in its frame, in the world.
    pub fn then(&self, local: &Self) -> Self {
        Self {
            position: self.to_world(local.position),
            rotation: (self.rotation * local.rotation).normalize(),
        }
    }

    /// A placement in the world, in its frame.
    pub fn sees(&self, world: &Self) -> Self {
        Self {
            position: self.to_local(world.position),
            rotation: (self.rotation.inverse() * world.rotation).normalize(),
        }
    }

    /// The box in its frame around a box in the world (everywhere, around one
    /// without an end).
    pub fn around(&self, world: &Region) -> Region {
        let half = (world.max - world.min) * 0.5;
        if !half.is_finite() {
            return Region::EVERYWHERE;
        }
        let back = self.rotation.inverse();
        let reach = (back * DVec3::X * half.x).abs()
            + (back * DVec3::Y * half.y).abs()
            + (back * DVec3::Z * half.z).abs();
        Region::around(self.to_local(world.min + half), reach)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_placement_goes_both_ways_and_its_boxes_hold_the_worlds() {
        let at = Placement {
            position: DVec3::new(1.0e7, -300.0, 20.0),
            rotation: DQuat::from_euler(glam::EulerRot::XYZ, 0.4, 1.3, -0.8),
        };
        let p = DVec3::new(1.0e7 + 12.0, 5.0, -80.0);
        assert!(at.to_world(at.to_local(p)).distance(p) < 1.0e-8);
        let there = Placement {
            position: p,
            rotation: DQuat::from_rotation_y(0.3),
        };
        let back = at.then(&at.sees(&there));
        assert!(back.position.distance(p) < 1.0e-8);
        assert!(back.rotation.angle_between(there.rotation) < 1.0e-6);

        let region = Region::around(p, DVec3::new(1.0, 2.0, 3.0));
        let seen = at.around(&region);
        for corner in 0..8 {
            let side = |axis: usize| f64::from((corner >> axis & 1) * 2 - 1);
            let corner = p + DVec3::new(side(0), 2.0 * side(1), 3.0 * side(2));
            let corner = Region::around(at.to_local(corner), DVec3::splat(-1.0e-6));
            assert!(seen.holds(&corner), "{seen:?} {corner:?}");
        }
        assert_eq!(at.around(&Region::EVERYWHERE), Region::EVERYWHERE);
    }
}
