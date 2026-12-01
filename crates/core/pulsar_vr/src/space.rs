//! Poses, rays and the two hands.

use glam::{DQuat, DVec3};

/// A rigid placement in the world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub position: DVec3,
    pub rotation: DQuat,
}

impl Default for Pose {
    fn default() -> Self {
        Self {
            position: DVec3::ZERO,
            rotation: DQuat::IDENTITY,
        }
    }
}

impl Pose {
    pub fn new(position: DVec3, rotation: DQuat) -> Self {
        Self { position, rotation }
    }

    /// At `position`, facing `target`, with its up as close to `up` as that
    /// allows.
    pub fn looking_at(position: DVec3, target: DVec3, up: DVec3) -> Self {
        let back = (position - target).normalize_or(DVec3::Z);
        let right = up.cross(back).normalize_or(DVec3::X);
        let true_up = back.cross(right);
        Self {
            position,
            rotation: DQuat::from_mat3(&glam::DMat3::from_cols(right, true_up, back)).normalize(),
        }
    }

    pub fn forward(&self) -> DVec3 {
        self.rotation * DVec3::NEG_Z
    }

    pub fn right(&self) -> DVec3 {
        self.rotation * DVec3::X
    }

    pub fn up(&self) -> DVec3 {
        self.rotation * DVec3::Y
    }

    /// The world position of `local`.
    pub fn transform_point(&self, local: DVec3) -> DVec3 {
        self.position + self.rotation * local
    }

    /// `child`, given relative to this pose, in the world.
    pub fn then(&self, child: Pose) -> Pose {
        Pose {
            position: self.transform_point(child.position),
            rotation: (self.rotation * child.rotation).normalize(),
        }
    }

    /// `world` relative to this pose: what [`then`](Self::then) turns back
    /// into `world`.
    pub fn relative(&self, world: Pose) -> Pose {
        let inverse = self.rotation.inverse();
        Pose {
            position: inverse * (world.position - self.position),
            rotation: (inverse * world.rotation).normalize(),
        }
    }

    /// The ray this pose aims along.
    pub fn ray(&self) -> Ray {
        Ray {
            origin: self.position,
            direction: self.forward(),
        }
    }
}

/// A half line; `direction` has unit length.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ray {
    pub origin: DVec3,
    pub direction: DVec3,
}

impl Ray {
    pub fn at(&self, distance: f64) -> DVec3 {
        self.origin + self.direction * distance
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hand {
    Left,
    Right,
}

impl Hand {
    pub const BOTH: [Hand; 2] = [Hand::Left, Hand::Right];

    pub fn index(self) -> usize {
        match self {
            Hand::Left => 0,
            Hand::Right => 1,
        }
    }

    pub fn other(self) -> Hand {
        match self {
            Hand::Left => Hand::Right,
            Hand::Right => Hand::Left,
        }
    }
}

/// Which hand the user is: the two modes of the VR editor. The dominant hand
/// has the pointer and cursor; the other carries the panels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Handedness {
    #[default]
    Right,
    Left,
}

impl Handedness {
    /// The hand that points.
    pub fn dominant(self) -> Hand {
        match self {
            Handedness::Right => Hand::Right,
            Handedness::Left => Hand::Left,
        }
    }

    /// The hand that holds the panels.
    pub fn off_hand(self) -> Hand {
        self.dominant().other()
    }
}

/// Where each hand is; `None` while it is not tracked.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hands([Option<Pose>; 2]);

impl Hands {
    pub fn get(&self, hand: Hand) -> Option<Pose> {
        self.0[hand.index()]
    }

    pub fn set(&mut self, hand: Hand, pose: Option<Pose>) {
        self.0[hand.index()] = pose;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looking_at_aims_forward_at_the_target() {
        let pose = Pose::looking_at(
            DVec3::new(0.0, 1.0, 0.0),
            DVec3::new(3.0, 1.0, -4.0),
            DVec3::Y,
        );
        assert!(pose.forward().abs_diff_eq(DVec3::new(0.6, 0.0, -0.8), 1e-9));
        assert!(pose.up().abs_diff_eq(DVec3::Y, 1e-9));
        assert!(pose.right().dot(DVec3::Y).abs() < 1e-9);
    }

    #[test]
    fn a_relative_pose_composes_back() {
        let parent = Pose::new(DVec3::new(1.0, 2.0, 3.0), DQuat::from_rotation_y(0.7));
        let world = Pose::new(DVec3::new(-4.0, 0.5, 9.0), DQuat::from_rotation_x(-0.3));
        let again = parent.then(parent.relative(world));
        assert!(again.position.abs_diff_eq(world.position, 1e-9));
        assert!(again.rotation.abs_diff_eq(world.rotation, 1e-9));
    }
}
