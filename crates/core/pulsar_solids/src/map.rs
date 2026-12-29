//! Square maps of the land round an eye, for what a plugin works out about
//! many places at once: the ground under the weather, the bed of a sea.
//!
//! The points of a map stay where they are in the world while the map moves on
//! with the eye ([`Land::round`]), so two maps of one kind share the points
//! that both have ([`Grid::moved`]). On a ball they lie by its faces' angles
//! ([`crate::round`]), and a shader finds a place's point by two products
//! ([`MapPlace`]).

use glam::{DQuat, DVec3};
use pulsar_scenedb::World;

use crate::round::{FACES, OnFace, RoundArea};
use crate::{ColumnArea, PlacedSource};

/// A map is no wider than so much of its planet's radius: it is flat, and the
/// planet is not.
const FLAT: f64 = 0.2;

/// What a map is of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Land {
    /// Heights are along the world's Y.
    Flat,
    /// They are over a ball of this radius (m) round `middle`.
    Ball {
        middle: DVec3,
        turned: DQuat,
        radius: f64,
    },
}

/// Which points of the land a map has.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    /// Of a ball ([`crate::round`]).
    face: u8,
    /// Points along each side.
    side: u32,
    /// The first of them, in points from the world's middle or the face's.
    first: [i64; 2],
    /// Metres from one to the next, or the angle.
    cell: f64,
}

/// Where the points of a map are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapPlace {
    /// A place in the world, and where in the map it is, in points from the
    /// middle of the first.
    pub anchor: DVec3,
    pub at: [f64; 2],
    /// How many points further one is for each metre of the world.
    pub ways: [DVec3; 2],
}

impl MapPlace {
    /// Where `place` is, in points.
    pub fn of(&self, place: DVec3) -> [f64; 2] {
        [0, 1].map(|k| self.at[k] + self.ways[k].dot(place - self.anchor))
    }
}

impl Land {
    /// Whether it is the same land, however it is turned.
    pub fn is_same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Flat, Self::Flat) => true,
            (
                Self::Ball { middle, radius, .. },
                Self::Ball {
                    middle: other_middle,
                    radius: other_radius,
                    ..
                },
            ) => (middle, radius) == (other_middle, other_radius),
            _ => false,
        }
    }

    /// What is ground of it in `world`, and it as it is turned now: the ball
    /// round the same middle, if there is one.
    pub fn ground(self, world: &World) -> (Self, Vec<PlacedSource>) {
        let sources = crate::sources(world).into_iter().map(|(_, placed)| placed);
        let Self::Ball { middle, radius, .. } = self else {
            let flat = |placed: &PlacedSource| placed.source.ball().is_none();
            return (self, sources.filter(flat).collect());
        };
        let mut turned = DQuat::IDENTITY;
        let round = sources.filter(|placed| {
            let frame = placed.source.frame().unwrap_or_default();
            // Who asks may know a planet's middle as an f32.
            let same = frame.position.distance(middle) < 1.0e-3 * radius;
            let is_it = same && placed.source.ball().is_some();
            if is_it {
                turned = frame.rotation;
            }
            is_it
        });
        let round = round.collect();
        let land = Self::Ball {
            middle,
            turned,
            radius,
        };
        (land, round)
    }

    /// `place`, for a map of `side` points `metres` apart: its face, where it is
    /// from the world's middle or the face's, and how far apart they are.
    fn at(&self, place: DVec3, metres: f64, side: u32) -> (u8, [f64; 2], f64) {
        match self {
            Self::Flat => (0, [place.x, place.z], metres),
            Self::Ball {
                middle,
                turned,
                radius,
            } => {
                let on = OnFace::toward(turned.inverse() * (place - *middle));
                let cell = metres.min(radius * FLAT / f64::from(side)) / radius;
                (on.face, on.angles, cell)
            }
        }
    }

    /// The map round `eye` of `side` points each way, `metres` apart: `was` while
    /// the eye is within an eighth of it from its middle.
    pub fn round(&self, eye: DVec3, metres: f64, side: u32, was: Option<Grid>) -> Grid {
        let (face, at, cell) = self.at(eye, metres, side);
        let half = i64::from(side) / 2;
        let first = at.map(|at| (at / cell).round() as i64 - half);
        let grid = Grid {
            face,
            side,
            first,
            cell,
        };
        was.filter(|was| {
            let strays = i64::from(side) / 8;
            was.is_like(&grid) && was.off(&grid).iter().all(|off| off.abs() <= strays)
        })
        .unwrap_or(grid)
    }

    /// Whether `eye` is over the map of `grid`, whose points were asked for
    /// `metres` apart.
    pub fn is_over(&self, grid: &Grid, eye: DVec3, metres: f64) -> bool {
        let now = self.round(eye, metres, grid.side, None);
        let half = i64::from(grid.side) / 2;
        now.is_like(grid) && now.off(grid).iter().all(|off| off.abs() <= half)
    }

    /// Point `index` of `grid`, on the land without its hills.
    pub fn place(&self, grid: &Grid, index: usize) -> DVec3 {
        let at = grid.at(grid.point(index));
        match self {
            Self::Flat => DVec3::new(at[0], 0.0, at[1]),
            Self::Ball {
                middle,
                turned,
                radius,
            } => *middle + *turned * grid.up(at) * *radius,
        }
    }

    /// Metres from one point of `grid` to the next.
    pub fn metres(&self, grid: &Grid) -> f64 {
        match self {
            Self::Flat => grid.cell,
            Self::Ball { radius, .. } => grid.cell * radius,
        }
    }

    /// Where the points of `grid` are, for the graphics card.
    pub fn map_place(&self, grid: &Grid) -> MapPlace {
        let half = [f64::from(grid.side / 2); 2];
        match self {
            Self::Flat => MapPlace {
                anchor: DVec3::ZERO,
                at: grid.first.map(|first| -(first as f64) - 0.5),
                ways: [DVec3::X, DVec3::Z].map(|way| way / grid.cell),
            },
            Self::Ball {
                middle,
                turned,
                radius,
            } => {
                let up = grid.up(grid.at(half));
                let [out, a, b] = FACES[usize::from(grid.face)];
                // How fast each angle grows from there.
                let grows = |side: DVec3| {
                    let (along, outward) = (side.dot(up), out.dot(up));
                    (side * outward - out * along) / (along * along + outward * outward)
                };
                MapPlace {
                    anchor: *middle + *turned * up * *radius,
                    at: half,
                    ways: [a, b].map(|side| *turned * grows(side) / (radius * grid.cell)),
                }
            }
        }
    }
}

impl Grid {
    /// The number of its first point along each side: a point keeps its number
    /// while the land is the same.
    pub fn first(&self) -> [i64; 2] {
        self.first
    }

    /// Points along each side.
    pub fn side(&self) -> usize {
        self.side as usize
    }

    /// How many points it has.
    pub fn len(&self) -> usize {
        self.side() * self.side()
    }

    pub fn is_empty(&self) -> bool {
        self.side == 0
    }

    /// Point `index`, in points from the first.
    pub fn point(&self, index: usize) -> [f64; 2] {
        [(index % self.side()) as f64, (index / self.side()) as f64]
    }

    /// So many points from the first, in metres or as angles.
    fn at(&self, points: [f64; 2]) -> [f64; 2] {
        [0, 1].map(|k| (self.first[k] as f64 + points[k] + 0.5) * self.cell)
    }

    fn up(&self, angles: [f64; 2]) -> DVec3 {
        let face = self.face;
        OnFace { face, angles }.up()
    }

    fn is_like(&self, other: &Self) -> bool {
        (self.face, self.side, self.cell) == (other.face, other.side, other.cell)
    }

    /// How many points further on it begins than `other`.
    fn off(&self, other: &Self) -> [i64; 2] {
        [0, 1].map(|k| self.first[k] - other.first[k])
    }

    /// The columns of a rectangle of its points, on flat ground.
    pub fn columns(&self, [across, along]: [std::ops::Range<usize>; 2]) -> ColumnArea {
        ColumnArea {
            min: self.at([across.start, along.start].map(|first| first as f64 - 0.5)),
            cell: self.cell,
            size: [across.len(), along.len()].map(|points| points as u32),
        }
    }

    /// The columns of a rectangle of its points, on a ball.
    pub fn round_columns(&self, [across, along]: [std::ops::Range<usize>; 2]) -> RoundArea {
        let ColumnArea { min, cell, size } = self.columns([across, along]);
        RoundArea {
            face: self.face,
            min,
            cell,
            size,
        }
    }

    /// The one column round point `index`, on a ball, `cell` (an angle) wide.
    pub fn round_column(&self, index: usize, cell: f64) -> RoundArea {
        RoundArea {
            face: self.face,
            min: self.at(self.point(index)).map(|at| at - 0.5 * cell),
            cell,
            size: [1; 2],
        }
    }

    /// Which point of the map `other` is point `index` of this one, if it has it.
    pub fn shared(&self, other: &Self, index: usize) -> Option<usize> {
        let by = self.off(other);
        let there = [
            (index % self.side()) as i64 + by[0],
            (index / self.side()) as i64 + by[1],
        ];
        let inside = there
            .iter()
            .all(|at| (0..i64::from(self.side)).contains(at));
        (inside && self.is_like(other)).then(|| there[1] as usize * self.side() + there[0] as usize)
    }

    /// The `points` of the map `of` in the places of this one, where that one
    /// has them. Past its edge there are those at it. None if they have no point
    /// in common.
    pub fn moved<T: Clone, P: FromIterator<T>>(&self, points: &[T], of: &Self) -> Option<P> {
        let last = i64::from(self.side) - 1;
        let by = self.off(of);
        if !self.is_like(of) || by.iter().any(|by| by.abs() > last) {
            return None;
        }
        let from = |index: usize| {
            let at = [index % self.side(), index / self.side()];
            let [x, y] = [0, 1].map(|k| (at[k] as i64 + by[k]).clamp(0, last) as usize);
            points[y * self.side() + x].clone()
        };
        Some((0..self.len()).map(from).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EARTH: f64 = 6.371e6;

    fn ball(radius: f64) -> Land {
        Land::Ball {
            middle: DVec3::new(1.0e5, -radius, 3.0e4),
            turned: DQuat::from_rotation_z(0.4) * DQuat::from_rotation_y(2.0),
            radius,
        }
    }

    fn places() -> [(Land, DVec3); 3] {
        let up = DVec3::new(0.3, 0.8, -0.5).normalize();
        [
            (Land::Flat, DVec3::new(-3.0e5, 40.0, 7.0e4)),
            (
                ball(EARTH),
                DVec3::new(1.0e5, -EARTH, 3.0e4) + up * (EARTH + 900.0),
            ),
            (ball(6.0e4), DVec3::new(1.0e5, -6.0e4, 3.0e4) + up * 6.0e4),
        ]
    }

    /// The graphics card finds each point where it was asked for.
    #[test]
    fn a_maps_points_are_where_they_are_drawn() {
        for (land, eye) in places() {
            for (metres, side) in [(8.0, 128), (250.0, 64), (1000.0, 64)] {
                let grid = land.round(eye, metres, side, None);
                let place = land.map_place(&grid);
                let middle = place.of(eye);
                let half = f64::from(side / 2) - 0.5;
                assert!(
                    middle.iter().all(|at| (at - half).abs() <= 1.1),
                    "{middle:?}"
                );
                let n = grid.side();
                for index in [0, n - 1, n / 2 * n + n / 2, n * n - 1, 20 * n + 50] {
                    let at = place.of(land.place(&grid, index));
                    let is = grid.point(index);
                    let off = [at[0] - is[0], at[1] - is[1]];
                    // A map is flat and a ball is not. A face's angle is that of a
                    // direction in a plane, which is at least sqrt(2/3) long there,
                    // so past its slope it bends by up to 3/4 of the way squared;
                    // a tenth more for what comes after that.
                    let bend = match land {
                        Land::Flat => 0.0,
                        Land::Ball { radius, .. } => {
                            let way = land.place(&grid, index).distance(place.anchor) / radius;
                            1.1 * 0.75 * way * way / grid.cell
                        }
                    };
                    let far = off.iter().any(|off| off.abs() > bend + 1.0e-3);
                    assert!(!far, "{land:?} {index} is {off:?} off");
                }
            }
        }
    }

    /// As the eye goes on the map does not until it has to, and then every place
    /// that is in both has what it had.
    #[test]
    fn places_keep_what_they_have() {
        for (land, eye) in places() {
            let was = land.round(eye, 1000.0, 64, None);
            let points: Vec<usize> = (0..was.len()).collect();
            let place = land.map_place(&was);
            let step = place.ways[0].normalize() / place.ways[0].length();
            assert_eq!(land.round(eye + 6.0 * step, 1000.0, 64, Some(was)), was);
            let there = eye + 12.0 * step;
            let is = land.round(there, 1000.0, 64, Some(was));
            assert_ne!(is, was);
            assert!(land.is_over(&was, there, 1000.0));
            assert!(!land.is_over(&was, eye + 50.0 * step, 1000.0));
            let moved: Vec<usize> = is.moved(&points, &was).expect("they meet");
            for (index, old) in moved.iter().enumerate() {
                let shared = is.shared(&was, index);
                assert!(shared.is_none_or(|shared| shared == *old));
            }
            let mut same = 0;
            for (index, old) in moved.into_iter().enumerate() {
                let off = land.place(&is, index).distance(land.place(&was, old));
                same += usize::from(off < 1.0e-3);
            }
            assert!(same >= 50 * is.side(), "{same}");
        }
    }

    /// The columns that are asked for stand on the map's points.
    #[test]
    fn columns_stand_on_the_points() {
        let grid = Land::Flat.round(DVec3::new(70.0, 0.0, -31.0), 8.0, 16, None);
        // Of a rectangle that is 14 points wide.
        let at = |index: usize| (3 + index / 14) * 16 + 2 + index % 14;
        for (index, [x, z]) in grid.columns([2..16, 3..5]).centres() {
            let point = Land::Flat.place(&grid, at(index));
            assert_eq!([x, z], [point.x, point.z]);
        }
        let land = ball(EARTH);
        let grid = land.round(places()[1].1, 8.0, 16, None);
        let Land::Ball { turned, middle, .. } = land else {
            unreachable!()
        };
        for (index, there) in grid.round_columns([2..16, 3..5]).centres() {
            let point = land.place(&grid, at(index));
            assert!(point.distance(middle + turned * there.up() * EARTH) < 1.0e-6);
            let (_, one) = grid
                .round_column(at(index), 1.0e-6)
                .centres()
                .next()
                .unwrap();
            assert!(one.up().distance(there.up()) < 1.0e-12);
        }
    }
}
