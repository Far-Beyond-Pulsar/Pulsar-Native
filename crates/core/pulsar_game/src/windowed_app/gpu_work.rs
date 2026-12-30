//! GPU work of the event loop that ends quietly when the device is lost.
//!
//! A loss (a driver reset, a removed GPU) shows up inside whatever wgpu call
//! comes next, and some of those panic instead of returning it: `Device::poll`,
//! the mapped range of a buffer that went with the device, the drop of a
//! swapchain whose image a frame still held. So what the event loop does with
//! the device goes through [`GpuWork::run`], which ends only that work when the
//! device is lost; [`super::recovery`] then replaces the device. A panic on a
//! device that is not lost goes on as it was.

use crate::clock::Instant;
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SharedScene;
use engine_backend::services::device_loss::DeviceLoss;
use std::panic::AssertUnwindSafe;
use std::time::Duration;

/// How long a panic waits to hear that the device was lost: wgpu marks it lost
/// and tells the watcher right after, which may be on another thread.
const LOSS_TOLD_WITHIN: Duration = Duration::from_millis(500);

/// What a caught panic carries.
pub(super) type Panic = Box<dyn std::any::Any + Send>;

/// Runs work on the game's device.
#[derive(Clone, Copy)]
pub(super) struct GpuWork<'a> {
    loss: Option<&'a DeviceLoss>,
    /// The scene whose GPU copy is on the device.
    scene: &'a SharedScene,
}

impl<'a> GpuWork<'a> {
    pub(super) fn new(loss: Option<&'a DeviceLoss>, scene: &'a SharedScene) -> Self {
        Self { loss, scene }
    }

    pub(super) fn is_lost(&self) -> bool {
        self.loss.is_some_and(DeviceLoss::is_lost)
    }

    /// `work`, or `None` when the device was lost in it.
    ///
    /// A panic inside the scene's GPU copy leaves its locks poisoned, and the
    /// next write to the scene would panic on them. The copy is let go of before
    /// this returns, so work that writes the copy runs in a turn with the scene
    /// that the caller ends after it: a tick then finds the scene without one.
    pub(super) fn run<R>(&self, work: impl FnOnce() -> R) -> Option<R> {
        let panic = match std::panic::catch_unwind(AssertUnwindSafe(work)) {
            Ok(done) => return Some(done),
            Err(panic) => panic,
        };
        leave_scene_copy(self.scene);
        let told_by = Instant::now() + LOSS_TOLD_WITHIN;
        while !self.is_lost() {
            if Instant::now() >= told_by {
                std::panic::resume_unwind(panic);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        tracing::warn!("The GPU device was lost while it was in use: that work is dropped");
        None
    }
}

/// Drop something that lives on a device that is or may be lost. Answers the
/// panic, for a caller that does not know yet whether it is.
pub(super) fn let_go(drop_it: impl FnOnce()) -> Option<Panic> {
    let panic = std::panic::catch_unwind(AssertUnwindSafe(drop_it)).err();
    if panic.is_some() {
        tracing::warn!("Letting go of a GPU device panicked, as it can when it is lost");
    }
    panic
}

/// Let go of the scene's GPU copy. The scene is whole without one: the next
/// renderer attaches a new one and fills it (`scene::ensure_gpu_mirror`).
pub(super) fn leave_scene_copy(scene: &SharedScene) {
    let copy = scene.write_traced().world.detach_gpu_mirror();
    let_go(|| drop(copy));
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_backend::scene::{ensure_gpu_mirror, new_scene, SceneWorldExt, SpawnObject};
    use engine_backend::subsystems::render::{DeviceOwner, SceneRenderer, SceneRendererOptions};
    use std::sync::Arc;

    const SIZE: u32 = 64;
    const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

    type Gpu = (Arc<wgpu::Device>, Arc<wgpu::Queue>);

    /// A device of its own instance, as after a loss.
    fn gpu() -> Option<Gpu> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        // Without ray queries: lavapipe loses the device with them.
        let features = adapter.features() - wgpu::Features::EXPERIMENTAL_RAY_QUERY;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: helio::required_wgpu_features(features),
            required_limits: helio::required_wgpu_limits(adapter.limits()),
            experimental_features: helio::required_experimental_features(features),
            ..Default::default()
        }))
        .ok()?;
        Some((Arc::new(device), Arc::new(queue)))
    }

    fn lose(device: &wgpu::Device) {
        device.destroy();
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }

    fn scene_with_a_cube() -> SharedScene {
        let mut scene = new_scene();
        scene
            .world
            .spawn_object(SpawnObject::new("cube"))
            .expect("spawned");
        Arc::new(parking_lot::RwLock::new(scene))
    }

    fn has_copy(scene: &SharedScene) -> bool {
        scene.read().world.gpu_mirror().is_some()
    }

    /// One frame as the window draws it, up to the picture.
    fn draw(renderer: &mut SceneRenderer, (device, _): &Gpu, halfway: impl FnOnce()) {
        let camera = crate::freecam::FreeCam::default().view(renderer);
        let target = device
            .create_texture(&wgpu::TextureDescriptor {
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
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&Default::default());
        let frame = renderer.prepare_frame(&camera.frame_view(1.0), [SIZE, SIZE]);
        halfway();
        renderer.upload_scene();
        let camera = frame.camera.clone();
        drop(frame);
        renderer
            .draw_uploaded(&camera, &target)
            .expect("the frame is drawn");
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("the GPU answers");
    }

    fn renderer((device, queue): &Gpu, scene: &SharedScene) -> SceneRenderer {
        SceneRenderer::new(
            device.clone(),
            queue.clone(),
            scene,
            SIZE,
            SIZE,
            FORMAT,
            SceneRendererOptions::game(DeviceOwner::Renderer, false),
        )
    }

    #[test]
    fn a_panic_without_a_loss_goes_on() {
        let scene = scene_with_a_cube();
        let loss = DeviceLoss::default();
        for loss in [None, Some(&loss)] {
            let work = GpuWork::new(loss, &scene);
            let went_on = std::panic::catch_unwind(AssertUnwindSafe(|| {
                work.run(|| std::panic::resume_unwind(Box::new("a bug")))
            }));
            let panic = went_on.map(|_: Option<()>| ()).expect_err("it goes on");
            assert_eq!(panic.downcast_ref::<&str>(), Some(&"a bug"));
        }
        assert_eq!(GpuWork::new(None, &scene).run(|| 7), Some(7));
    }

    /// A panic in the middle of a write to the copy, as the upload's is on a lost
    /// device: the tick that waits for the turn writes a scene without the copy.
    #[test]
    fn the_tick_after_a_lost_upload_finds_no_broken_copy() {
        let Some((device, queue)) = gpu() else {
            eprintln!("skipping: no GPU adapter available");
            return;
        };
        let loss = DeviceLoss::watch(&device);
        let scene = scene_with_a_cube();
        ensure_gpu_mirror(&mut scene.write(), device.clone(), queue);
        let turn = scene.turn();
        std::thread::scope(|threads| {
            let tick = threads.spawn(|| has_copy_in_turn(&scene));
            let done = GpuWork::new(Some(&loss), &scene).run(|| {
                lose(&device);
                std::panic::resume_unwind(Box::new("the upload panicked"));
            });
            assert!(done.is_none(), "the work ended with the loss");
            drop(turn);
            assert!(!tick.join().expect("the tick goes on"));
        });
    }

    fn has_copy_in_turn(scene: &SharedScene) -> bool {
        let mut scene = scene.write_in_turn();
        scene
            .world
            .spawn_object(SpawnObject::new("another"))
            .expect("the scene is whole");
        scene.world.gpu_mirror().is_some()
    }

    /// The device goes between a frame's camera and its upload: only that frame
    /// is lost, and a renderer on the next device draws the scene.
    #[test]
    fn a_frame_on_a_lost_device_ends_and_the_next_device_draws() {
        let Some((first, second)) = gpu().zip(gpu()) else {
            eprintln!("skipping: no GPU adapter available");
            return;
        };
        let scene = scene_with_a_cube();
        let loss = DeviceLoss::watch(&first.0);
        let work = GpuWork::new(Some(&loss), &scene);
        let mut lost = renderer(&first, &scene);
        work.run(|| draw(&mut lost, &first, || {}))
            .expect("a frame on a whole device is drawn");
        let turn = scene.turn();
        let drawn = work.run(|| draw(&mut lost, &first, || lose(&first.0)));
        drop(turn);
        assert!(loss.is_lost());
        // wgpu may answer every call of the frame without a panic.
        if drawn.is_none() {
            assert!(!has_copy(&scene));
        }
        let_go(|| drop(lost));
        leave_scene_copy(&scene);

        let loss = DeviceLoss::watch(&second.0);
        let mut next = renderer(&second, &scene);
        GpuWork::new(Some(&loss), &scene)
            .run(|| draw(&mut next, &second, || {}))
            .expect("the next device draws");
        assert!(!loss.is_lost() && has_copy(&scene));
    }
}
