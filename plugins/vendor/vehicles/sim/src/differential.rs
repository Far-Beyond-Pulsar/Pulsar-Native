//! How two sides share a torque.
//!
//! The clutch-pack model of a limited-slip differential: its friction grows
//! with a preload spring and with the torque that passes through (ramp
//! angles), separately under power and under engine braking.

use crate::spec::Differential;

/// The most torque a differential moves from its faster side to its slower
/// one while `torque` N m comes in ([`crate::coupling::join`]'s limit), N m:
/// 0 when open, infinite when locked. `torque` is positive while the engine
/// drives and negative while it brakes.
pub fn limit(differential: &Differential, torque: f32) -> f32 {
    match *differential {
        Differential::Open => 0.0,
        Differential::Locked => f32::INFINITY,
        Differential::LimitedSlip {
            preload,
            power,
            coast,
        } => {
            let torque = if torque.is_finite() { torque } else { 0.0 };
            let ramp = if torque >= 0.0 { power } else { coast };
            (preload + ramp * torque.abs()).max(0.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_has_its_limit() {
        let slip = Differential::LimitedSlip {
            preload: 50.0,
            power: 0.4,
            coast: 0.2,
        };
        assert_eq!(limit(&Differential::Open, 900.0), 0.0);
        assert_eq!(limit(&Differential::Locked, 0.0), f32::INFINITY);
        assert_eq!(limit(&slip, 1000.0), 450.0);
        assert_eq!(limit(&slip, -1000.0), 250.0);
        assert_eq!(limit(&slip, f32::NAN), 50.0);
    }
}
