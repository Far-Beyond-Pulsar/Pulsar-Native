//! ABS, traction control and hold.
//!
//! ABS is a slip controller with hysteresis on the pressure's rate of change,
//! as a hydraulic modulator works; traction control takes throttle back in
//! proportion to how fast the spinning wheel's tread skids.

use crate::spec::VehicleSpec;
use crate::state::{BodyMotion, Controls};
use crate::tire::TireForce;

/// Slip over the peak slip past which ABS lets go, and under which it applies
/// again. Between them it holds the pressure.
const ABS_OPEN: f32 = 1.0;
const ABS_CLOSE: f32 = 0.6;
/// How fast it lets go and applies again, shares of the brake a second, for a
/// wheel one peak slip past the threshold.
const ABS_RELEASE_RATE: f32 = 10.0;
const ABS_APPLY_RATE: f32 = 40.0;
/// The least and most of those rates, as multiples: a wheel far past its peak
/// is let go several times as fast.
const ABS_RELEASE_MOST: f32 = 4.0;
const ABS_APPLY_MOST: f32 = 2.0;
/// Below this speed ABS is off, m/s.
const ABS_OFF_BELOW: f32 = 2.0;
/// Traction control leaves the pedal alone up to this skid speed, m/s, and
/// takes all of it this much past that.
const TRACTION_SKID: f32 = 0.5;
const TRACTION_BAND: f32 = 4.0;
/// Slower than this, m/s and rad/s, the vehicle stands.
const HOLD_SPEED: f32 = 0.3;
const HOLD_TURN: f32 = 0.2;

/// How far ABS lets go of a brake, 0 to 1, given how far it had
/// ([`crate::state::WheelState::released`]): open once the wheel brakes past
/// its tire's `peak_slip`, closed again below it. Off when slow, where a
/// locked wheel stops the vehicle anyway.
pub fn abs(
    peak_slip: f32,
    tire: &TireForce,
    forward_speed: f32,
    released: f32,
    seconds: f32,
) -> f32 {
    let slow = forward_speed.is_nan() || forward_speed.abs() < ABS_OFF_BELOW;
    if slow || peak_slip.is_nan() || peak_slip <= 0.0 || !tire.slip.is_finite() {
        return 0.0;
    }
    // How far the tread lags the ground, in peak slips, whichever way the
    // vehicle rolls.
    let braking = -tire.slip * forward_speed.signum() / peak_slip;
    let rate = if braking > ABS_OPEN {
        ABS_RELEASE_RATE * (braking - ABS_OPEN).clamp(0.02, ABS_RELEASE_MOST)
    } else if braking < ABS_CLOSE {
        // Slower the more it has let go: that much tells how slippery it is.
        let gently = (1.0 - released).clamp(0.3, 1.0);
        -ABS_APPLY_RATE * gently * (ABS_CLOSE - braking).clamp(0.02, ABS_APPLY_MOST)
    } else {
        0.0
    };
    (released + rate * seconds).clamp(0.0, 1.0)
}

/// The share of the pedal traction control leaves, 0 to 1: less the faster a
/// driven wheel spins past its peak. `tires` by wheel.
///
/// Proportional to the speed the tread is dragged at, which follows the wheel
/// at once: the engine and wheel then close on it like a first-order system,
/// without a swing. The slip must be past the peak too, so that a fast corner
/// is not taken for spin; alone it lags the wheel at walking pace, and a
/// controller on it would cut and restore in turns.
pub fn traction(spec: &VehicleSpec, tires: &[TireForce]) -> f32 {
    let mut excess = 0.0_f32;
    for (wheel, tire) in spec.wheels.iter().zip(tires) {
        if spec.axles[wheel.axle].drive_share > 0.0 {
            // Either way: the sign of a spinning wheel's slip turns in
            // reverse.
            let slip = tire.slip.abs() / wheel.tire.peak_slip - 1.0;
            let skid = (tire.skid_speed - TRACTION_SKID) / TRACTION_BAND;
            excess = excess.max(slip.min(skid));
        }
    }
    (1.0 - excess).clamp(0.0, 1.0)
}

/// Whether the vehicle holds its own brakes: it stands and nobody touches a
/// pedal.
pub fn holds(controls: &Controls, body: &BodyMotion) -> bool {
    controls.throttle <= 0.0
        && body.linear.length() < HOLD_SPEED
        && body.angular.length() < HOLD_TURN
}
