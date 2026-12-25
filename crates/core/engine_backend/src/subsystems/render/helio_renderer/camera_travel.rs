//! A flight of the editor camera to a pose (Focus): a moment long however
//! far it is, so one sees where one goes.
//!
//! Speed grows with the distance left behind and falls with the distance to
//! go, both on a logarithmic scale: a flight between two planets is as easy
//! to follow near the ground as a step to a chair. The path leaves along the
//! vertical it starts at and comes down along the one it ends at, so it does
//! not go through the ground it starts from.

use glam::{DVec3, Vec3};

/// The step (metres) at both ends that everything farther is measured by.
const STEP: f64 = 8.0;

/// A flight on its way.
#[derive(Clone, Debug)]
pub(super) struct CameraTravel {
    from: (DVec3, Vec3),
    to: (DVec3, Vec3),
    /// Control points of the path's cubic.
    bend: [DVec3; 2],
    /// From 0 for a flight among things to 1 for one between places: how much
    /// the view turns to where it goes while it goes.
    far: f32,
    seconds: f32,
    elapsed: f32,
}

impl CameraTravel {
    /// From one pose (position, unit forward) to another; `ups` are the local
    /// verticals at both, where the scene has ground there.
    pub(super) fn new(
        from: (DVec3, Vec3),
        to: (DVec3, Vec3),
        ups: [Option<DVec3>; 2],
    ) -> Option<Self> {
        let way = to.0 - from.0;
        let length = way.length();
        if !length.is_finite() || !to.1.is_finite() {
            return None;
        }
        let decades = (1.0 + length / STEP).ln();
        let far = smooth(((decades - 5.0) / 3.0).clamp(0.0, 1.0)) as f32;
        let ahead = way.normalize_or_zero();
        let bent = |up: Option<DVec3>, way: DVec3, view: Vec3| {
            let straight = way * (length / 3.0);
            let Some(up) = up.filter(|_| far > 0.0) else {
                return straight;
            };
            // A way through the ground under the eye goes around it instead.
            let into = smooth((-up.dot(way) - 0.2).clamp(0.0, 0.8) / 0.8);
            let level = |v: DVec3| (v - up * v.dot(up)).try_normalize();
            let side = level(way)
                .filter(|_| up.dot(way).abs() < 0.99)
                .or_else(|| level(view.as_dvec3()))
                .unwrap_or_else(|| up.any_orthonormal_vector());
            let raised = up * (0.35 * length) + side * (into * length);
            straight.lerp(raised, f64::from(far))
        };
        Some(Self {
            from,
            to,
            bend: [
                from.0 + bent(ups[0], ahead, from.1),
                to.0 + bent(ups[1], -ahead, to.1),
            ],
            far,
            seconds: (0.3 + 0.22 * decades) as f32,
            elapsed: 0.0,
        })
    }

    /// Where the camera is `dt` seconds on, and whether it has arrived.
    pub(super) fn step(&mut self, dt: f32) -> (DVec3, Vec3, bool) {
        self.elapsed += dt.max(0.0);
        let time = (self.elapsed / self.seconds).min(1.0);
        if time >= 1.0 {
            return (self.to.0, self.to.1, true);
        }
        let x = smooth(f64::from(time));
        let position = self.at(x);
        let view = turned(self.from.1, self.to.1, x as f32);
        // On a long way one looks at where one goes.
        let ahead = (self.to.0 - position).as_vec3().normalize_or(view);
        let look = self.far * smooth(f64::from(1.0 - (2.0 * time - 1.0).abs())) as f32;
        (position, turned(view, ahead, look), false)
    }

    /// The point of the path at `x` (0 to 1).
    fn at(&self, x: f64) -> DVec3 {
        let length = self.from.0.distance(self.to.0);
        // Out from each end the way covered grows by the same factor in the
        // same time, up to the middle.
        let half = |x: f64| {
            let full = (length / (2.0 * STEP) + 1.0).ln();
            ((full * 2.0 * x).exp() - 1.0) * STEP / length.max(1e-9)
        };
        let u = if x < 0.5 {
            half(x)
        } else {
            1.0 - half(1.0 - x)
        };
        let v = 1.0 - u;
        // From the nearer end, so that both ends keep their millimetres.
        let (end, near, middle, other, [n, m]) = if u < 0.5 {
            (self.from.0, self.bend[0], self.bend[1], self.to.0, [v, u])
        } else {
            (self.to.0, self.bend[1], self.bend[0], self.from.0, [u, v])
        };
        end + (near - end) * (3.0 * n * n * m)
            + (middle - end) * (3.0 * n * m * m)
            + (other - end) * (m * m * m)
    }
}

fn smooth(t: f64) -> f64 {
    t * t * (3.0 - 2.0 * t)
}

/// `from` turned by `part` of the angle to `to`.
fn turned(from: Vec3, to: Vec3, part: f32) -> Vec3 {
    let turn = glam::Quat::from_rotation_arc(from, to);
    (glam::Quat::IDENTITY.slerp(turn, part) * from).normalize_or(to)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f32 = 1.0 / 60.0;

    fn fly(mut travel: CameraTravel) -> Vec<(DVec3, Vec3)> {
        let mut path = Vec::new();
        loop {
            let (position, forward, arrived) = travel.step(FRAME);
            assert!((forward.length() - 1.0).abs() < 1e-3);
            path.push((position, forward));
            if arrived {
                return path;
            }
            assert!(path.len() < 600);
        }
    }

    /// A step to an object in the same room: straight there, in well under a
    /// second, looking the same way.
    #[test]
    fn a_short_way_is_straight() {
        let (a, b) = (DVec3::new(3.0, 2.0, 1.0), DVec3::new(9.0, 3.0, -4.0));
        let up = Some(DVec3::Y);
        let path = fly(CameraTravel::new((a, Vec3::NEG_Z), (b, Vec3::NEG_Z), [up; 2]).unwrap());
        assert!(path.len() < 60, "{}", path.len());
        for (position, forward) in &path {
            let along = (b - a).normalize();
            let off = (*position - a).reject_from_normalized(along).length();
            assert!(off < 1e-6 && forward.abs_diff_eq(Vec3::NEG_Z, 1e-4));
        }
        assert_eq!(path.last().unwrap().0, b);
    }

    /// Between the grounds of two planets, whichever sides they are on: never
    /// through either, to the exact pose, slow at both ends, and looking at
    /// where it goes on the way.
    #[test]
    fn a_way_between_planets_goes_through_neither() {
        let radius = 1.0e6;
        let there = DVec3::new(1.2e7, 3.0e6, -4.0e6);
        let sides = [
            DVec3::X,
            DVec3::NEG_X,
            DVec3::Y,
            DVec3::NEG_Z,
            there.normalize(),
            -there.normalize(),
        ];
        for up in sides {
            for end in sides {
                let from = (up * (radius + 30.0), up.any_orthonormal_vector().as_vec3());
                let to = (
                    there + end * (radius + 30.0),
                    end.any_orthonormal_vector().as_vec3(),
                );
                let path = fly(CameraTravel::new(from, to, [Some(up), Some(end)]).unwrap());
                let seconds = path.len() as f32 * FRAME;
                assert!((2.0..5.0).contains(&seconds), "{seconds}");
                for (position, _) in &path {
                    let low = (position.length().min(position.distance(there))) - radius;
                    assert!(low > 0.0, "{up} to {end}: {low} at {position}");
                }
                assert!(path[0].0.distance(from.0) < 5.0);
                assert_eq!(*path.last().unwrap(), to);
                let (middle, forward) = path[path.len() / 2];
                let ahead = (to.0 - middle).normalize().as_vec3();
                assert!(forward.angle_between(ahead) < 0.05);
            }
        }
    }
}
