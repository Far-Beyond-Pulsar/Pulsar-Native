//! A level with no camera of its own, seen in Play and in the editor's
//! viewport.

use engine_backend::subsystems::render::{
    DeviceOwner, FrameProjection, HelioRenderer, SceneRenderer, SceneRendererOptions,
};
use pulsar_game::freecam::FreeCam;

const SIZE: u32 = 320;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    // Without ray queries: lavapipe loses the device with them.
    let features = adapter.features() - wgpu::Features::EXPERIMENTAL_RAY_QUERY;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: helio::required_wgpu_features(features),
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        experimental_features: helio::required_experimental_features(features),
        ..Default::default()
    }))
    .ok()
}

/// Play once showed a level 1.4 times larger than the editor did, and cut it
/// off two kilometres away.
#[test]
fn it_shows_the_level_through_the_viewports_lens() {
    let Some((device, queue)) = device() else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    // The viewport's field of view, away from every default.
    let config = engine_state::global_config();
    pulsar_settings::register_all_settings(config);
    let rendering = config
        .owner_handle(engine_state::NS_PROJECT, "rendering")
        .expect("the project's rendering settings");
    rendering.set("camera_fov_y_degrees", 60.0).unwrap();

    let scene: engine_backend::scene::SharedScene =
        std::sync::Arc::new(parking_lot::RwLock::new(engine_backend::scene::new_scene()));
    let target = device.create_texture(&wgpu::TextureDescriptor {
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
    });
    let mut editor = HelioRenderer::new(scene.clone());
    let view = target.create_view(&Default::default());
    editor.render_frame(&device, &queue, &view, SIZE, SIZE, FORMAT);

    let mut game = SceneRenderer::new(
        device.into(),
        queue.into(),
        &scene,
        SIZE,
        SIZE,
        FORMAT,
        SceneRendererOptions::game(DeviceOwner::Host, false),
    );
    let seen = FreeCam::default().view(&mut game);
    let FrameProjection::Perspective { fov_y, near, far } = seen.frame_view(1.0).projection else {
        panic!("a free camera draws in perspective");
    };
    assert!((fov_y - 60f32.to_radians()).abs() < 1e-6, "{fov_y}");
    assert_eq!(fov_y, editor.drawn_fov_y());
    let lens = game.plain_lens();
    assert_eq!((near, far), (lens.near, lens.far));
}
