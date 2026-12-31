//! A camera flight on a game played in the editor: the run the editor's
//! viewport makes (`engine_backend`'s `camera_flight`), flying the free
//! camera with the player ejected, so what follows the player's view (level
//! streaming, the systems that see) follows the path.

use engine_backend::subsystems::render::camera_flight::{CameraFlight, DrawnFrame, FlightRun};
use engine_backend::subsystems::render::helio_renderer::fly_camera::direction;
use engine_backend::subsystems::render::{EditorCameraState, FlyCamera};

use super::GameView;
use crate::freecam::FreeCam;

/// A flight asked of a running game.
pub(crate) struct FlightOrder {
    pub flight: CameraFlight,
    /// The ticks a second the game is run at, each drawing a frame.
    pub paced_hz: f32,
}

/// The flight being made, and what it puts back.
pub(super) struct GameFlight {
    run: FlightRun,
    /// The pose the run last asked for, held until it asks for another.
    pose: Option<EditorCameraState>,
    /// The free camera and its space before.
    before: (FlyCamera, Option<u32>),
    /// Whether the player flew the free camera already.
    was_ejected: bool,
}

/// Put `freecam` at `pose`, as the editor's camera is put there.
pub(super) fn place(freecam: &mut FreeCam, pose: EditorCameraState) {
    let position = glam::DVec3::from_array(pose.position);
    freecam
        .pose
        .set_pose(position, direction(pose.yaw, pose.pitch));
    freecam.coordinate_space = None;
}

impl GameView {
    pub(super) fn begin_flight(&mut self, order: FlightOrder) {
        if self.flight.is_some() {
            order
                .flight
                .refuse("this game is already making a camera flight".into());
            return;
        }
        let mut run = FlightRun::new(order.flight);
        run.paced(order.paced_hz);
        self.renderer.renderer.set_frame_delta_override(run.step());
        let freecam = self.freecam.lock();
        self.flight = Some(GameFlight {
            run,
            pose: None,
            before: (freecam.pose, freecam.coordinate_space),
            was_ejected: self.control.is_ejected(),
        });
        drop(freecam);
        self.orders.lock().flying = true;
    }

    /// Where the flight's camera is for the coming frame.
    pub(super) fn steer_flight(&mut self, now: crate::clock::Instant) -> Option<EditorCameraState> {
        let active = self.flight.as_mut()?;
        if !active.run.is_heard() {
            self.end_flight(Err("nobody waits for it any more".into()));
            return None;
        }
        if let Some((pose, cut)) = active.run.next_camera(now) {
            active.pose = Some(pose);
            if cut {
                self.renderer.renderer.cut();
            }
        }
        // A level that began meanwhile takes the player back into the game.
        self.control.set_ejected(true);
        active.pose
    }

    /// The scene clock's step for the coming frame, `passed` of game time.
    pub(super) fn frame_seconds(&self, passed: f32) -> f32 {
        match &self.flight {
            Some(active) if !active.run.animates() => 0.0,
            Some(active) => active.run.step().unwrap_or(passed),
            None => passed,
        }
    }

    /// Record the frame just drawn. The view is at rest when no level is on
    /// its way and the renderer has no picture pending (voxel worlds that
    /// build are part of that).
    pub(super) fn record_flight(
        &mut self,
        started: crate::clock::Instant,
        drawn: bool,
        cpu_ms: f32,
        phases: &[(&'static str, f32)],
        altitude: Option<f64>,
    ) {
        let (building, settling) = self.renderer.picture_pending();
        let driven = building || settling || self.control.is_loading();
        let camera = {
            let freecam = self.freecam.lock();
            let (yaw, pitch) = freecam.pose.world_yaw_pitch();
            EditorCameraState {
                position: freecam.position().to_array(),
                yaw,
                pitch,
            }
        };
        let Some(active) = self.flight.as_mut() else {
            return;
        };
        let outcome = active.run.record(&DrawnFrame {
            renderer: &self.renderer.renderer,
            device: &self.device,
            queue: &self.queue,
            target: &self.out_texture,
            size: (self.width, self.height),
            format: self.format,
            drawn,
            started,
            driven,
            cpu_ms,
            phases,
            camera,
            altitude,
        });
        if let Some(outcome) = outcome {
            self.end_flight(outcome);
        }
    }

    /// Put the camera and the player back and tell the listener; a flight
    /// still waiting to begin is refused.
    pub(crate) fn end_flight(&mut self, outcome: Result<(), String>) {
        let waiting = self.orders.lock().flight.take();
        if let (Some(order), Err(reason)) = (waiting, &outcome) {
            order.flight.refuse(reason.clone());
        }
        let Some(active) = self.flight.take() else {
            return;
        };
        self.renderer.renderer.set_frame_delta_override(None);
        self.renderer.renderer.cut();
        {
            let mut freecam = self.freecam.lock();
            (freecam.pose, freecam.coordinate_space) = active.before;
        }
        if !active.was_ejected {
            self.control.set_ejected(false);
        }
        self.orders.lock().flying = false;
        active.run.finish(outcome);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use engine_backend::services::render_runtimes::{FrameKind, RuntimeRenderer as _};
    use engine_backend::subsystems::render::camera_flight::{
        CameraFlight, FlightEvent, FlightKey, FlightPlan,
    };
    use engine_backend::subsystems::render::{DeviceOwner, SceneRenderer, SceneRendererOptions};
    use parking_lot::{Mutex, RwLock};

    use super::*;
    use crate::game_control::GameControl;

    const SIZE: u32 = 160;

    fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        // Without ray queries, as the engine's flight test.
        let features = adapter.features() - wgpu::Features::EXPERIMENTAL_RAY_QUERY;
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: helio::required_wgpu_features(features),
            required_limits: helio::required_wgpu_limits(adapter.limits()),
            experimental_features: helio::required_experimental_features(features),
            ..Default::default()
        }))
        .ok()
    }

    /// The game's free camera flies the path with the player ejected, and both
    /// are put back.
    #[test]
    fn a_flight_on_a_game_flies_its_free_camera_and_gives_the_player_back() {
        let Some((device, queue)) = device() else {
            eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: a flight on a game");
            return;
        };
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let scene: engine_backend::scene::SharedScene =
            Arc::new(RwLock::new(engine_backend::scene::new_scene()));
        let renderer = SceneRenderer::new(
            Arc::new(device.clone()),
            Arc::new(queue.clone()),
            &scene,
            SIZE,
            SIZE,
            format,
            SceneRendererOptions::game(DeviceOwner::Host, false),
        );
        let orders = Arc::new(Mutex::new(Default::default()));
        let freecam = Arc::new(Mutex::new(FreeCam::default()));
        let control = GameControl::default();
        let mut view = GameView::new(
            renderer,
            scene,
            Arc::clone(&orders),
            Arc::clone(&freecam),
            control.clone(),
            device.clone(),
            queue,
            format,
            SIZE,
            SIZE,
        );
        let before = freecam.lock().position();

        let key = |seconds: f64, y: f64| FlightKey {
            seconds,
            camera: EditorCameraState {
                position: [0.0, y, 0.0],
                yaw: 0.25,
                pitch: -0.1,
            },
        };
        let (flight, listener) = CameraFlight::new(FlightPlan {
            keys: vec![key(0.0, 2.0), key(0.5, 7.0)],
            captures: vec![0.5],
            step: Some(0.1),
            animate: false,
            settle_limit: Duration::from_secs(60),
            limit_ms: 1.0e-3,
        })
        .expect("a flight");
        orders.lock().flight = Some(FlightOrder {
            flight,
            paced_hz: 60.0,
        });

        let (mut report, mut pictures) = (None, 0);
        for _ in 0..3000 {
            view.draw();
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            while let Ok(event) = listener.events.try_recv() {
                match event {
                    FlightEvent::Picture { .. } => pictures += 1,
                    FlightEvent::Finished(outcome) => report = Some(outcome.expect("it flew")),
                }
            }
            if report.is_some() {
                break;
            }
            assert!(control.is_ejected() && orders.lock().flying);
            assert_eq!(view.frame_kind(), FrameKind::Measured);
        }

        let report = report.expect("the flight ended");
        let heights: Vec<f64> = report.frames.iter().map(|f| f.camera.position[1]).collect();
        assert_eq!(heights.len(), 6, "{heights:?}");
        assert!((heights[5] - 7.0).abs() < 1e-6, "{heights:?}");
        assert_eq!(report.paced_hz, Some(60.0));
        assert_eq!(pictures, 2);
        assert_eq!(report.scopes.len(), report.frames.len());
        assert!(report.scopes.iter().all(|frame| frame
            .threads
            .iter()
            .any(|thread| thread.scopes.iter().any(|s| s.name == "Game::Frame"))));
        assert!(!control.is_ejected() && !orders.lock().flying);
        assert_eq!(freecam.lock().position(), before);
        assert_eq!(view.frame_kind(), FrameKind::Interactive);
    }
}
