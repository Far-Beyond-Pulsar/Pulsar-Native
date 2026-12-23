//! Applying the game controller (`pad_control`) to a frame: turning the
//! camera, and flying it or moving the selection.

use super::deferred_pick::PickAction;
use super::*;
use crate::scene::lock::SceneLockExt as _;
use crate::subsystems::render::helio_renderer::pad_control::{
    selection_speed, PadAction, PadDrive, PadRouter, AXIS_VIEW_ZOOM_RATE, LOOK_PITCH_RATE,
    LOOK_YAW_RATE, MOVE_REST_SECONDS,
};

/// What the renderer remembers of the controller between frames.
#[derive(Default)]
pub(super) struct PadControl {
    router: PadRouter,
    /// How long the translation controls have rested during a move.
    rest: f32,
}

/// The middle of the view, where the crosshair is.
const CROSSHAIR: [f32; 2] = [0.5, 0.5];

impl HelioRenderer {
    /// Apply the controller for a frame of `dt` seconds. It turns the camera
    /// and moves the selection itself; what flies the camera is added to
    /// `input`, which then flies it as the keyboard does.
    pub(super) fn apply_pad_input(&mut self, input: &mut CameraInput, dt: f32) {
        let pad = input.pad;
        if !pad.engaged {
            // The keyboard took over, or the viewport stopped taking the
            // controller: a move ends here.
            self.finish_pad_move();
        }
        let translating = pad.translates();
        // The selection the controller may move now, and its pivot. Worked
        // out only while something asks to move: it walks the selection.
        let selection = self
            .inner
            .as_ref()
            .filter(|inner| {
                translating && pad.edit && !pad.fly_camera && !inner.interaction.is_dragging()
            })
            .and_then(|inner| {
                inner
                    .interaction
                    .movable_selection(&self.scene_store.read_traced().world)
            });
        let move_is_stale = self.inner.as_ref().is_some_and(|inner| {
            inner.interaction.is_nudging()
                && ((translating && selection.is_none())
                    || !inner
                        .interaction
                        .nudge_matches_selection(&self.scene_store.read_traced().world))
        });
        if move_is_stale {
            self.finish_pad_move();
            self.pad.router.require_rest();
        }
        let drive = self
            .pad
            .router
            .route(selection.map(|(primary, _)| primary), translating);
        if !pad.engaged {
            return;
        }

        if drive == PadDrive::Selection && translating {
            self.pad.rest = 0.0;
            if let Some((_, pivot)) = selection {
                self.move_selection_by_pad(&pad, pivot, dt);
            }
        } else if self
            .inner
            .as_ref()
            .is_some_and(|inner| inner.interaction.is_nudging())
        {
            self.pad.rest += dt;
            if self.pad.rest >= MOVE_REST_SECONDS {
                self.finish_pad_move();
            }
        }

        if drive == PadDrive::Camera && translating {
            let [right, forward] = pad.move_stick;
            input.right = (input.right + right).clamp(-1.0, 1.0);
            if self.active_view.is_axis_aligned() {
                // The view plane is what the stick pans; the triggers zoom.
                input.up = (input.up + forward).clamp(-1.0, 1.0);
                input.zoom_delta += pad.vertical * AXIS_VIEW_ZOOM_RATE * dt;
            } else {
                input.forward = (input.forward + forward).clamp(-1.0, 1.0);
                input.up = (input.up + pad.vertical).clamp(-1.0, 1.0);
            }
            input.boost |= pad.boost;
        }

        if !self.active_view.is_axis_aligned() {
            let [yaw, pitch] = pad.look;
            self.cam
                .look(yaw * LOOK_YAW_RATE * dt, pitch * LOOK_PITCH_RATE * dt);
        }
    }

    /// The world directions the move stick's right and forward, and the
    /// right trigger, carry the selection: along the ground relative to where
    /// the camera looks, and along the local vertical. An axis-aligned view
    /// moves in its view plane, the triggers toward and away from the viewer.
    fn selection_move_axes(&self) -> (Vec3, Vec3, Vec3) {
        match self.active_view.axis_basis() {
            Some((forward, right, up)) => (right, up, -forward),
            None => {
                let (forward, right, up) = self.cam.level_axes();
                (right, forward, up)
            }
        }
    }

    fn move_selection_by_pad(&mut self, pad: &PadInput, pivot: DVec3, dt: f32) {
        let (right, forward, up) = self.selection_move_axes();
        let distance = if self.active_view.is_orthographic() {
            f64::from(self.ortho_half_height())
        } else {
            (pivot - self.cam.position).length()
        };
        let direction = right * pad.move_stick[0] + forward * pad.move_stick[1] + up * pad.vertical;
        let Some(inner) = self.inner.as_mut() else {
            return;
        };
        let store = self.scene_store.read_traced();
        let mut started = false;
        if !inner.interaction.is_nudging() {
            if !inner.interaction.begin_nudge(&store.world) {
                return;
            }
            started = true;
        }
        // The speed follows the distance as it is now, so an object pushed
        // away keeps crossing the screen at the same rate.
        let delta = direction.as_dvec3() * selection_speed(distance, pad.boost) * f64::from(dt);
        self.gizmo_dirty |= inner.interaction.nudge_by(&store.world, delta);
        if started {
            self.warn_if_selection_is_fixed(&store.world);
        }
    }

    /// End the controller's move of the selection, if one is in progress, and
    /// report it for undo.
    pub(super) fn finish_pad_move(&mut self) {
        self.pad.rest = 0.0;
        let Some(started) = self
            .inner
            .as_mut()
            .and_then(|inner| inner.interaction.finish_nudge())
        else {
            return;
        };
        self.report_completed_move(started);
        self.gizmo_dirty = true;
    }

    /// Run a controller button.
    pub(super) fn handle_pad_action(&mut self, action: PadAction) {
        // A mouse gizmo drag owns the selection until its release.
        if self
            .inner
            .as_ref()
            .is_some_and(|inner| inner.interaction.is_dragging())
        {
            return;
        }
        match action {
            PadAction::Undo => self.step_history_by_pad(ViewportEdit::Undo),
            PadAction::Redo => self.step_history_by_pad(ViewportEdit::Redo),
            PadAction::Select => {
                self.finish_pad_move();
                self.configure_gizmo_view();
                let (origin, direction) = self.build_pick_ray(CROSSHAIR[0], CROSSHAIR[1]);
                let Some(inner) = &self.inner else { return };
                let query = inner.interaction.pick_query(
                    &self.scene_store.read_traced().world,
                    origin,
                    direction,
                );
                self.act_on_pick(query, PickAction::Select);
            }
            // A box of no size is a Shift-click: it adds or removes.
            PadAction::ToggleSelect => self.handle_box_select(CROSSHAIR, CROSSHAIR),
            PadAction::Back => {
                let Some(inner) = self.inner.as_mut() else {
                    return;
                };
                if inner.interaction.is_nudging() {
                    inner
                        .interaction
                        .cancel_nudge(&self.scene_store.read_traced().world);
                    self.pad.router.require_rest();
                    self.pad.rest = 0.0;
                    self.gizmo_dirty = true;
                } else {
                    self.select_object_atomic(None);
                }
            }
        }
    }

    /// Ask the editor for an undo or redo, after any move in progress. A
    /// held stick must be released first: a move begun before the editor
    /// takes the step would start from the state being replaced.
    fn step_history_by_pad(&mut self, step: ViewportEdit) {
        self.finish_pad_move();
        self.pad.router.require_rest();
        self.report_edit(step);
    }
}
