//! Friction between two things that turn: a clutch, a differential's plates,
//! a brake, a handbrake.
//!
//! Two sides either turn as one or slip, and which it is follows from how much
//! torque holding them together would take. Solved for a whole step at once,
//! so there is no stiffness to tune and nothing to blow up.

/// One side of a coupling.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Side {
    /// How fast it turns, rad/s.
    pub speed: f32,
    /// How hard it is to spin up, kg m²; above 0.
    pub inertia: f32,
    /// Everything else that turns it, N m.
    pub torque: f32,
}

impl Side {
    /// Its speed after `seconds` without a coupling.
    fn free(&self, seconds: f32) -> f32 {
        self.speed + seconds * self.torque / self.inertia
    }
}

/// The torque `from` gives and `to` gets for the next `seconds`: what makes
/// both turn at one speed at the end of them, or `limit` when that is less.
pub fn join(from: Side, to: Side, limit: f32, seconds: f32) -> f32 {
    let ease = seconds * (1.0 / from.inertia + 1.0 / to.inertia);
    let lock = (from.free(seconds) - to.free(seconds)) / ease;
    lock.clamp(-limit.max(0.0), limit.max(0.0))
}

/// The torque on `side` of something that stands still and holds it with up
/// to `limit`: a brake. It stops a wheel and never turns it back.
pub fn hold(side: Side, limit: f32, seconds: f32) -> f32 {
    let stop = -side.free(seconds) * side.inertia / seconds;
    stop.clamp(-limit.max(0.0), limit.max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: f32 = 1.0 / 480.0;

    fn after(side: Side, torque: f32) -> f32 {
        side.speed + H * (side.torque + torque) / side.inertia
    }

    #[test]
    fn a_strong_coupling_makes_one_speed_and_keeps_the_momentum() {
        let from = Side {
            speed: 300.0,
            inertia: 0.2,
            torque: 150.0,
        };
        let to = Side {
            speed: 100.0,
            inertia: 1.5,
            torque: -40.0,
        };
        let torque = join(from, to, f32::INFINITY, H);
        let (a, b) = (after(from, -torque), after(to, torque));
        assert!((a - b).abs() < 1.0e-3, "{a} {b}");
        let before = from.speed * from.inertia + to.speed * to.inertia + H * 110.0;
        assert!((a * from.inertia + b * to.inertia - before).abs() < 1.0e-3);
    }

    #[test]
    fn a_weak_coupling_slips_at_its_limit() {
        let side = |speed| Side {
            speed,
            inertia: 1.0,
            torque: 0.0,
        };
        assert_eq!(join(side(50.0), side(0.0), 20.0, H), 20.0);
        assert_eq!(join(side(0.0), side(50.0), 20.0, H), -20.0);
        assert_eq!(join(side(50.0), side(0.0), 0.0, H), 0.0);
    }

    #[test]
    fn a_brake_stops_a_wheel_and_does_not_turn_it() {
        let wheel = |speed, torque| Side {
            speed,
            inertia: 1.0,
            torque,
        };
        assert_eq!(hold(wheel(100.0, 0.0), 500.0, H), -500.0);
        let slow = wheel(0.5, 30.0);
        assert!(after(slow, hold(slow, 5000.0, H)).abs() < 1.0e-6);
        // Standing, it takes up what pulls at it and no more.
        assert!((hold(wheel(0.0, 80.0), 5000.0, H) + 80.0).abs() < 1.0e-3);
    }
}
