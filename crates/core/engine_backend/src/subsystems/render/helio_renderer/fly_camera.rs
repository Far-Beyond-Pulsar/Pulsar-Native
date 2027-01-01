//! The free-flying camera pose shared by the editor viewport and the game's
//! free camera: an f64 eye, and a reference frame whose up follows the local
//! vertical of the ground below (a planet's radial, else +Y), carried along
//! by the smallest rotation as the camera moves, so the horizon stays level
//! and "up" is away from the ground anywhere on a planet. Yaw and pitch are
//! within that frame; yaw 0 looks down the frame's -Z.
//!
//! High over the ground ([`super::camera_ground::flight_freedom`]) it flies
//! where it looks, and what it looks at stays in place while the horizon
//! rolls to whichever planet is nearest: so one flies to another planet.

use glam::{DVec3, Quat, Vec3};

/// Pitch is kept within this many radians of level.
pub const PITCH_LIMIT: f32 = 1.5;

/// How fast the frame turns to another up, radians per second: around the
/// Earth in seconds is slower.
const TURNS: f32 = 3.0;

#[derive(Clone, Copy, Debug)]
pub struct FlyCamera {
    /// The eye in world space, in f64: a planet's surface is millions of
    /// metres from the origin.
    pub position: DVec3,
    /// Yaw and pitch relative to `frame`.
    yaw: f32,
    pitch: f32,
    /// The reference frame (local to world).
    frame: Quat,
    /// A world-space view direction to restore once the frame at a newly set
    /// position is known (the next [`Self::follow_ground`]).
    pending_forward: Option<Vec3>,
    /// From 0, level flight near the ground, to 1, flight where it looks.
    freedom: f32,
}

impl FlyCamera {
    /// Place the eye at the new position and rotate the whole flight frame.
    pub fn transport(&mut self, position: DVec3, rotation: glam::DQuat) {
        self.position = position;
        self.frame = (rotation.as_quat() * self.frame).normalize();
        self.pending_forward = None;
    }

    /// At `position`, looking along world-space yaw and pitch (about +Y,
    /// yaw 0 = -Z): the convention a level's saved camera uses.
    pub fn new(position: DVec3, yaw: f32, pitch: f32) -> Self {
        let mut camera = Self {
            position,
            yaw: 0.0,
            pitch: 0.0,
            frame: Quat::IDENTITY,
            pending_forward: None,
            freedom: 0.0,
        };
        camera.set_pose(position, direction(yaw, pitch));
        camera
    }

    /// Move to `position` looking along the world-space `forward`. Over a
    /// voxel world the frame there is known at the next
    /// [`Self::follow_ground`], which keeps `forward`.
    pub fn set_pose(&mut self, position: DVec3, forward: Vec3) {
        self.position = position;
        self.frame = Quat::IDENTITY;
        self.set_forward(forward);
        self.pending_forward = Some(forward);
    }

    /// Follow the local vertical `up` at the eye (`None`: nothing has one
    /// there, +Y), `seconds` after the last time: from one planet's to
    /// another's it turns over a moment. `freedom`: from 0, the view turns with
    /// the vertical, to 1, only the horizon does.
    pub fn follow_ground(&mut self, up: Option<DVec3>, freedom: f32, seconds: f32) {
        self.freedom = freedom.clamp(0.0, 1.0);
        let target = up.map_or(Vec3::Y, |up| up.as_vec3()).normalize_or(Vec3::Y);
        match self.pending_forward.take() {
            // A pose set from outside: its view direction within the frame at it.
            Some(forward) => {
                self.frame = Quat::from_rotation_arc(Vec3::Y, target);
                self.set_forward(forward);
            }
            None => {
                let view = self.forward();
                // Looking along the vertical (at the planet ahead, or away
                // from the one behind) no way round is level: it keeps its own.
                let level = 1.0 - self.freedom * along(view, target);
                let frame = transported(self.frame, target, TURNS * seconds * level);
                if self.freedom > 0.0 && frame != self.frame {
                    let carried = frame * direction(self.yaw, self.pitch);
                    self.frame = frame;
                    self.set_forward(carried.lerp(view, self.freedom).normalize_or(view));
                } else {
                    self.frame = frame;
                }
            }
        }
    }

    /// Turn by `yaw` and `pitch` radians within the frame. In free flight
    /// looking up goes on past the vertical, and tilts the frame.
    pub fn look(&mut self, yaw: f32, pitch: f32) {
        self.yaw += yaw;
        let wanted = self.pitch + pitch;
        self.pitch = wanted.clamp(-PITCH_LIMIT, PITCH_LIMIT);
        let past = (wanted - self.pitch) * self.freedom;
        if past != 0.0 {
            let right = self.basis().1;
            self.frame = (Quat::from_axis_angle(right, past) * self.frame).normalize();
        }
    }

    /// Point the camera along a world-space direction within its frame.
    pub fn set_forward(&mut self, forward: Vec3) {
        (self.yaw, self.pitch) = local_yaw_pitch(self.frame, forward);
    }

    /// World-space forward, right and up of the view.
    pub fn basis(&self) -> (Vec3, Vec3, Vec3) {
        basis(self.frame, self.yaw, self.pitch)
    }

    /// The view direction in world space.
    pub fn forward(&self) -> Vec3 {
        self.basis().0
    }

    /// The frame's up: the local vertical the view is built with.
    pub fn frame_up(&self) -> Vec3 {
        self.frame * Vec3::Y
    }

    /// The level movement axes: forward along the horizontal view direction,
    /// right, and the local vertical.
    pub fn level_axes(&self) -> (Vec3, Vec3, Vec3) {
        let (sy, cy) = self.yaw.sin_cos();
        (
            self.frame * Vec3::new(sy, 0.0, -cy),
            self.frame * Vec3::new(cy, 0.0, sy),
            self.frame_up(),
        )
    }

    /// The axes it flies along: [`Self::level_axes`] near the ground, forward
    /// where it looks high over it.
    pub fn flight_axes(&self) -> (Vec3, Vec3, Vec3) {
        let (level, right, up) = self.level_axes();
        let forward = level.lerp(self.forward(), self.freedom);
        (forward.normalize_or(level), right, up)
    }

    /// Move by `velocity` (right, up, forward along [`Self::flight_axes`],
    /// units per second) for `dt` seconds.
    pub fn fly(&mut self, velocity: Vec3, dt: f32) {
        let (forward, right, up) = self.flight_axes();
        self.position += (right * velocity.x * dt).as_dvec3()
            + (up * velocity.y * dt).as_dvec3()
            + (forward * velocity.z * dt).as_dvec3();
    }

    /// Yaw and pitch of the world-space view direction (about +Y),
    /// independent of the frame: what a level saves.
    pub fn world_yaw_pitch(&self) -> (f32, f32) {
        yaw_pitch(self.forward())
    }

    /// Yaw and pitch within the frame.
    pub fn local_yaw_pitch(&self) -> (f32, f32) {
        (self.yaw, self.pitch)
    }
}

/// View direction for yaw (about +Y, 0 = -Z) and pitch.
pub fn direction(yaw: f32, pitch: f32) -> Vec3 {
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    Vec3::new(sy * cp, sp, -cy * cp)
}

/// Inverse of [`direction`].
pub fn yaw_pitch(forward: Vec3) -> (f32, f32) {
    let f = forward.normalize_or(Vec3::NEG_Z);
    (f.x.atan2(-f.z), f.y.clamp(-1.0, 1.0).asin())
}

/// Yaw and (clamped) pitch of a world-space direction within `frame`.
fn local_yaw_pitch(frame: Quat, forward: Vec3) -> (f32, f32) {
    let (yaw, pitch) = yaw_pitch(frame.inverse() * forward);
    (yaw, pitch.clamp(-PITCH_LIMIT, PITCH_LIMIT))
}

/// World-space forward, right and up for yaw and pitch within `frame`.
fn basis(frame: Quat, yaw: f32, pitch: f32) -> (Vec3, Vec3, Vec3) {
    let forward = frame * direction(yaw, pitch);
    let (sy, cy) = yaw.sin_cos();
    let right = frame * Vec3::new(cy, 0.0, sy);
    let up = right.cross(forward).normalize_or_zero();
    (forward, right, up)
}

/// How much `view` runs along `up` or against it: 0 from 25 degrees off, 1
/// within 8.
fn along(view: Vec3, up: Vec3) -> f32 {
    let t = ((view.dot(up).abs() - 0.906) / (0.990 - 0.906)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// How far each part of a frame's up may be from the vertical and still be on
/// it: a few roundings, and far less than a pixel's angle.
const LEVEL: f32 = 1e-6;

/// `frame` turned by the smallest rotation that takes its up to `up`, by at
/// most `most` radians. A frame that is there already is kept bit for bit: a
/// turn of nothing rounds, and the view of a camera at rest would change by its
/// last bit every frame, so nothing that waits for a still view would settle.
fn transported(frame: Quat, up: Vec3, most: f32) -> Quat {
    if (frame * Vec3::Y).abs_diff_eq(up, LEVEL) {
        return frame;
    }
    let turn = Quat::from_rotation_arc(frame * Vec3::Y, up);
    let angle = Quat::IDENTITY.angle_between(turn);
    let part = if angle > most { most / angle } else { 1.0 };
    (Quat::IDENTITY.slerp(turn, part) * frame).normalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_camera_at_rest_keeps_its_view_bit_for_bit() {
        for i in 0..2000 {
            // Directions all over the sphere.
            let y = 1.0 - (f64::from(i) + 0.5) / 1000.0;
            let turn = f64::from(i) * 2.399_963;
            let around = (1.0 - y * y).sqrt();
            let up = DVec3::new(around * turn.cos(), y, around * turn.sin());
            let mut camera = FlyCamera::new(up * 6.4e6, 0.4, -0.2);
            // Come to it from a vertical beside it, as a camera that moved.
            let beside = (up + DVec3::new(0.01, 0.02, -0.01)).normalize();
            camera.follow_ground(Some(beside), 0.0, 1.0 / 60.0);
            for _ in 0..60 {
                camera.follow_ground(Some(up), 0.0, 1.0 / 60.0);
            }
            let still = camera.basis();
            for _ in 0..60 {
                camera.follow_ground(Some(up), 0.0, 1.0 / 60.0);
                assert_eq!(camera.basis(), still, "vertical {up}");
            }
        }
    }

    #[test]
    fn world_frame_matches_the_legacy_yaw_pitch_convention() {
        let (forward, right, up) = basis(Quat::IDENTITY, 0.0, 0.0);
        assert!(
            forward.abs_diff_eq(Vec3::NEG_Z, 1e-6)
                && right.abs_diff_eq(Vec3::X, 1e-6)
                && up.abs_diff_eq(Vec3::Y, 1e-6)
        );
        let d = direction(0.7, -0.3);
        let (yaw, pitch) = yaw_pitch(d);
        assert!((yaw - 0.7).abs() < 1e-5 && (pitch + 0.3).abs() < 1e-5);
    }

    #[test]
    fn the_frame_follows_the_local_vertical_with_a_level_horizon() {
        // 30 degrees from the pole of a planet centred at the origin.
        let local_up = Vec3::new(0.5, 0.866_025_4, 0.0);
        let frame = transported(Quat::IDENTITY, local_up, f32::MAX);
        assert!((frame * Vec3::Y).abs_diff_eq(local_up, 1e-5));
        for yaw in [0.0, 1.0, 2.5, -2.0] {
            let (forward, right, up) = basis(frame, yaw, 0.0);
            // Level: forward and right horizontal, up is the local vertical.
            assert!(
                forward.dot(local_up).abs() < 1e-5 && right.dot(local_up).abs() < 1e-5,
                "yaw {yaw}"
            );
            assert!(up.abs_diff_eq(local_up, 1e-5), "yaw {yaw}");
        }
        // A world-space direction survives the round trip through the frame.
        let wanted = Vec3::new(0.3, -0.4, -0.8).normalize();
        let (yaw, pitch) = local_yaw_pitch(frame, wanted);
        assert!(basis(frame, yaw, pitch).0.abs_diff_eq(wanted, 1e-5));
    }

    #[test]
    fn carrying_the_frame_over_the_planet_has_no_jumps() {
        let mut frame = Quat::IDENTITY;
        let mut previous = basis(frame, 0.4, -0.2).0;
        for step in 1..=450 {
            let angle = (step as f32 * 0.1).to_radians();
            let up = Vec3::new(angle.sin(), angle.cos(), 0.0);
            frame = transported(frame, up, TURNS / 60.0);
            let forward = basis(frame, 0.4, -0.2).0;
            // The view turns only as much as the vertical does.
            assert!(
                forward.angle_between(previous) <= 0.1f32.to_radians() * 1.01,
                "step {step}"
            );
            previous = forward;
        }
    }

    /// A pose set on a planet keeps its view direction once the frame there
    /// is known, and then stands on the local vertical.
    #[test]
    fn a_set_pose_keeps_its_view_and_takes_the_local_vertical() {
        let up = DVec3::new(1.0, 1.0, 0.3).normalize();
        let eye = up * 6_371_002.0;
        let wanted = Vec3::new(0.2, 0.1, -0.9).normalize();
        let mut camera = FlyCamera::new(DVec3::ZERO, 0.0, 0.0);
        camera.set_pose(eye, wanted);
        camera.follow_ground(Some(up), 0.0, 0.0);
        assert!(camera.forward().abs_diff_eq(wanted, 1e-5));
        assert!(camera.frame_up().abs_diff_eq(up.as_vec3(), 1e-5));
        // Flying forward stays level: the height above the centre holds to
        // first order, and the f64 eye moves by sub-millimetre steps.
        let before = camera.position;
        camera.fly(Vec3::new(0.0, 0.0, 0.001), 1.0);
        let moved = camera.position - before;
        assert!((moved.length() - 0.001).abs() < 1e-6, "{moved:?}");
        assert!(moved.dot(up).abs() < 1e-6);
    }

    /// From one planet to the one above it: the horizon rolls over in about a
    /// second, not in a frame, and ends upright there.
    #[test]
    fn another_planets_up_is_taken_over_a_moment() {
        let mut camera = FlyCamera::new(DVec3::ZERO, 0.3, 0.1);
        camera.follow_ground(Some(DVec3::Y), 0.0, 0.0);
        let mut frames = 0;
        while !camera.frame_up().abs_diff_eq(Vec3::NEG_Y, 1e-3) {
            let before = camera.frame_up();
            camera.follow_ground(Some(DVec3::NEG_Y), 0.0, 1.0 / 60.0);
            let turned = before.angle_between(camera.frame_up());
            assert!(turned < 0.051, "frame {frames}: {turned}");
            frames += 1;
            assert!(frames < 70);
        }
        assert!(frames > 50, "{frames}");
    }

    /// High over a planet, forward held with another planet in view arrives
    /// there: the way the eye looks does not turn when the other's ground
    /// becomes the nearest, and near it the horizon is that planet's.
    #[test]
    fn forward_flies_to_the_planet_in_view() {
        let there = DVec3::new(4.0e7, 1.0e7, -2.0e7);
        let radius = 1.0e6;
        let mut camera = FlyCamera::new(DVec3::Y * 2.0e6, 0.0, 0.0);
        let aim = (there - camera.position).normalize().as_vec3();
        camera.follow_ground(Some(DVec3::Y), 1.0, 0.0);
        camera.set_forward(aim);
        let mut frames = 0;
        loop {
            let from_here = camera.position.length() - radius;
            let from_there = camera.position.distance(there) - radius;
            let (up, altitude) = if from_here < from_there {
                (camera.position, from_here)
            } else {
                (camera.position - there, from_there)
            };
            if altitude < 5_000.0 {
                break;
            }
            camera.follow_ground(Some(up.normalize()), 1.0, 1.0 / 60.0);
            camera.fly(Vec3::Z * altitude as f32, 1.0 / 60.0);
            assert!(camera.forward().angle_between(aim) < 0.01, "frame {frames}");
            frames += 1;
            assert!(frames < 2_000);
        }
        assert!(camera.position.distance(there) < radius + 5_000.0);
        // Down there it stands upright, whatever it looked at.
        let up = (camera.position - there).normalize();
        for _ in 0..120 {
            camera.follow_ground(Some(up), 0.0, 1.0 / 60.0);
        }
        assert!(camera.frame_up().abs_diff_eq(up.as_vec3(), 1e-3));
    }

    /// In space there is no straight up to stop at; near the ground there is.
    #[test]
    fn looking_up_goes_on_past_the_vertical_in_free_flight() {
        for freedom in [0.0, 1.0] {
            let mut camera = FlyCamera::new(DVec3::ZERO, 0.0, 0.0);
            camera.follow_ground(Some(DVec3::Y), freedom, 0.0);
            for _ in 0..100 {
                camera.look(0.0, 0.03);
            }
            let turned = if freedom == 0.0 { PITCH_LIMIT } else { 3.0 };
            let expected = Vec3::new(0.0, turned.sin(), -turned.cos());
            assert!(camera.forward().abs_diff_eq(expected, 1e-3), "{freedom}");
        }
    }

    #[test]
    fn flat_worlds_keep_y_up() {
        let mut camera = FlyCamera::new(DVec3::new(1.0, 2.0, 3.0), 0.4, -0.2);
        camera.follow_ground(None, 0.0, 0.0);
        assert!(camera.frame_up().abs_diff_eq(Vec3::Y, 1e-6));
        let (yaw, pitch) = camera.world_yaw_pitch();
        assert!((yaw - 0.4).abs() < 1e-5 && (pitch + 0.2).abs() < 1e-5);
    }
}
