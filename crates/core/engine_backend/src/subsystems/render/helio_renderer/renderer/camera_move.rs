//! Flying the editor camera from the captured input.

use super::super::core::DEFAULT_LOOK_SENSITIVITY;
use super::camera_smoothing::{ease_turn, ease_velocity};
use super::*;

impl HelioRenderer {
    pub(super) fn apply_camera_input(&mut self, dt: f32) {
        let Some(mut input) = self.take_camera_input() else {
            return;
        };
        let before = self.camera_pose();
        self.apply_pad_input(&mut input, dt);
        let driven = [
            input.forward,
            input.right,
            input.up,
            input.mouse_delta_x,
            input.mouse_delta_y,
            input.pan_delta_x,
            input.pan_delta_y,
            input.zoom_delta,
            input.pad.look[0],
            input.pad.look[1],
        ]
        .iter()
        .any(|axis| *axis != 0.0);
        let coasting =
            self.cam_local_velocity != Vec3::ZERO || self.cam_pending_turn != glam::Vec2::ZERO;
        let flown = driven || input.pad.is_active();
        if let Some(mut travel) = self.travel.take().filter(|_| !flown) {
            let (position, forward, arrived) = travel.step(dt);
            self.cam.position = position;
            self.cam.set_forward(forward);
            self.travel = (!arrived).then_some(travel);
            return;
        }
        self.fly_from(&input, dt);
        // Only the user's own flying counts, not the ground lifting a resting camera.
        if (driven || coasting) && self.camera_pose() != before {
            self.camera_moves.fetch_add(1, Ordering::AcqRel);
        }
    }

    /// Drop what is left of the camera's ease: it stands where it is put.
    pub(super) fn stop_coasting(&mut self) {
        self.cam_local_velocity = Vec3::ZERO;
        self.cam_pending_turn = glam::Vec2::ZERO;
    }

    fn camera_pose(&self) -> (DVec3, Vec3, f32) {
        (self.cam.position, self.cam.forward(), self.ortho_boom)
    }

    fn fly_from(&mut self, input: &CameraInput, dt: f32) {
        if self.active_view.is_orthographic() && self.apply_ortho_input(input, dt) {
            self.cam_pending_turn = glam::Vec2::ZERO;
            return;
        }
        // A gizmo drag and an orthographic view are exact.
        let exact = self.active_view.is_orthographic()
            || self
                .inner
                .as_ref()
                .is_some_and(|inner| inner.interaction.is_dragging());
        if exact {
            self.stop_coasting();
        }
        let smoothing = if exact { 0.0 } else { input.smoothing };
        let fly = self.fly_camera(input, smoothing, dt);
        if self.traverse_through_aperture(&fly) {
            return;
        }
        self.keep_camera_out_of_ground(&fly);
        self.cam.position += fly.pan;
    }

    /// Snapshot the camera input and clear its per-frame deltas; `None` when
    /// the input lock is poisoned.
    pub(super) fn take_camera_input(&self) -> Option<CameraInput> {
        match self.camera_input.lock() {
            Ok(mut lock) => {
                let snap = lock.clone();
                lock.clear_transient_deltas();
                Some(snap)
            }
            Err(_) => None,
        }
    }

    /// Orthographic zoom and axis-view input. Returns true when an
    /// axis-aligned view consumed the input.
    pub(super) fn apply_ortho_input(&mut self, input: &CameraInput, dt: f32) -> bool {
        if input.zoom_delta != 0.0 {
            // Scrolling lengthens or shortens the boom arm.
            self.ortho_boom = (self.ortho_boom * (-input.zoom_delta * 0.1).exp())
                .clamp(ORTHO_MIN_BOOM, ORTHO_MAX_BOOM);
        }
        if self.active_view.is_axis_aligned() {
            self.apply_axis_view_input(input, dt);
            return true;
        }
        false
    }

    /// Look and fly the camera from the input; the pan is returned, not applied.
    pub(super) fn fly_camera(&mut self, input: &CameraInput, smoothing: f32, dt: f32) -> FlyMove {
        const LOOK: f32 = 0.0025;
        // A host that never set a sensitivity gets the usual one.
        let look = if input.look_sensitivity > 0.0 {
            LOOK * input.look_sensitivity / DEFAULT_LOOK_SENSITIVITY
        } else {
            LOOK
        };

        let asked = self.cam_pending_turn
            + glam::Vec2::new(input.mouse_delta_x, -input.mouse_delta_y) * look;
        let (turn, later) = ease_turn(asked, smoothing, dt);
        self.cam_pending_turn = later;
        self.cam.look(turn.x, turn.y);

        // Flight stays level near the ground and goes where the eye looks high
        // over it. While traversing, aim W/S through the aperture even when it
        // is above or below the eye.
        let (flight_forward, right, frame_up) = self.cam.flight_axes();
        let fwd = if self.active_space_traversal && !self.active_view.is_orthographic() {
            self.cam.forward()
        } else {
            flight_forward
        };
        // Over ground the scene reports, speed grows with height above it.
        let altitude = altitude_speed_scale(&self.camera_ground) as f32;
        let speed = altitude
            * if input.boost {
                input.move_speed * 3.0
            } else {
                input.move_speed
            };

        // Target local velocity from input (units/sec).
        let target_velocity =
            Vec3::new(input.right * speed, input.up * speed, input.forward * speed);

        let (velocity, way) =
            ease_velocity(self.cam_local_velocity, target_velocity, smoothing, dt);
        self.cam_local_velocity = velocity;

        let before = self.cam.position;
        let steps = [
            (right * way.x).as_dvec3(),
            (frame_up * way.y).as_dvec3(),
            (fwd * way.z).as_dvec3(),
        ];
        self.cam.position += steps[0] + steps[1] + steps[2];
        // Middle-mouse (or Shift + right-click) pans in the view plane.
        let pan = if input.pan_delta_x != 0.0 || input.pan_delta_y != 0.0 {
            const PAN: f32 = 0.01;
            let (_, _, screen_up) = self.camera_basis();
            let pan_speed = PAN * input.move_speed.max(1.0);
            (right * (-input.pan_delta_x) * pan_speed).as_dvec3()
                + (screen_up * input.pan_delta_y * pan_speed).as_dvec3()
        } else {
            DVec3::ZERO
        };
        let end = self.cam.position + pan;
        FlyMove {
            before,
            end,
            steps,
            pan,
        }
    }

    /// Carry the camera through an aperture its move crossed. Returns true
    /// when it was transported (the move is then complete).
    pub(super) fn traverse_through_aperture(&mut self, fly: &FlyMove) -> bool {
        if fly.before != fly.end
            && !self.active_view.is_orthographic()
            && self.active_space_traversal
        {
            // The aperture can be inset into terrain. Sweep before the source
            // ground's endpoint check can clamp the eye back to its own side.
            if let Some((position, rotation, space)) = self.inner.as_ref().and_then(|inner| {
                inner
                    .scene
                    .traverse_camera(fly.before, fly.end, self.camera_space)
            }) {
                self.cam.transport(position, rotation);
                self.camera_space = space;
                self.reset_upscaler_next_frame = true;
                return true;
            }
        }
        false
    }

    /// The editor camera never enters solid ground. From air (a
    /// cave, a dig, above ground) it slides along what it touches: each
    /// axis of the move is kept only if it stays in air. Lifting to the
    /// surface is only for a camera already buried (spawned or teleported
    /// into rock): lifting on contact threw it out of caves.
    pub(super) fn keep_camera_out_of_ground(&mut self, fly: &FlyMove) {
        let lift = |renderer: &mut Self, eye: DVec3| {
            renderer
                .inner
                .as_mut()
                .and_then(|inner| inner.scene.lift_out_of_ground(eye))
        };
        if lift(self, self.cam.position).is_some() {
            if lift(self, fly.before).is_none() {
                let mut pos = fly.before;
                for step in fly.steps {
                    if lift(self, pos + step).is_none() {
                        pos += step;
                    }
                }
                self.cam.position = pos;
            } else if let Some(lifted) = lift(self, self.cam.position) {
                self.cam.position = lifted;
            }
        }
    }
}
