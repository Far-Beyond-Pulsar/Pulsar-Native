//! Openings that lead elsewhere.
//!
//! A passage takes what goes in at the front of its entry out of the front of
//! its exit: a point and a direction are turned half round, as one faces the
//! other way on leaving, and moved from the one opening to the other. Sizes are
//! not scaled.

use glam::{DQuat, DVec2, DVec3};
use pulsar_scenedb::World;

/// One side of a passage: a rectangle to go in at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Opening {
    pub centre: DVec3,
    /// How it is turned: +X is to the right of who looks at it, +Y up, and +Z
    /// comes out of it towards them.
    pub turn: DQuat,
    /// Metres from the centre to its right and upper side.
    pub half: DVec2,
}

/// An opening that leads to another place: what goes in at `entry` comes out
/// of `exit`. One that leads both ways is two.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Passage {
    pub entry: Opening,
    pub exit: Opening,
}

/// A plugin's passages.
pub struct PassagesRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    /// Adds the scene's passages as they are now, in the same order each
    /// time. Asked every frame.
    pub passages: fn(&World, &mut Vec<Passage>),
}

impl pulsar_plugins::Contribution for PassagesRegistration {
    const CATEGORY: &'static str = "scene.passages";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(PassagesRegistration);

/// Every passage in the scene.
pub fn passages(world: &World) -> Vec<Passage> {
    let mut all = Vec::new();
    for registration in pulsar_plugins::registered::<PassagesRegistration>() {
        (registration.passages)(world, &mut all);
    }
    all
}

impl Passage {
    /// Takes a direction going into the entry to the one it has coming out.
    pub fn turn(&self) -> DQuat {
        (self.exit.turn * DQuat::from_rotation_y(std::f64::consts::PI) * self.entry.turn.inverse())
            .normalize()
    }

    /// Where `point` at the entry is, seen from the exit.
    pub fn carried(&self, point: DVec3) -> DVec3 {
        self.exit.centre + self.turn() * (point - self.entry.centre)
    }

    /// How far along the move from `from` to `to` (0 to 1) it goes in at the
    /// front of the entry: `None` where it does not.
    pub fn entered(&self, from: DVec3, to: DVec3) -> Option<f64> {
        let local = self.entry.turn.inverse();
        let (a, b) = (
            local * (from - self.entry.centre),
            local * (to - self.entry.centre),
        );
        if a.z < 0.0 || b.z >= 0.0 {
            return None;
        }
        let part = a.z / (a.z - b.z);
        let at = a.lerp(b, part);
        (at.x.abs() <= self.entry.half.x && at.y.abs() <= self.entry.half.y).then_some(part)
    }

    /// `point`, at least `clearance` metres in front of the exit.
    pub fn cleared(&self, point: DVec3, clearance: f64) -> DVec3 {
        let out = self.exit.turn * DVec3::Z;
        let ahead = (point - self.exit.centre).dot(out);
        point + out * (clearance - ahead).max(0.0)
    }
}

/// The first of `passages` that the move from `from` to `to` goes into.
pub fn entered(passages: &[Passage], from: DVec3, to: DVec3) -> Option<Passage> {
    passages
        .iter()
        .filter_map(|passage| Some((passage.entered(from, to)?, passage)))
        .min_by(|(a, _), (b, _)| a.total_cmp(b))
        .map(|(_, passage)| *passage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Opening;
    use glam::DVec2;

    fn opening(centre: DVec3, turn: DQuat) -> Opening {
        Opening {
            centre,
            turn,
            half: DVec2::new(1.0, 1.5),
        }
    }

    /// In at a portal facing +Z, out of one 10 m east that faces +X.
    fn passage() -> Passage {
        let east = DQuat::from_rotation_y(std::f64::consts::FRAC_PI_2);
        Passage {
            entry: opening(DVec3::ZERO, DQuat::IDENTITY),
            exit: opening(DVec3::X * 10.0, east),
        }
    }

    #[test]
    fn only_a_move_in_at_the_front_inside_the_frame_enters() {
        let passage = passage();
        let (front, behind) = (DVec3::Z * 0.5, DVec3::Z * -0.5);
        assert_eq!(passage.entered(front, behind), Some(0.5));
        assert_eq!(passage.entered(behind, front), None, "from the back");
        assert_eq!(passage.entered(front, front * 0.1), None, "stops short");
        let beside = DVec3::X * 1.5;
        assert_eq!(passage.entered(front + beside, behind + beside), None);
        assert_eq!(entered(&[passage], front, behind), Some(passage));
    }

    #[test]
    fn it_comes_out_of_the_front_of_the_exit_facing_away_from_it() {
        let passage = passage();
        // Walking in along -Z, one walks out along the exit's front, +X.
        let ahead = passage.turn() * DVec3::NEG_Z;
        assert!(ahead.abs_diff_eq(DVec3::X, 1e-9), "{ahead}");
        let out = passage.carried(DVec3::new(0.0, 0.25, -0.5));
        assert!(out.abs_diff_eq(DVec3::new(10.5, 0.25, 0.0), 1e-9), "{out}");
        let pushed = passage.cleared(out, 0.75);
        assert!(
            pushed.abs_diff_eq(DVec3::new(10.75, 0.25, 0.0), 1e-9),
            "{pushed}"
        );
        assert_eq!(passage.cleared(out, 0.25), out);
    }
}
