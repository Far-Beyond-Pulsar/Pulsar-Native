//! Built-in free-look camera for the game runtime.
//!
//! Active whenever no game camera has been pushed to a window via
//! [`WindowManager::set_camera`].  Provides standard FPS controls:
//!
//! | Input | Action |
//! |-------|--------|
//! | W / S | Forward / Backward |
//! | A / D | Strafe left / right |
//! | Space | Ascend (along the local vertical) |
//! | Left Shift | Descend |
//! | Mouse (captured) | Look |
//! | Left-click | Capture / re-capture cursor |
//! | Escape | Release cursor |
//!
//! Play-in-Editor grabs no cursor: there a drag with a mouse button looks,
//! and F8 ([`EJECT_KEY`]) goes from the player's character to this camera and
//! puts the character down where it flew.
//!
//! It flies as the editor viewport's camera does ([`FlyCamera`]): an f64 eye,
//! level with the ground below (over a planet its up is the local vertical,
//! elsewhere +Y), and faster the higher it is above the ground.
//!
//! While a possessed pawn owns the player's input ([`FreeCam::set_suspended`],
//! driven by the runtime's [`PossessionGate`](crate::possession::PossessionGate))
//! it neither moves nor looks, so it does not fly on the keys the pawn hears.
//!
//! This is a *placeholder* — it is automatically superseded per-window as soon
//! as the game pushes its own camera.

use engine_backend::subsystems::render::{
    altitude_speed_scale, flight_freedom, CameraGround, FlyCamera, PlainLens, SceneRenderer,
};
use glam::{DVec3, Vec3};
use winit::keyboard::KeyCode;

use crate::window::RenderCamera;

/// The key that leaves the player's character to fly, and puts it down where
/// the free camera is (Play-in-Editor; Unreal's key for the same).
pub const EJECT_KEY: KeyCode = KeyCode::F8;

/// How far in front of a 2D world's plane its orthographic camera stands.
const ORTHOGRAPHIC_EYE_Z: f64 = 10.0;

/// Bitflags for currently-held movement keys.
#[derive(Default, Clone, Copy)]
struct KeyState {
    forward: bool,
    backward: bool,
    left: bool,
    right: bool,
    up: bool,
    down: bool,
}

/// Free-look camera — lives on the main thread, updated from winit events.
pub struct FreeCam {
    /// The pose: the eye, and yaw/pitch within the frame of the ground below.
    pub pose: FlyCamera,
    pub coordinate_space: Option<u32>,

    /// Movement speed in units per second near the ground; it grows with the
    /// height above the ground.
    pub move_speed: f32,
    /// Mouse sensitivity — pixels-to-radians scale.
    pub mouse_sensitivity: f32,

    /// The lens, the editor viewport's (`SceneRenderer::plain_lens`) once a
    /// frame was drawn: vertical field of view in radians, near and far.
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
    /// Orthographic view, half the visible height in metres: a 2D world's
    /// ([`place_orthographic`](Self::place_orthographic)).
    pub orthographic_half_height: Option<f32>,

    /// The ground under the eye, from the last frame.
    ground: CameraGround,
    /// How long the last frame was.
    seconds: f32,
    keys: KeyState,
    /// A possessed pawn owns the input: see [`set_suspended`](Self::set_suspended).
    suspended: bool,
}

impl Default for FreeCam {
    fn default() -> Self {
        let (fov_y, near, far) = RenderCamera::PLAIN_LENS;
        Self {
            // Sane default — positioned slightly above and behind origin,
            // facing toward the scene (yaw 0 faces -Z) with a very slight
            // downward tilt. The first rendered frame will show something
            // sensible even with an empty scene.
            pose: FlyCamera::new(DVec3::new(0.0, 3.0, 10.0), 0.0, -0.15),
            coordinate_space: None,
            move_speed: 8.0,
            mouse_sensitivity: 0.002,
            fov_y,
            near,
            far,
            orthographic_half_height: None,
            ground: CameraGround::default(),
            seconds: 0.0,
            keys: KeyState::default(),
            suspended: false,
        }
    }
}

impl FreeCam {
    /// Place the freecam at a world position, looking along world-space yaw
    /// and pitch (about +Y, yaw 0 = -Z), as a level saves its camera. Over a
    /// planet the view is kept once the frame there is known.
    pub fn place(mut self, position: DVec3, yaw: f32, pitch: f32) -> Self {
        self.pose = FlyCamera::new(position, yaw, pitch);
        self
    }

    /// A camera for a level viewed straight on (a 2D world): orthographic,
    /// looking down -Z with +Y up, centred on `centre`, showing
    /// `half_height` metres above and below it. The keys pan it in the plane;
    /// the mouse does not look.
    pub fn place_orthographic(mut self, centre: [f64; 2], half_height: f32) -> Self {
        self.pose = FlyCamera::new(
            DVec3::new(centre[0], centre[1], ORTHOGRAPHIC_EYE_Z),
            0.0,
            0.0,
        );
        self.orthographic_half_height = Some(half_height.max(0.01));
        self
    }

    /// The free camera where `view` is, looking as it does.
    pub fn from_view(view: &RenderCamera) -> Self {
        let mut camera = Self::default();
        camera.pose.set_pose(view.position, view.forward);
        camera.coordinate_space = view.coordinate_space;
        camera
    }

    /// Go where a spectator starts, keeping the speeds and the lens.
    pub fn start_spectating(&mut self, start: crate::game_control::SpectatorStart) {
        self.pose.set_pose(start.position, start.forward);
        self.coordinate_space = start.coordinate_space;
        self.forget_keys();
    }

    /// The camera a level starts with: orthographic when the level's kind is
    /// viewed that way (`level_view_for`), else the free camera at the editor's
    /// saved view.
    pub fn for_level(
        level: &str,
        saved: Option<engine_backend::scene::runtime_level::EditorCamera>,
    ) -> Option<Self> {
        if let Some(half_height) = engine_backend::scene::level_view::level_view_for(level) {
            let centre = saved.map_or([0.0, 0.0], |camera| {
                [camera.position[0], camera.position[1]]
            });
            return Some(Self::default().place_orthographic(centre, half_height));
        }
        let camera = saved?;
        Some(Self::default().place(DVec3::from_array(camera.position), camera.yaw, camera.pitch))
    }

    /// The eye in world space.
    pub fn position(&self) -> DVec3 {
        self.pose.position
    }

    // ── Input ─────────────────────────────────────────────────────────────────

    /// Stand down (or take the input back). A suspended camera ignores keys
    /// and mouse motion and does not move; keys held at the moment it is
    /// suspended are forgotten. The hosts call it every frame with
    /// [`PossessionGate::is_possessed`](crate::possession::PossessionGate::is_possessed):
    /// the pawn that is possessed hears those keys, so the camera must not
    /// fly on them too.
    pub fn set_suspended(&mut self, suspended: bool) {
        if suspended && !self.suspended {
            self.forget_keys();
        }
        self.suspended = suspended;
    }

    /// Take every key as up: from here on the camera may not hear one go up.
    pub fn forget_keys(&mut self) {
        self.keys = KeyState::default();
    }

    pub fn is_suspended(&self) -> bool {
        self.suspended
    }

    /// A key went down or up (`key` numbered as the engine's key events number
    /// it, by winit's [`KeyCode`]).
    pub fn on_key(&mut self, key: i64, pressed: bool) {
        if self.suspended {
            return;
        }
        let held = |keys: &[KeyCode]| keys.iter().any(|&code| code as i64 == key);
        for (codes, down) in [
            (
                &[KeyCode::KeyW, KeyCode::ArrowUp][..],
                &mut self.keys.forward,
            ),
            (
                &[KeyCode::KeyS, KeyCode::ArrowDown],
                &mut self.keys.backward,
            ),
            (&[KeyCode::KeyA, KeyCode::ArrowLeft], &mut self.keys.left),
            (&[KeyCode::KeyD, KeyCode::ArrowRight], &mut self.keys.right),
            (&[KeyCode::Space], &mut self.keys.up),
            (
                &[KeyCode::ShiftLeft, KeyCode::ShiftRight],
                &mut self.keys.down,
            ),
        ] {
            if held(codes) {
                *down = pressed;
            }
        }
    }

    /// Call from `DeviceEvent::MouseMotion { delta }` when the cursor is captured.
    ///
    /// `dx` is raw horizontal pixels (right = positive), `dy` is raw vertical
    /// pixels (down = positive in winit).
    pub fn on_mouse_delta(&mut self, dx: f64, dy: f64) {
        if self.suspended || self.orthographic_half_height.is_some() {
            return;
        }
        // Match the editor camera: moving the mouse right increases yaw, and
        // moving it down (dy > 0) looks down.
        self.pose.look(
            dx as f32 * self.mouse_sensitivity,
            -dy as f32 * self.mouse_sensitivity,
        );
    }

    // ── Update ────────────────────────────────────────────────────────────────

    /// Follow the ground under the eye (`SceneRenderer::camera_ground`, what
    /// the scene's content reports through its ground methods): its local
    /// vertical becomes the camera's up, its height the speed.
    pub fn follow_ground(&mut self, ground: CameraGround) {
        if ground.up.is_some() || self.coordinate_space.is_none() {
            self.pose
                .follow_ground(ground.up, flight_freedom(&ground), self.seconds);
        }
        self.ground = ground;
    }

    /// Advance the camera by `dt` seconds according to currently-held keys:
    /// level within the camera frame (no pitch for movement — FPS style), high
    /// over the ground where it looks, up and down along the local vertical.
    pub fn update(&mut self, dt: f32) {
        self.seconds = dt;
        if self.suspended {
            return;
        }
        let axis = |positive: bool, negative: bool| f32::from(positive) - f32::from(negative);
        if let Some(half_height) = self.orthographic_half_height {
            // Panning in the view's plane at a pace of the view's size.
            let pan = Vec3::new(
                axis(self.keys.right, self.keys.left),
                axis(self.keys.forward, self.keys.backward),
                0.0,
            );
            if pan != Vec3::ZERO {
                self.pose.fly(pan * half_height * 1.5, dt);
            }
            return;
        }
        let direction = Vec3::new(
            axis(self.keys.right, self.keys.left),
            axis(self.keys.up, self.keys.down),
            axis(self.keys.forward, self.keys.backward),
        );
        if direction == Vec3::ZERO {
            return;
        }
        let speed = self.move_speed * altitude_speed_scale(&self.ground) as f32;
        self.pose.fly(direction * speed, dt);
    }

    /// [`update`](Self::update), through the portals of the scene `renderer`
    /// draws.
    pub fn fly(&mut self, dt: f32, renderer: &SceneRenderer) {
        let start = self.position();
        self.update(dt);
        let end = self.position();
        if start == end {
            return;
        }
        let space = self.coordinate_space.unwrap_or_default();
        if let Some((position, rotation, space)) = renderer.traverse_camera(start, end, space) {
            self.pose.transport(position, rotation);
            self.coordinate_space = Some(space);
        }
    }

    // ── Output ────────────────────────────────────────────────────────────────

    /// This frame's view of the scene `renderer` draws: upright on the ground
    /// there, through the editor viewport's lens.
    pub fn view(&mut self, renderer: &mut SceneRenderer) -> RenderCamera {
        let ground = renderer.camera_ground(self.position());
        self.stand(ground, renderer.plain_lens())
    }

    /// [`Self::view`] with the ground and the lens read before, for a free
    /// camera behind a lock.
    pub fn stand(&mut self, ground: CameraGround, lens: PlainLens) -> RenderCamera {
        self.follow_ground(ground);
        (self.fov_y, self.near, self.far) = (lens.fov_y, lens.near, lens.far);
        self.to_render_camera()
    }

    /// Produce a [`RenderCamera`] for this frame.
    pub fn to_render_camera(&self) -> RenderCamera {
        RenderCamera {
            identity: None,
            blend: Default::default(),
            cuts: 0,
            position: self.pose.position,
            coordinate_space: self.coordinate_space,
            forward: self.pose.forward(),
            up: self.pose.frame_up(),
            fov_y: self.fov_y,
            near: self.near,
            far: self.far,
            orthographic_half_height: self.orthographic_half_height,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_backend::subsystems::render::helio_renderer::fly_camera::yaw_pitch;

    fn press(camera: &mut FreeCam, code: KeyCode) {
        camera.on_key(code as i64, true);
    }

    /// Leaving a character shows the same picture, and flies on from there.
    #[test]
    fn it_takes_over_a_view_where_it_is() {
        let start = DVec3::new(3.0, 40.0, -7.0);
        let camera = FreeCam::default().place(start, 35.0, -20.0);
        let view = camera.to_render_camera();
        let mut taken = FreeCam::from_view(&view);
        assert_eq!(taken.position(), start);
        let forward = taken.to_render_camera().forward;
        assert!(forward.abs_diff_eq(view.forward, 1e-4), "{forward}");
        press(&mut taken, KeyCode::KeyW);
        taken.update(1.0);
        let went = (taken.position() - start).normalize().as_vec3();
        let ahead = view.forward.with_y(0.0).normalize();
        assert!(went.abs_diff_eq(ahead, 1e-3), "{went}");
    }

    /// While a pawn is possessed the camera neither flies nor looks, and keys
    /// it was holding when it stood down do not resume by themselves.
    #[test]
    fn a_suspended_camera_ignores_the_keys_and_the_mouse_and_resumes_clean() {
        let start = DVec3::new(0.0, 2.0, 0.0);
        let mut camera = FreeCam::default().place(start, 0.0, 0.0);
        press(&mut camera, KeyCode::KeyW);
        camera.set_suspended(true);
        assert!(camera.is_suspended());
        press(&mut camera, KeyCode::Space);
        camera.on_mouse_delta(500.0, 500.0);
        camera.update(1.0);
        assert_eq!(camera.position(), start, "did not move");
        let forward = camera.to_render_camera().forward;
        assert!(
            forward.abs_diff_eq(
                FreeCam::default()
                    .place(start, 0.0, 0.0)
                    .to_render_camera()
                    .forward,
                1e-6
            ),
            "did not look"
        );

        // Taken back: nothing held over from before, and it flies as ever.
        camera.set_suspended(false);
        camera.update(1.0);
        assert_eq!(camera.position(), start, "W was forgotten while suspended");
        press(&mut camera, KeyCode::Space);
        camera.update(1.0);
        assert!(camera.position().y > start.y);
        camera.on_mouse_delta(100.0, 0.0);
        assert!(!camera.to_render_camera().forward.abs_diff_eq(forward, 1e-3));
    }

    #[test]
    fn a_key_that_went_up_unheard_does_not_fly_the_camera_on() {
        let start = DVec3::new(0.0, 2.0, 0.0);
        let mut camera = FreeCam::default().place(start, 0.0, 0.0);
        press(&mut camera, KeyCode::KeyW);
        camera.forget_keys();
        camera.update(1.0);
        assert_eq!(camera.position(), start);
    }

    /// A 2D world's camera looks straight down -Z through an orthographic lens,
    /// the keys pan it in the plane and the mouse does not turn it.
    #[test]
    fn an_orthographic_camera_pans_in_its_plane_and_does_not_look() {
        let mut camera = FreeCam::default().place_orthographic([3.0, 4.0], 10.0);
        let view = camera.to_render_camera();
        assert_eq!(view.orthographic_half_height, Some(10.0));
        assert!(view.forward.abs_diff_eq(Vec3::NEG_Z, 1e-6));
        assert!(view.up.abs_diff_eq(Vec3::Y, 1e-6));
        camera.on_mouse_delta(400.0, 400.0);
        assert!(camera
            .to_render_camera()
            .forward
            .abs_diff_eq(Vec3::NEG_Z, 1e-6));
        press(&mut camera, KeyCode::KeyW);
        press(&mut camera, KeyCode::KeyD);
        camera.update(1.0);
        let moved = camera.position();
        assert!(
            moved.x > 3.0 && moved.y > 4.0,
            "panned right and up: {moved}"
        );
        assert!(
            (moved.z - 10.0).abs() < 1e-6,
            "stayed in front of the plane"
        );
    }

    /// Without ground the camera keeps +Y up and its base speed.
    #[test]
    fn a_flat_world_flies_with_y_up() {
        let mut camera = FreeCam::default().place(DVec3::new(0.0, 2.0, 0.0), 0.0, 0.0);
        camera.follow_ground(CameraGround::default());
        press(&mut camera, KeyCode::Space);
        camera.update(1.0);
        assert!(camera.to_render_camera().up.abs_diff_eq(Vec3::Y, 1e-6));
        assert!((camera.position() - DVec3::new(0.0, 10.0, 0.0)).length() < 1e-5);
    }

    /// Over a planet the camera stands on the local vertical, keeps the view
    /// it was placed with, flies level with the ground and speeds up with the
    /// height above it; its eye is f64, millions of metres out.
    #[test]
    fn over_a_planet_the_camera_takes_the_local_vertical_and_altitude_speed() {
        let up = DVec3::new(1.0, 1.0, 0.3).normalize();
        let eye = up * 6_371_002.0;
        let forward = Vec3::new(-0.3, 0.2, 0.9).normalize();
        let (yaw, pitch) = yaw_pitch(forward);
        let mut camera = FreeCam::default().place(eye, yaw, pitch);
        camera.follow_ground(CameraGround {
            up: Some(up),
            altitude: Some(2.0),
        });
        let view = camera.to_render_camera();
        assert_eq!(view.position, eye, "the eye is kept exactly");
        assert!(view.up.abs_diff_eq(up.as_vec3(), 1e-5));
        assert!(view.forward.abs_diff_eq(forward, 1e-5));

        // 2 m above the ground: the base speed, level. A millimetre step
        // stays a millimetre (an f32 eye there moves by half metres).
        press(&mut camera, KeyCode::KeyW);
        camera.update(0.001 / camera.move_speed);
        let moved = camera.position() - eye;
        assert!((moved.length() - 0.001).abs() < 1e-6, "{moved:?}");
        assert!(moved.dot(up).abs() < 1e-6, "level with the ground");

        // 1 km up: fifty times faster.
        camera.follow_ground(CameraGround {
            up: Some(up),
            altitude: Some(1_000.0),
        });
        let before = camera.position();
        camera.update(1.0);
        let moved = (camera.position() - before).length();
        assert!(
            (moved - 50.0 * f64::from(camera.move_speed)).abs() < 1e-3,
            "{moved}"
        );
    }
}
