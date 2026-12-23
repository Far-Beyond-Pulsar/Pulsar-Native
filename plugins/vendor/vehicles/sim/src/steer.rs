//! From the steering wheel to each wheel's angle.

use glam::Vec3;

use crate::spec::{SteeringSpec, VehicleSpec};
use crate::state::BodyMotion;

/// The body's slide is only steered against above this speed, m/s.
const SLIDING_ABOVE: f32 = 3.0;

/// The steering angle `seconds` after `angle`, radians, positive to the
/// right: towards `input` (-1 to 1) of the largest angle at this speed, as
/// fast as the wheels turn, with the counter-steering help.
pub fn advance(
    steering: &SteeringSpec,
    input: f32,
    body: &BodyMotion,
    angle: f32,
    seconds: f32,
) -> f32 {
    let speed = body.linear.length();
    let mut target = input.clamp(-1.0, 1.0) * steering.max_angle.at(speed);
    if steering.counter_steer > 0.0 && speed > SLIDING_ABOVE {
        // Towards where the body goes, by the angle of its slide.
        let right = body.linear.dot(body.rotation * Vec3::X);
        let forward = body.forward_speed();
        if forward > 0.0 {
            let fade = ((speed - SLIDING_ABOVE) / SLIDING_ABOVE).min(1.0);
            target += steering.counter_steer * fade * right.atan2(forward);
        }
    }
    let most = steering.max_angle.peak();
    let target = target.clamp(-most, most);
    let turn = steering.rate * seconds.max(0.0);
    let angle = if angle.is_finite() { angle } else { 0.0 };
    let result = angle + (target - angle).clamp(-turn, turn);
    if result.is_finite() {
        result.clamp(-most, most)
    } else {
        angle
    }
}

/// The angle of wheel `index` at the steering angle `angle`, radians: its
/// axle's share, turned more on the inside of the bend.
pub fn wheel_angle(spec: &VehicleSpec, index: usize, angle: f32) -> f32 {
    let Some(wheel) = spec.wheels.get(index) else {
        return 0.0;
    };
    let axle = angle * spec.axles[wheel.axle].steer;
    // Ackermann: all wheels roll about one centre on the pivot's line,
    // `tan d_w = L tan d / (L - x tan d)`.
    let ahead = spec.steering.pivot - wheel.mount.z;
    let (mut middle, mut count) = (0.0, 0.0);
    for (_, other) in spec.wheels_of(wheel.axle) {
        middle += other.mount.x;
        count += 1.0;
    }
    let aside = wheel.mount.x - middle / f32::max(count, 1.0);
    let rest = ahead - aside * axle.tan();
    if ahead.abs() < 0.01 || rest * ahead <= 0.0 {
        return axle.clamp(-1.5, 1.5);
    }
    let true_angle = (ahead * axle.tan() / rest).atan();
    let result = axle + spec.steering.ackermann * (true_angle - axle);
    if result.is_finite() {
        result.clamp(-1.5, 1.5)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample;

    #[test]
    fn the_inner_wheel_turns_further_and_both_about_one_centre() {
        let spec = sample::hatchback();
        let (left, right) = (wheel_angle(&spec, 0, 0.3), wheel_angle(&spec, 1, 0.3));
        assert!(right > 0.3 && left < 0.3, "{left} {right}");
        // Both axle lines meet the rear axle's line at one point.
        let centre = |i: usize, angle: f32| spec.wheels[i].mount.x + 2.5 / angle.tan();
        assert!((centre(0, left) - centre(1, right)).abs() < 1.0e-3);
        assert_eq!(wheel_angle(&spec, 2, 0.3), 0.0);
    }
}
