//! The post-process baseline (`POST_BASELINE`, a renderer setting; nothing is
//! written into the scene): a game draws over the one the editor's viewport
//! does, and the toolbar's Bloom toggle reaches the viewport's.

use engine_backend::subsystems::render::{
    DeviceOwner, FrameProjection, FrameView, HelioRenderer, SceneRenderer, SceneRendererOptions,
};

// Large enough for the lens-flare mip chain (it rejects very small targets).
const SIZE: u32 = 320;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    // Without ray queries: Mesa's lavapipe, which headless machines use,
    // loses the device compiling the radiance-cascades ray-query pipeline.
    // Bloom does not depend on them.
    let features = adapter.features() - wgpu::Features::EXPERIMENTAL_RAY_QUERY;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: helio::required_wgpu_features(features),
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        experimental_features: helio::required_experimental_features(features),
        ..Default::default()
    }))
    .ok()
}

fn render(renderer: &mut HelioRenderer, device: &wgpu::Device, queue: &wgpu::Queue) {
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
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&Default::default());
    renderer.render_frame(device, queue, &view, SIZE, SIZE, FORMAT);
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
}

/// The bloom flag of the resolver's baseline.
fn baseline_bloom(renderer: &mut HelioRenderer) -> Option<bool> {
    renderer
        .postprocess_defaults()
        .map(|settings| settings.bloom_enabled)
}

#[test]
fn toolbar_bloom_toggle_updates_the_resolver_baseline() {
    let Some((device, queue)) = device() else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    let scene: engine_backend::scene::SharedScene =
        std::sync::Arc::new(parking_lot::RwLock::new(engine_backend::scene::new_scene()));
    let mut renderer = HelioRenderer::new(scene.clone());
    let mailbox = renderer.editor_mailbox();

    // No project settings registered: the schema defaults (bloom on).
    render(&mut renderer, &device, &queue);
    render(&mut renderer, &device, &queue);
    assert_eq!(
        baseline_bloom(&mut renderer),
        Some(true),
        "the toolbar defaults to bloom on"
    );

    mailbox.set_viewport_bloom(false);
    render(&mut renderer, &device, &queue);
    assert_eq!(
        baseline_bloom(&mut renderer),
        Some(false),
        "toggle off reaches the resolver next frame"
    );

    mailbox.set_viewport_bloom(true);
    render(&mut renderer, &device, &queue);
    assert_eq!(baseline_bloom(&mut renderer), Some(true), "toggle back on");
}

/// The project's bloom settings were once the editor viewport's alone: a level
/// glowed in the editor and not in its game.
#[test]
fn a_game_draws_over_the_editors_baseline() {
    let Some((device, queue)) = device() else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    let scene: engine_backend::scene::SharedScene =
        std::sync::Arc::new(parking_lot::RwLock::new(engine_backend::scene::new_scene()));
    let mut editor = HelioRenderer::new(scene.clone());
    render(&mut editor, &device, &queue);

    let mut game = SceneRenderer::new(
        device.into(),
        queue.into(),
        &scene,
        SIZE,
        SIZE,
        FORMAT,
        SceneRendererOptions::game(DeviceOwner::Host, false),
    );
    let view = FrameView {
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
    game.prepare_frame(&view, [SIZE; 2]);
    let bytes = |settings: Option<helio_pass_postprocess::PostProcessSettings>| {
        bytemuck::bytes_of(&settings.expect("a baseline").to_gpu()).to_vec()
    };
    assert_eq!(
        bytes(game.post_baseline()),
        bytes(editor.postprocess_defaults())
    );
}
