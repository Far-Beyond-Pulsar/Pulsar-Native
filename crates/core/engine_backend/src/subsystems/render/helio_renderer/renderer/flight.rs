//! The editor viewport's part of a camera flight
//! ([`super::super::camera_flight`]): it places the camera the run asks for,
//! hides the editor's marks and puts the viewport back.

use super::*;
use crate::subsystems::render::helio_renderer::camera_flight::{
    CameraFlight, DrawnFrame, FlightRun,
};

/// The flight a renderer is making.
pub(super) struct ActiveFlight {
    run: FlightRun,
    /// The viewport's own camera, and the frame delta its host had fixed.
    camera_before: EditorCameraState,
    delta_before: Option<f32>,
}

impl HelioRenderer {
    /// Make `flight` from the next frame. One at a time: a second is refused.
    pub fn fly(&mut self, flight: CameraFlight) {
        if self.flight.is_some() {
            flight.refuse("this viewport is already making a camera flight".into());
            return;
        }
        let camera_before = self.editor_camera_state();
        let delta_before = self.frame_delta_override;
        self.set_capture_view(CaptureView {
            hide_grid: true,
            hide_gizmos: true,
            hide_overlays: true,
        });
        let run = FlightRun::new(flight);
        if let Some(step) = run.step() {
            self.set_frame_delta_override(Some(step));
        }
        self.flight = Some(Box::new(ActiveFlight {
            run,
            camera_before,
            delta_before,
        }));
    }

    /// Whether the world's animation is held still for a flight.
    pub(super) fn flight_freezes_time(&self) -> bool {
        self.flight
            .as_ref()
            .is_some_and(|active| !active.run.animates())
    }

    /// Place the camera for the coming frame.
    pub(super) fn steer_flight(&mut self, now: Instant) {
        let Some(active) = self.flight.as_mut() else {
            return;
        };
        if !active.run.is_heard() {
            self.end_flight(Err("nobody waits for it any more".into()));
            return;
        }
        if let Some((camera, cut)) = active.run.next_camera(now) {
            self.set_editor_camera_state(camera);
            self.view_changed = true;
            self.cut_next_frame |= cut;
        }
    }

    /// Record the frame just drawn.
    pub(super) fn record_flight(
        &mut self,
        inner: &HelioInner,
        req: &FrameRequest<'_>,
        started: Instant,
        driven: bool,
        drawn: bool,
        cpu_ms: f32,
    ) {
        let (camera, altitude) = (self.editor_camera_state(), self.camera_ground.altitude);
        let Some(active) = self.flight.as_mut() else {
            return;
        };
        let SurfaceSpec {
            width,
            height,
            format,
        } = req.surface;
        let outcome = active.run.record(&DrawnFrame {
            renderer: &inner.scene.renderer,
            device: req.device,
            queue: req.queue,
            target: req.view.texture(),
            size: (width, height),
            format,
            drawn,
            started,
            driven,
            cpu_ms,
            phases: &self.last_phases,
            camera,
            altitude,
        });
        if let Some(outcome) = outcome {
            self.end_flight(outcome);
        }
    }

    /// Put the viewport back as it was and tell the listener.
    pub(super) fn end_flight(&mut self, outcome: Result<(), String>) {
        let Some(active) = self.flight.take() else {
            return;
        };
        self.set_capture_view(CaptureView::default());
        self.set_frame_delta_override(active.delta_before);
        self.set_editor_camera_state(active.camera_before);
        self.view_changed = true;
        self.cut_next_frame = true;
        active.run.finish(outcome);
    }
}
