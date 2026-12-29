//! Solid columns of a ball, for what walks all the way round it.
//!
//! The columns of a [`ColumnArea`](crate::ColumnArea) stand on the world's
//! ground plane. Those of a planet run out from its middle, so they are laid
//! out on the six faces of a cube around it, each cut by equal angles: a
//! column keeps its place however high it reaches, two areas that share an
//! edge share its columns' sides, and no column is much narrower than another
//! (at a face's corner they lean, and are about 1.4 times closer together
//! across one way).
//!
//! Everything here is in the ball's own frame ([`crate::SolidSource::frame`]), its middle
//! at zero, so what was made from an answer turns and moves with the ball.

use std::f64::consts::FRAC_PI_4;

use glam::DVec3;

/// Each face's way out, and the ways its two angles grow.
pub const FACES: [[DVec3; 3]; 6] = [
    [DVec3::X, DVec3::NEG_Z, DVec3::Y],
    [DVec3::NEG_X, DVec3::Z, DVec3::Y],
    [DVec3::Y, DVec3::X, DVec3::NEG_Z],
    [DVec3::NEG_Y, DVec3::X, DVec3::Z],
    [DVec3::Z, DVec3::X, DVec3::Y],
    [DVec3::NEG_Z, DVec3::NEG_X, DVec3::Y],
];

/// A source that is a ball.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ball {
    /// Metres from its middle to its ground, without hills or valleys.
    pub radius: f64,
}

/// A place on a face: its two angles, each within an eighth of a turn of the
/// face's middle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OnFace {
    /// 0 to 5.
    pub face: u8,
    pub angles: [f64; 2],
}

impl OnFace {
    /// The place that lies toward `way`, of any length but zero.
    pub fn toward(way: DVec3) -> Self {
        let size = way.abs();
        let axis = if size.x >= size.y && size.x >= size.z {
            0
        } else if size.y >= size.z {
            1
        } else {
            2
        };
        let face = 2 * axis + usize::from(way[axis] <= 0.0);
        let [out, a, b] = FACES[face].map(|side| side.dot(way));
        Self {
            face: face as u8,
            angles: [a.atan2(out), b.atan2(out)],
        }
    }

    /// The way out from the ball's middle there, of unit length. An angle past
    /// the face's edge, by less than another eighth of a turn, is a place on
    /// the face beside it.
    pub fn up(&self) -> DVec3 {
        let [out, a, b] = FACES[usize::from(self.face)];
        let [across, along] = self.angles.map(f64::tan);
        (out + a * across + b * along).normalize()
    }
}

/// A rectangle of columns on a face, sampled at their centres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoundArea {
    pub face: u8,
    /// Its lowest angles. Columns past the face's edge are the neighbour's.
    pub min: [f64; 2],
    /// The angle one column spans.
    pub cell: f64,
    /// Columns along each angle.
    pub size: [u32; 2],
}

impl RoundArea {
    /// The angle from a face's middle to its edge.
    pub const EDGE: f64 = FRAC_PI_4;

    pub fn len(&self) -> usize {
        self.size[0] as usize * self.size[1] as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every column's index and centre, the first angle fastest.
    pub fn centres(&self) -> impl Iterator<Item = (usize, OnFace)> {
        let Self {
            face,
            min,
            cell,
            size,
        } = *self;
        (0..size[1]).flat_map(move |j| {
            (0..size[0]).map(move |i| {
                let index = j as usize * size[0] as usize + i as usize;
                let angle = |axis: usize, at: u32| min[axis] + (f64::from(at) + 0.5) * cell;
                let angles = [angle(0, i), angle(1, j)];
                (index, OnFace { face, angles })
            })
        })
    }
}

/// The top of a ball's ground in one place, as a map of the ball shows it
/// ([`crate::SolidSource::round_map`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Top {
    /// Metres from the ball's middle.
    pub height: f64,
    /// The surface type of what lies on top: turf, where a [`crate::Solid`] may
    /// say what is under it.
    pub surface: &'static str,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_way_out_and_its_place_are_one_another() {
        for n in 0..2000 {
            let n = f64::from(n);
            let way = DVec3::new((n * 0.7).sin(), (n * 1.3).cos(), (n * 2.1).sin());
            if way.length() < 0.01 {
                continue;
            }
            let there = OnFace::toward(way);
            let within = |angle: &f64| angle.abs() <= RoundArea::EDGE + 1.0e-12;
            assert!(there.angles.iter().all(within), "{there:?}");
            assert!(there.up().distance(way.normalize()) < 1.0e-12, "{there:?}");
        }
    }

    #[test]
    fn past_an_edge_is_the_face_beside() {
        for face in 0..6 {
            for (axis, side) in [(0, 1.0), (0, -1.0), (1, 1.0), (1, -1.0)] {
                let mut angles = [0.3, -0.2];
                angles[axis] = side * (RoundArea::EDGE + 0.01);
                let up = OnFace { face, angles }.up();
                let beside = OnFace::toward(up);
                assert_ne!(beside.face, face);
                assert!(beside.up().distance(up) < 1.0e-12);
                let depth = beside.angles.map(|angle| RoundArea::EDGE - angle.abs());
                let across = depth[0].min(depth[1]);
                assert!((across - 0.01).abs() < 1.0e-9, "{beside:?}");
            }
        }
    }
}
