//! Where a player in a headset is in a game. The game's camera says where the
//! player's head is and which way they face; the headset adds what the player
//! does in their room around that.
//!
//! The room (OpenXR's stage: metres, +Y up, floor level) is tied to the camera
//! by the head's place at the moment of [`Seat::new`]: from then on the head
//! there is the camera's eye, facing the camera's heading. Only headings are
//! taken from either, so the horizon stays level whatever the camera or the
//! head was pitched or rolled by.

use glam::DVec3;

use crate::Pose;

/// A pose at `position` facing the way `forward` points along the ground, with
/// `up` as its up. `head_up` is the up of whatever looks: it gives the heading
/// when looking straight down or up.
pub fn level_facing(position: DVec3, forward: DVec3, head_up: DVec3, up: DVec3) -> Pose {
    let up = up.normalize_or(DVec3::Y);
    let flat = |direction: DVec3| direction - up * direction.dot(up);
    let mut heading = flat(forward);
    if heading.length_squared() < 1e-6 {
        // Looking down, the top of the view points ahead; looking up, back.
        heading = flat(head_up) * -forward.dot(up).signum();
    }
    let heading = heading.normalize_or(flat(DVec3::NEG_Z).normalize_or(DVec3::X));
    Pose::looking_at(position, position + heading, up)
}

/// The place in the room the game's camera stands for.
#[derive(Clone, Copy, Debug)]
pub struct Seat {
    origin: Pose,
}

impl Seat {
    /// Seat the player with their head at `head` in the stage.
    pub fn new(head: Pose) -> Self {
        Self {
            origin: level_facing(head.position, head.forward(), head.up(), DVec3::Y),
        }
    }

    /// Where `stage` (an eye, a hand) is in the world, seated at `anchor`: the
    /// camera's eye and heading, as [`level_facing`] gives them.
    pub fn to_world(&self, anchor: Pose, stage: Pose) -> Pose {
        anchor.then(self.origin.relative(stage))
    }
}

#[cfg(test)]
mod tests {
    use glam::DQuat;

    use super::*;

    fn head(yaw: f64, pitch: f64, at: DVec3) -> Pose {
        Pose::new(
            at,
            DQuat::from_rotation_y(yaw) * DQuat::from_rotation_x(pitch),
        )
    }

    #[test]
    fn the_seated_head_is_the_camera_eye_facing_its_heading() {
        let sat = head(1.2, 0.3, DVec3::new(0.4, 1.6, -0.2));
        let seat = Seat::new(sat);
        let eye = DVec3::new(10.0, 5.0, 3.0);
        // A camera looking east and down.
        let anchor = level_facing(eye, DVec3::new(1.0, -1.0, 0.0), DVec3::Y, DVec3::Y);
        let world = seat.to_world(anchor, sat);
        assert!(world.position.abs_diff_eq(eye, 1e-9));
        // Facing east, keeping the head's own pitch, level.
        let expected = DVec3::new(0.3_f64.cos(), 0.3_f64.sin(), 0.0);
        assert!(world.forward().abs_diff_eq(expected, 1e-9));
        assert!(world.right().y.abs() < 1e-9);
    }

    #[test]
    fn a_step_in_the_room_is_a_step_the_way_the_camera_faces() {
        let sat = head(0.0, 0.0, DVec3::new(0.0, 1.6, 0.0));
        let seat = Seat::new(sat);
        let anchor = level_facing(DVec3::ZERO, DVec3::X, DVec3::Y, DVec3::Y);
        // Half a metre ahead (-Z in the stage) and a crouch.
        let moved = head(0.0, 0.0, DVec3::new(0.0, 1.1, -0.5));
        let world = seat.to_world(anchor, moved);
        assert!(world.position.abs_diff_eq(DVec3::new(0.5, -0.5, 0.0), 1e-9));
    }

    #[test]
    fn a_camera_looking_straight_down_faces_the_top_of_its_view() {
        let anchor = level_facing(DVec3::ZERO, DVec3::NEG_Y, DVec3::NEG_Z, DVec3::Y);
        assert!(anchor.forward().abs_diff_eq(DVec3::NEG_Z, 1e-9));
        let anchor = level_facing(DVec3::ZERO, DVec3::Y, DVec3::Z, DVec3::Y);
        assert!(anchor.forward().abs_diff_eq(DVec3::NEG_Z, 1e-9));
    }

    #[test]
    fn on_a_planet_the_room_stands_on_the_local_vertical() {
        let up = DVec3::X;
        let anchor = level_facing(DVec3::ZERO, DVec3::NEG_Z, DVec3::X, up);
        let sat = head(0.0, 0.0, DVec3::new(0.0, 1.6, 0.0));
        let seat = Seat::new(sat);
        let stood = seat.to_world(anchor, head(0.0, 0.0, DVec3::new(0.0, 2.0, 0.0)));
        assert!(stood.position.abs_diff_eq(DVec3::new(0.4, 0.0, 0.0), 1e-9));
        assert!(stood.up().abs_diff_eq(up, 1e-9));
    }
}
