//! The plugin as a game links it: another plugin changes the tint through the api, and the picture
//! has its colour. Needs a GPU device; without one the picture is skipped.

use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_backend::scene::{SharedScene, new_scene};
use engine_backend::subsystems::render::{
    DeviceOwner, FrameProjection, FrameView, SceneRenderer, SceneRendererOptions,
};
use pulsar_scene_model::attachments::{self, NewInstance};
use pulsar_scenedb::{Entity, World};
use tint_example_api::ScreenTint;
use tint_example_plugin::ScreenTintComponent;

use default_pipelines_plugin as _;

const DEFERRED: &str = "plugins/Default Pipelines/default/Deferred.rendergraph";
const SIZE: u32 = 64;

/// An object with a tint, and the instance of the component.
fn tinted(world: &mut World) -> Entity {
    let object = world.spawn();
    let class = NewInstance::new(ScreenTint::CLASS);
    let instance = attachments::spawn_instance(world, object, class).unwrap();
    world.insert(instance, ScreenTintComponent::default());
    let api = ScreenTint::resolve().expect("the plugin is there");
    api.on(world, object).expect("it has a tint")
}

#[test]
fn another_plugin_reads_and_changes_the_tint() {
    let mut scene = new_scene();
    let tint = tinted(&mut scene.world);
    let api = ScreenTint::resolve().expect("the plugin is there");
    assert_eq!(api.strength.get(&scene.world, tint), Some(&0.25));
    assert!(api.strength.set(&mut scene.world, tint, 1.0));
    assert_eq!(api.strength.get(&scene.world, tint), Some(&1.0));
}

#[test]
fn the_picture_has_the_colour_of_the_tint() {
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: the example plugin's picture");
        return;
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: helio::required_wgpu_features(adapter.features()),
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        experimental_features: helio::required_experimental_features(adapter.features()),
        ..Default::default()
    }))
    .unwrap();
    let (device, queue) = (Arc::new(device), Arc::new(queue));
    // The pipelines that the engine ships are files, which a project's folder has.
    let project = tempfile::tempdir().unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());

    let scene: SharedScene = Arc::new(parking_lot::RwLock::new(new_scene()));
    let tint = tinted(&mut scene.write().world);
    let show = |color: [f32; 3], strength: f32| {
        let api = ScreenTint::resolve().unwrap();
        let world = &mut scene.write().world;
        assert!(api.color.set(world, tint, color));
        assert!(api.strength.set(world, tint, strength));
    };
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("example target"),
        size: wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let mut renderer = SceneRenderer::new(
        Arc::clone(&device),
        Arc::clone(&queue),
        &scene,
        SIZE,
        SIZE,
        format,
        SceneRendererOptions {
            pipeline: Some(DEFERRED.to_owned()),
            ..SceneRendererOptions::game(DeviceOwner::Renderer, false)
        },
    );
    let camera = FrameView {
        coordinate_space: None,
        identity: None,
        blend: Default::default(),
        cuts: 0,
        eye: glam::DVec3::ZERO,
        forward: glam::Vec3::NEG_Z,
        up: glam::Vec3::Y,
        aspect: 1.0,
        projection: FrameProjection::Perspective {
            fov_y: 1.0,
            near: 0.1,
            far: 100.0,
        },
        crop: None,
    };
    let mut until = |looks: fn([u8; 4]) -> bool, what: &str| {
        let started = Instant::now();
        loop {
            renderer.step_scene(&mut scene.write());
            let frame = renderer.prepare_frame(&camera, [SIZE, SIZE]);
            let view = texture.create_view(&Default::default());
            renderer.render(frame, &view).expect("a frame");
            // A screen that says what is wrong is a picture too.
            let status = renderer.renderer.pipeline_status();
            assert!(
                !matches!(status, helio::PipelineStatus::Invalid { .. }),
                "{status:?}"
            );
            let pixel = middle(&device, &queue, &texture);
            if status.is_ready() && looks(pixel) && helio_core::compile::in_flight() == 0 {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "{what}: {pixel:?}"
            );
        }
    };
    show([1.0, 0.0, 0.0], 1.0);
    until(|[r, g, b, _]| r > 100 && r > g + 60 && r > b + 60, "red");
    show([0.0, 0.0, 1.0], 1.0);
    until(|[r, g, b, _]| b > 100 && b > r + 60 && b > g + 60, "blue");
    show([0.0, 0.0, 1.0], 0.0);
    until(|[r, g, b, _]| r.max(g).max(b) < 10, "the empty level");
}

/// The pixel in the middle of `texture`.
fn middle(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> [u8; 4] {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 256,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut from = texture.as_image_copy();
    from.origin = wgpu::Origin3d {
        x: SIZE / 2,
        y: SIZE / 2,
        z: 0,
    };
    let to = wgpu::TexelCopyBufferInfo {
        buffer: &buffer,
        layout: Default::default(),
    };
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(from, to, wgpu::Extent3d::default());
    queue.submit([encoder.finish()]);
    let bytes = buffer.slice(..);
    bytes.map_async(wgpu::MapMode::Read, |mapped| mapped.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let bytes = bytes.get_mapped_range().unwrap();
    [bytes[0], bytes[1], bytes[2], bytes[3]]
}
