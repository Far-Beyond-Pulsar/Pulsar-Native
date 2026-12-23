//! A screen rectangle as planes in an object's space: what a box select asks a
//! kind with sub-objects about. The kind answers from its own spatial structure
//! (whole blocks inside or outside, single sub-objects only across the edges).
use glam::{Vec3, Vec4};
use pulsar_scene_model::HandleSet;

/// The most sub-objects one box select takes. A box that holds more keeps the
/// nearest blocks first and says so ([`VolumeHits::truncated`]).
pub const MAX_BOX_SUB_OBJECTS: usize = 100_000;

/// A convex volume in an object's local space: the points on the inner side of
/// every plane (`n·p + w >= 0` for a plane `(n, w)`).
#[derive(Clone, Debug, PartialEq)]
pub struct SelectionVolume {
    planes: Vec<Vec4>,
    eye: Vec3,
}

/// Where a box stands against a [`SelectionVolume`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeRelation {
    /// No point of the box is inside.
    Outside,
    /// Some may be: test what it holds.
    Partial,
    /// Every point of the box is inside.
    Inside,
}

/// What a kind found inside a volume.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VolumeHits {
    pub set: HandleSet,
    /// The volume held more than the limit asked for.
    pub truncated: bool,
}

impl SelectionVolume {
    /// `eye` is where the volume is looked at from, in the same space: what
    /// "nearest first" means to a kind.
    pub fn new(planes: Vec<Vec4>, eye: Vec3) -> Self {
        Self { planes, eye }
    }

    pub fn eye(&self) -> Vec3 {
        self.eye
    }

    pub fn contains(&self, point: Vec3) -> bool {
        self.planes
            .iter()
            .all(|plane| plane.truncate().dot(point) + plane.w >= 0.0)
    }

    /// The axis-aligned box `min..max` against the volume. Conservative: a box
    /// that misses the volume near a corner may answer `Partial`.
    pub fn relation(&self, min: Vec3, max: Vec3) -> VolumeRelation {
        let mut relation = VolumeRelation::Inside;
        for plane in &self.planes {
            let normal = plane.truncate();
            let up = normal.cmpge(Vec3::ZERO);
            if normal.dot(Vec3::select(up, max, min)) + plane.w < 0.0 {
                return VolumeRelation::Outside;
            }
            if normal.dot(Vec3::select(up, min, max)) + plane.w < 0.0 {
                relation = VolumeRelation::Partial;
            }
        }
        relation
    }
}
