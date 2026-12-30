//! A `Transform`'s rotation as angles and back, so that everything that turns
//! an object agrees on their order (applied Y, X, Z).

use glam::{DQuat, DVec3, EulerRot};

/// The rotation of a `Transform` with these angles in degrees.
pub fn rotation(pitch: f32, yaw: f32, roll: f32) -> DQuat {
    DQuat::from_euler(
        EulerRot::YXZ,
        f64::from(yaw).to_radians(),
        f64::from(pitch).to_radians(),
        f64::from(roll).to_radians(),
    )
}

/// `rotation` as `[pitch, yaw, roll]` degrees, pitch within a quarter turn.
pub fn angles(rotation: DQuat) -> [f32; 3] {
    let (yaw, pitch, roll) = rotation.to_euler(EulerRot::YXZ);
    [pitch, yaw, roll].map(|a| a.to_degrees() as f32)
}

/// The `(yaw, pitch)` in degrees that turn -Z to `direction`. `None` for no
/// direction.
pub fn yaw_pitch_to(direction: DVec3) -> Option<(f32, f32)> {
    let d = direction.try_normalize()?;
    let yaw = (-d.x).atan2(-d.z);
    let pitch = d.y.atan2(d.x.hypot(d.z));
    Some((yaw.to_degrees() as f32, pitch.to_degrees() as f32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_direction_and_its_angles_agree() {
        for direction in [
            DVec3::NEG_Z,
            DVec3::X,
            DVec3::new(1.0, 2.0, 3.0),
            DVec3::new(-4.0, -1.0, 0.5),
        ] {
            let (yaw, pitch) = yaw_pitch_to(direction).unwrap();
            let forward = rotation(pitch, yaw, 0.0) * DVec3::NEG_Z;
            assert!(
                forward.abs_diff_eq(direction.normalize(), 1e-6),
                "{forward}"
            );
        }
        assert!(yaw_pitch_to(DVec3::ZERO).is_none());
    }
}
