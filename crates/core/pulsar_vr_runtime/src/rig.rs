//! Where the room the user stands in (OpenXR's stage) is in the level.
//!
//! The rig only ever turns about the vertical, so the level's floor stays the
//! room's floor: tilting the world with the head's pose would make people
//! sick.

use glam::{DQuat, DVec2, DVec3};
use pulsar_vr::Pose;

use pulsar_settings::editor::vr::Navigation;

/// The stage in the level: stage point `p` is at `origin + turn * p`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rig {
    pub origin: DVec3,
    turn: f64,
    pub(crate) navigation: Navigation,
}

/// The compass heading of `forward`, as the editor camera's yaw: zero along
/// -Z, positive toward +X. `None` looking straight up or down.
fn heading(forward: DVec3) -> Option<f64> {
    (forward.x.hypot(forward.z) > 1e-3).then(|| forward.x.atan2(-forward.z))
}

impl Rig {
    /// Put the stage so the head (`head`, in the stage) is at `eye` in the
    /// level, looking along the editor camera's `yaw`.
    pub fn aligned(eye: DVec3, yaw: f64, head: Pose) -> Self {
        // A heading grows clockwise seen from above; a turn about +Y does not.
        let turn = heading(head.forward()).unwrap_or(0.0) - yaw;
        let mut rig = Self {
            origin: DVec3::ZERO,
            turn,
            ..Self::default()
        };
        rig.origin = eye - rig.rotation() * head.position;
        rig
    }

    fn rotation(&self) -> DQuat {
        DQuat::from_rotation_y(self.turn)
    }

    /// A stage pose in the level.
    pub fn to_world(&self, stage: Pose) -> Pose {
        let rotation = self.rotation();
        Pose {
            position: self.origin + rotation * stage.position,
            rotation: (rotation * stage.rotation).normalize(),
        }
    }

    /// Fly for `dt` seconds: `stick` (right, forward) over the level's floor
    /// the way `head` (in the level) looks, `rise` straight up.
    pub fn fly(&mut self, stick: DVec2, rise: f64, head: Pose, dt: f64) {
        let looking = heading(head.forward()).or_else(|| heading(head.up()));
        let (sin, cos) = looking.unwrap_or(0.0).sin_cos();
        let forward = DVec3::new(sin, 0.0, -cos);
        let right = DVec3::new(cos, 0.0, sin);
        self.origin += (forward * stick.y + right * stick.x) * (self.navigation.flight_speed * dt)
            + DVec3::Y * (rise * self.navigation.vertical_speed * dt);
    }

    /// Turn the user `steps` snap turns (positive: to the right) where they
    /// stand: the head stays where it is.
    pub fn snap_turn(&mut self, steps: i8, head: Pose) {
        let turn = -f64::from(steps) * self.navigation.snap_turn_radians;
        if turn == 0.0 {
            return;
        }
        let about = DQuat::from_rotation_y(turn);
        self.origin = head.position + about * (self.origin - head.position);
        self.turn += turn;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_vr::desktop::head;

    fn near(a: DVec3, b: DVec3) -> bool {
        a.abs_diff_eq(b, 1e-9)
    }

    #[test]
    fn entering_keeps_the_eye_and_the_way_the_camera_looks() {
        let eye = DVec3::new(100.0, 12.0, -40.0);
        for yaw in [0.0, 1.2, -2.5] {
            // Standing off centre in the room, turned, looking a little down.
            let in_stage = head(DVec3::new(0.4, 1.7, -0.3), -0.8, -0.2);
            let rig = Rig::aligned(eye, yaw, in_stage);
            let seen = rig.to_world(in_stage);
            assert!(near(seen.position, eye));
            assert!((heading(seen.forward()).unwrap() - yaw).abs() < 1e-9);
            // The floor stays level.
            assert!((rig.to_world(Pose::default()).up() - DVec3::Y).length() < 1e-9);
            assert!((rig.to_world(Pose::default()).position.y - (12.0 - 1.7)).abs() < 1e-9);
        }
    }

    #[test]
    fn flying_goes_where_the_head_looks_over_the_floor() {
        let mut rig = Rig::default();
        let looking_east_and_down = head(DVec3::ZERO, std::f64::consts::FRAC_PI_2, -0.7);
        rig.fly(DVec2::new(0.0, 1.0), 0.0, looking_east_and_down, 0.5);
        assert!(near(
            rig.origin,
            DVec3::new(rig.navigation.flight_speed * 0.5, 0.0, 0.0)
        ));
        rig.fly(DVec2::new(1.0, 0.0), 1.0, looking_east_and_down, 1.0);
        assert!(near(
            rig.origin,
            DVec3::new(
                rig.navigation.flight_speed * 0.5,
                rig.navigation.vertical_speed,
                rig.navigation.flight_speed
            )
        ));
    }

    #[test]
    fn a_snap_turn_to_the_right_leaves_the_head_where_it_is() {
        let in_stage = head(DVec3::new(0.5, 1.6, 0.2), 0.0, 0.0);
        let mut rig = Rig::aligned(DVec3::new(3.0, 5.0, 7.0), 0.0, in_stage);
        let before = rig.to_world(in_stage);
        rig.snap_turn(1, before);
        let after = rig.to_world(in_stage);
        assert!(near(after.position, before.position));
        assert!(
            (heading(after.forward()).unwrap() - rig.navigation.snap_turn_radians).abs() < 1e-9
        );
    }
}
