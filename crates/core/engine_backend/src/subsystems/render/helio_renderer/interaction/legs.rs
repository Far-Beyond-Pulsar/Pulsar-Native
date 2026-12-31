//! The pieces of a pointer ray that goes through passages (portals): what a
//! click on an opening hits is what the opening shows.
use glam::{DVec3, Vec3};
use pulsar_solids::Passage;

/// The most openings a ray goes through. Two that face each other lead on
/// without end, and a picture shows no more than this many repeats.
const MOST_OPENINGS: usize = 8;
/// Metres beyond which an opening is not looked for.
const REACH: f64 = 1.0e7;

/// A straight piece of the ray.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Leg {
    pub origin: DVec3,
    /// Of unit length.
    pub direction: Vec3,
    /// How far along the whole ray it starts.
    pub start: f32,
    /// How long it is: up to the next opening, and endless for the last.
    pub length: f32,
}

impl Leg {
    /// How far along the whole ray `at` along this piece is, when the piece
    /// is as long as that.
    pub fn along(&self, at: f32) -> Option<f32> {
        (at <= self.length).then_some(self.start + at)
    }
}

/// The pieces of the ray from `origin` along the unit `direction`, nearest
/// first.
pub(super) fn legs(passages: &[Passage], origin: DVec3, direction: Vec3) -> Vec<Leg> {
    let mut legs = Vec::new();
    let (mut from, mut toward, mut start) = (origin, direction.as_dvec3().normalize(), 0.0);
    loop {
        let to = from + toward * REACH;
        let next = passages
            .iter()
            .filter_map(|passage| Some((passage.entered(from, to)?, passage)))
            .min_by(|(a, _), (b, _)| a.total_cmp(b))
            .filter(|_| legs.len() < MOST_OPENINGS);
        let length = next.map_or(f64::INFINITY, |(part, _)| part * REACH);
        legs.push(Leg {
            origin: from,
            direction: toward.as_vec3(),
            start: start as f32,
            length: length as f32,
        });
        let Some((_, passage)) = next else {
            return legs;
        };
        from = passage.carried(from + toward * length);
        toward = passage.turn() * toward;
        start += length;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{DQuat, DVec2};
    use pulsar_solids::Opening;
    use std::f64::consts::{FRAC_PI_2, PI};

    fn opening(centre: DVec3, degrees: f64) -> Opening {
        Opening {
            centre,
            turn: DQuat::from_rotation_y(degrees),
            half: DVec2::ONE,
        }
    }

    #[test]
    fn a_ray_with_no_opening_before_it_is_one_piece() {
        let passage = Passage {
            entry: opening(DVec3::new(3.0, 0.0, -5.0), 0.0),
            exit: opening(DVec3::X * 100.0, 0.0),
        };
        let whole = legs(&[passage], DVec3::ZERO, Vec3::NEG_Z);
        assert_eq!(whole.len(), 1);
        assert_eq!(whole[0].along(1.0e6), Some(1.0e6));
    }

    #[test]
    fn a_ray_goes_on_from_the_exit_as_far_along_as_it_went_in() {
        let far = DVec3::new(6.0e6, 20.0, 0.0);
        let passage = Passage {
            entry: opening(DVec3::NEG_Z * 5.0, 0.0),
            exit: opening(far, FRAC_PI_2),
        };
        let pieces = legs(&[passage], DVec3::Y * 0.5, Vec3::NEG_Z);
        let [near, beyond] = pieces[..] else {
            panic!("{pieces:?}");
        };
        assert_eq!((near.along(4.0), near.along(6.0)), (Some(4.0), None));
        // In along -Z, out along the exit's front, +X, as high as it went in.
        assert!(beyond.direction.abs_diff_eq(Vec3::X, 1e-6), "{beyond:?}");
        assert!(beyond.origin.abs_diff_eq(far + DVec3::Y * 0.5, 1e-6));
        assert_eq!(beyond.along(2.0), Some(7.0));
    }

    #[test]
    fn openings_that_face_each_other_end() {
        let (a, b) = (
            opening(DVec3::NEG_Z * 5.0, 0.0),
            opening(DVec3::Z * 5.0, PI),
        );
        let both = [(a, b), (b, a)].map(|(entry, exit)| Passage { entry, exit });
        let pieces = legs(&both, DVec3::ZERO, Vec3::NEG_Z);
        assert_eq!(pieces.len(), MOST_OPENINGS + 1);
        assert_eq!(pieces[2].start, 15.0);
    }
}
