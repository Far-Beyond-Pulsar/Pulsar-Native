//! A camera flight on the editor's renderer: it flies its path without a cut,
//! times every frame, keeps a moving and a settled picture a capture, and puts
//! the viewport back.

use std::time::Duration;

use engine_backend::services::render_runtimes::FrameKind;
use engine_backend::subsystems::render::camera_flight::{
    CameraFlight, FlightEvent, FlightKey, FlightPicture, FlightPlan, FlightReport,
};
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};

const SIZE: u32 = 320;
/// Held by each test that flies: a process has one profiler, which one flight
/// at a time borrows.
static PROFILER: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn one_flight_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    PROFILER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    // Without ray queries, as in `editor_bloom_toggle`: Mesa's lavapipe loses
    // the device compiling them, and a flight does not depend on them.
    let features = adapter.features() - wgpu::Features::EXPERIMENTAL_RAY_QUERY;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: helio::required_wgpu_features(features),
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        experimental_features: helio::required_experimental_features(features),
        ..Default::default()
    }))
    .ok()
}

struct Viewport {
    device: wgpu::Device,
    queue: wgpu::Queue,
    texture: wgpu::Texture,
    renderer: HelioRenderer,
}

impl Viewport {
    fn new(usage: wgpu::TextureUsages) -> Option<Self> {
        let (device, queue) = device()?;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: SIZE,
                height: SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | usage,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let scene: engine_backend::scene::SharedScene =
            std::sync::Arc::new(parking_lot::RwLock::new(engine_backend::scene::new_scene()));
        Some(Self {
            device,
            queue,
            texture,
            renderer: HelioRenderer::new(scene),
        })
    }

    fn draw(&mut self) {
        let view = self.texture.create_view(&Default::default());
        self.renderer
            .render_frame(&self.device, &self.queue, &view, SIZE, SIZE, FORMAT);
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }
}

/// Six steps of 0.1 s straight up, the third and the last kept.
fn plan() -> FlightPlan {
    let key = |seconds: f64, y: f64| FlightKey {
        seconds,
        camera: EditorCameraState {
            position: [0.0, y, 0.0],
            yaw: 0.25,
            pitch: -0.1,
        },
    };
    FlightPlan {
        keys: vec![key(0.0, 2.0), key(0.5, 7.0)],
        captures: vec![0.2, 0.5],
        step: Some(0.1),
        animate: false,
        limit_ms: 1.0e-3,
        settle_limit: Duration::from_secs(60),
    }
}

#[test]
fn a_flight_measures_its_path_and_puts_the_viewport_back() {
    let _flying = one_flight_at_a_time();
    let Some(mut viewport) = Viewport::new(wgpu::TextureUsages::COPY_SRC) else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    viewport.draw();
    let before = viewport.renderer.editor_camera_state();
    let (flight, listener) = CameraFlight::new(plan()).expect("a flight");
    viewport.renderer.fly(flight);
    // One flight at a time.
    let (second, refused) = CameraFlight::new(plan()).expect("a flight");
    viewport.renderer.fly(second);
    assert!(matches!(
        refused.events.try_recv(),
        Ok(FlightEvent::Finished(Err(_)))
    ));

    // Nor does the camera leave the path for a pose asked for meanwhile.
    let elsewhere = EditorCameraState {
        position: [500.0, 90.0, 0.0],
        yaw: 1.0,
        pitch: 0.0,
    };
    viewport.renderer.editor_mailbox().fly_camera_to(elsewhere);

    let mut pictures = Vec::new();
    let mut report: Option<FlightReport> = None;
    for _ in 0..3000 {
        viewport.draw();
        while let Ok(event) = listener.events.try_recv() {
            match event {
                FlightEvent::Picture {
                    capture,
                    which,
                    size,
                    pixels,
                    ..
                } => {
                    assert_eq!(size, (SIZE, SIZE));
                    assert_eq!(pixels.len(), (SIZE * SIZE * 4) as usize);
                    pictures.push((capture, which));
                }
                FlightEvent::Finished(outcome) => report = Some(outcome.expect("it flew")),
            }
        }
        if report.is_some() {
            break;
        }
        // Drawn whatever the window's focus, and never idle.
        assert_eq!(viewport.renderer.frame_kind(), FrameKind::Measured);
    }
    let report = report.expect("the flight ended");
    assert!(report.start_settled);
    // Every frame is over so low a limit, so each has its scopes, and the
    // profiler is off again.
    assert_eq!(report.scopes_missing, None);
    assert_eq!(report.scopes.len(), report.frames.len());
    assert!(report.scopes.iter().all(|frame| frame
        .threads
        .iter()
        .any(|thread| thread.scopes.iter().any(|s| s.name == "helio_frame"))));
    assert!(!profiling::is_profiling_enabled());
    let heights: Vec<f64> = report.frames.iter().map(|f| f.camera.position[1]).collect();
    assert_eq!(heights.len(), 6, "{heights:?}");
    for (step, height) in heights.iter().enumerate() {
        assert!((height - (2.0 + step as f64)).abs() < 1e-6, "{heights:?}");
    }
    assert!(report.frames.iter().all(|f| f.interval_ms > 0.0));
    assert!(report.frames.iter().all(|f| f.render_scale > 0.0));
    let kept: Vec<usize> = report.captures.iter().map(|c| c.frame).collect();
    assert_eq!(kept, [2, 5]);
    assert!(report.captures.iter().all(|c| c.settled));
    pictures.sort_by_key(|(capture, which)| (*capture, *which == FlightPicture::Settled));
    assert_eq!(
        pictures,
        [
            (0, FlightPicture::Moving),
            (0, FlightPicture::Settled),
            (1, FlightPicture::Moving),
            (1, FlightPicture::Settled),
        ]
    );

    viewport.draw();
    let after = viewport.renderer.editor_camera_state();
    assert_eq!(after.position, before.position);
    assert_ne!(viewport.renderer.frame_kind(), FrameKind::Measured);
}

#[test]
fn a_flight_ends_when_nobody_listens() {
    let _flying = one_flight_at_a_time();
    let Some(mut viewport) = Viewport::new(wgpu::TextureUsages::COPY_SRC) else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    let (flight, listener) = CameraFlight::new(plan()).expect("a flight");
    viewport.renderer.fly(flight);
    viewport.draw();
    assert_eq!(viewport.renderer.frame_kind(), FrameKind::Measured);
    drop(listener);
    viewport.draw();
    assert_ne!(viewport.renderer.frame_kind(), FrameKind::Measured);
}

/// A target whose pictures cannot be copied is an error, not a validation
/// failure on the shared device.
#[test]
fn a_target_that_cannot_be_copied_ends_the_flight_with_the_reason() {
    let _flying = one_flight_at_a_time();
    let Some(mut viewport) = Viewport::new(wgpu::TextureUsages::empty()) else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    let (flight, listener) = CameraFlight::new(plan()).expect("a flight");
    viewport.renderer.fly(flight);
    for _ in 0..3000 {
        viewport.draw();
        if let Ok(event) = listener.events.try_recv() {
            let FlightEvent::Finished(Err(reason)) = event else {
                panic!("{event:?}");
            };
            assert!(reason.contains("cannot be copied"), "{reason}");
            return;
        }
    }
    panic!("the flight went on");
}

/// A level without a render pipeline shows the status screen, as one whose
/// pipeline builds does. Its frames must not be paced as the user's, which have
/// no limit.
#[test]
fn a_status_screen_is_a_waiting_frame() {
    let Some(mut viewport) = Viewport::new(wgpu::TextureUsages::empty()) else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: status screen");
        return;
    };
    viewport.draw();
    let (status, _) = viewport.renderer.health().expect("a renderer");
    assert!(!status.is_ready(), "{status:?}");
    assert_eq!(viewport.renderer.frame_kind(), FrameKind::Waiting);
}
