//! Runtime parity: one level file,
//! loaded by the runtime loader, renders its mesh through the standalone
//! game's renderer, the embedded (Play-in-Editor) game's renderer and the
//! editor viewport's, all headless; and a disabled mesh is drawn by none.
//!
//! The standalone and embedded renderers are the ones the game window and
//! the PIE viewport build (`SceneRenderer`, the editor viewport's
//! construction); only the window surface is replaced by an offscreen
//! texture. Needs a GPU adapter (lavapipe works); skips without one.

// A game built for a project with every plugin links them all.
use installed_plugins as _;
use std::path::Path;
use std::sync::Arc;

use engine_backend::scene::{attachments, RuntimeLevel, SceneWorldExt, SharedScene};
use engine_backend::subsystems::render::{
    DeviceOwner, EditorCameraState, FrameProjection, FrameView, HelioRenderer, SceneRenderer,
    SceneRendererOptions,
};
use installed_plugins::meshes_plugin::meshes_component::components::StaticMeshComponent;
use serde_json::json;

const SIZE: u32 = 192;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const FRAMES: usize = 6;
/// Frames for a scene whose far side shows only through a portal.
const PORTAL_FRAMES: usize = 24;

/// The pipeline a level that names none runs: Helio's old default id, which
/// the default pipelines plugin's migration makes its deferred graph
/// (`plugins/pulsar.default_pipelines/default/Deferred.rendergraph`, made for the open
/// project's plugins).
fn shipped_pipeline() -> String {
    use engine_backend::subsystems::render::helio_renderer::pipelines;
    pipelines::migrate_pipeline_id(pipelines::LEGACY_DEFAULT_PIPELINE.to_string())
}

fn device() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>)> {
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor().with_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    // Lavapipe loses the device compiling ray-query pipelines; nothing here needs them.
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

struct Target {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    texture: wgpu::Texture,
}

impl Target {
    /// An offscreen colour target the size of the frame.
    fn new(device: Arc<wgpu::Device>, queue: Arc<wgpu::Queue>) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("runtime-parity-target"),
            size: wgpu::Extent3d {
                width: SIZE,
                height: SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        Self {
            device,
            queue,
            texture,
        }
    }

    /// End a frame: wait for the GPU, and for the pipelines the frame asked
    /// to be compiled off it. A renderer draws without a pipeline until it
    /// is built, so a count of frames says nothing about what is on them: a
    /// binary the driver has no shader cache for takes seconds per pipeline.
    fn finish_frame(&self) {
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        while helio_core::compile::in_flight() > 0 {
            std::thread::yield_now();
        }
    }

    fn read(&self) -> Vec<u8> {
        let row = SIZE * 4;
        let padded =
            row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (padded * SIZE) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(SIZE),
                },
            },
            wgpu::Extent3d {
                width: SIZE,
                height: SIZE,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let data = buffer
            .slice(..)
            .get_mapped_range()
            .unwrap()
            .chunks_exact(padded as usize)
            .flat_map(|line| line[..row as usize].to_vec())
            .collect();
        buffer.unmap();
        data
    }
}

/// A game renderer over `scene`, as the game window (`DeviceOwner::Renderer`)
/// or the PIE viewport (`DeviceOwner::Host`) builds it.
fn game_renderer(target: &Target, scene: &SharedScene, owner: DeviceOwner) -> SceneRenderer {
    SceneRenderer::new(
        Arc::clone(&target.device),
        Arc::clone(&target.queue),
        scene,
        SIZE,
        SIZE,
        FORMAT,
        SceneRendererOptions {
            pipeline: Some(shipped_pipeline()),
            ..SceneRendererOptions::game(owner, false)
        },
    )
}

/// The game's view from `eye` towards `target`, as a `RenderCamera` gives it.
fn look_at(eye: glam::Vec3, target: glam::Vec3, far: f32) -> FrameView {
    FrameView {
        coordinate_space: None,
        eye: eye.as_dvec3(),
        forward: (target - eye).normalize(),
        up: glam::Vec3::Y,
        aspect: 1.0,
        projection: FrameProjection::Perspective {
            fov_y: std::f32::consts::FRAC_PI_4,
            near: 0.1,
            far,
        },
        crop: None,
    }
}

/// Pixels whose RGB differ by more than a small threshold.
fn changed(a: &[u8], b: &[u8]) -> usize {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .filter(|(a, b)| (0..3).map(|i| a[i].abs_diff(b[i]) as u32).sum::<u32>() > 48)
        .count()
}

#[derive(Clone, Copy, Debug)]
enum Runtime {
    Standalone,
    Embedded,
    Editor,
}

/// Render `scene` through `runtime` for a few frames from a camera looking
/// at the origin from `distance`, and read the image back.
fn render(runtime: Runtime, target: &Target, scene: &SharedScene, distance: f32) -> Vec<u8> {
    render_frames(runtime, target, scene, distance, FRAMES)
}

/// [`render`] over `frames` frames: content that binds over several frames
/// under the asset pump's budget (what a portal shows) needs more to settle.
fn render_frames(
    runtime: Runtime,
    target: &Target,
    scene: &SharedScene,
    distance: f32,
    frames: usize,
) -> Vec<u8> {
    let view = target.texture.create_view(&Default::default());
    let eye = glam::Vec3::new(0.0, distance / 6.0, distance);
    match runtime {
        Runtime::Editor => {
            let mut renderer = HelioRenderer::new(Arc::clone(scene));
            renderer
                .editor_mailbox()
                .set_render_pipeline(Some(shipped_pipeline()));
            renderer.set_editor_camera_state(EditorCameraState {
                position: [eye.x as f64, eye.y as f64, eye.z as f64],
                yaw: 0.0,
                pitch: (-(eye.y / eye.z)).atan(),
            });
            for _ in 0..frames {
                renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
                renderer.render_frame(&target.device, &target.queue, &view, SIZE, SIZE, FORMAT);
                target.finish_frame();
            }
        }
        Runtime::Standalone | Runtime::Embedded => {
            let owner = match runtime {
                Runtime::Standalone => DeviceOwner::Renderer,
                _ => DeviceOwner::Host,
            };
            let mut renderer = game_renderer(target, scene, owner);
            let camera = look_at(eye, glam::Vec3::ZERO, distance * 10.0);
            for _ in 0..frames {
                // As the game loop and the PIE tick do: bind the meshes that
                // finished loading, step the world, then render.
                engine_backend::scene::pump_assets(scene);
                renderer.step_scene(&mut scene.write());
                let frame = renderer.prepare_frame(&camera, [SIZE, SIZE]);
                renderer.render(&frame.camera, &view).expect("render");
                target.finish_frame();
            }
        }
    }
    target.read()
}

#[test]
fn every_runtime_renders_the_same_level() {
    let Some((device, queue)) = device() else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    let project = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(project.path().join("meshes")).unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/meshes/primitives/SM_Cube.fbx"),
        project.path().join("meshes/cube.fbx"),
    )
    .unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());

    let object = |components: serde_json::Value| {
        json!({
            "version": "2.1",
            "objects": [{
                "id": "cube", "name": "Cube", "object_type": { "Mesh": "Custom" },
                "transform": { "position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
                "parent": null, "visible": true, "locked": false, "props": {}
            }],
            "components": { "cube": components },
            "metadata": {}
        })
    };
    // An emissive surface, so the mesh shows without depending on lights.
    let mesh = json!({
        "mesh_asset": "meshes/cube.fbx",
        "legacy_material_override": {
            "base_color": [1.0, 0.5, 0.1, 1.0], "metallic": 0.0, "roughness": 0.7,
            "emissive_color": [1.0, 0.5, 0.1], "emissive_intensity": 4.0, "alpha": 1.0
        }
    });
    let write = |name: &str, level: serde_json::Value| {
        let path = project.path().join(name);
        std::fs::write(&path, level.to_string()).unwrap();
        path
    };
    let with_mesh = write(
        "mesh.level",
        object(
            json!([{ "index": 0, "class_name": "StaticMeshComponent", "data": mesh, "enabled": true }]),
        ),
    );
    let empty = write("empty.level", object(json!([])));
    let load = |path: &Path| RuntimeLevel::load(path).expect("level loads").scene();

    let radius = {
        let scene = load(&with_mesh);
        let scene = scene.read();
        let cube = scene.world.entity_for("cube").unwrap();
        let instance = attachments::instances(&scene.world, cube)[0];
        scene
            .world
            .get::<StaticMeshComponent>(instance)
            .unwrap()
            .bounds_local[3]
    };
    assert!(radius > 0.5, "the cube's geometry loaded");
    let distance = radius * 4.0;
    let target = Target::new(device, queue);

    for runtime in [Runtime::Standalone, Runtime::Embedded, Runtime::Editor] {
        let reference = render(runtime, &target, &load(&empty), distance);
        let scene = load(&with_mesh);
        let drawn = changed(&render(runtime, &target, &scene, distance), &reference);
        println!("PHASE7 {runtime:?}: mesh changes {drawn} pixels");
        assert!(
            drawn > (SIZE * SIZE / 50) as usize,
            "{runtime:?} did not draw the mesh"
        );

        {
            let mut scene = scene.write();
            let cube = scene.world.entity_for("cube").unwrap();
            let instance = attachments::instances(&scene.world, cube)[0];
            attachments::set_enabled(&mut scene.world, instance, false);
        }
        let hidden = changed(&render(runtime, &target, &scene, distance), &reference);
        assert!(
            hidden < (SIZE * SIZE / 200) as usize,
            "{runtime:?} still draws a disabled mesh ({hidden} pixels)"
        );
    }
}

/// Portals are on in a running game with no toggle: a level with two linked
/// portals, loaded by the runtime loader, shows what is beside the far one
/// through the near one in the standalone game's renderer and the PIE
/// game's (no editor mode, so no editor overlay), as in the editor viewport.
/// Turning either portal's `enabled` off shows nothing through it.
#[test]
fn portals_show_their_destination_in_every_runtime_until_disabled() {
    use installed_plugins::portals_plugin::portals_component::PortalComponent;

    let Some((device, queue)) = device() else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    let project = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(project.path().join("meshes")).unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/meshes/primitives/SM_Cube.fbx"),
        project.path().join("meshes/cube.fbx"),
    )
    .unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());

    // The cube's size, from a level holding only it.
    let mesh = json!({
        "mesh_asset": "meshes/cube.fbx",
        "legacy_material_override": {
            "base_color": [1.0, 0.5, 0.1, 1.0], "metallic": 0.0, "roughness": 0.7,
            "emissive_color": [1.0, 0.5, 0.1], "emissive_intensity": 4.0, "alpha": 1.0
        }
    });
    let object = |id: &str, object_type: serde_json::Value, position: [f32; 3], yaw: f32| {
        json!({
            "id": id, "name": id, "object_type": object_type,
            "transform": { "position": position, "rotation": [0.0, yaw, 0.0], "scale": [1.0, 1.0, 1.0] },
            "parent": null, "visible": true, "locked": false, "props": {}
        })
    };
    let write = |name: &str, objects: Vec<serde_json::Value>, components: serde_json::Value| {
        let path = project.path().join(name);
        let level = json!({
            "version": "2.1", "objects": objects, "components": components, "metadata": {}
        });
        std::fs::write(&path, level.to_string()).unwrap();
        path
    };
    let load = |path: &Path| RuntimeLevel::load(path).expect("level loads").scene();
    let mesh_component =
        json!([{ "index": 0, "class_name": "StaticMeshComponent", "data": mesh, "enabled": true }]);
    let radius = {
        let probe = write(
            "probe.level",
            vec![object("cube", json!({ "Mesh": "Custom" }), [0.0; 3], 0.0)],
            json!({ "cube": mesh_component }),
        );
        let scene = load(&probe);
        let scene = scene.read();
        let cube = scene.world.entity_for("cube").unwrap();
        let instance = attachments::instances(&scene.world, cube)[0];
        scene
            .world
            .get::<StaticMeshComponent>(instance)
            .unwrap()
            .bounds_local[3]
    };
    assert!(radius > 0.5, "the cube's geometry loaded");

    // The near portal at the origin faces the camera (an opening shows its far
    // side to eyes on its local -Z side, so it is turned); the far one is
    // 100 m to the side with a cube on each side of it, out of the camera's
    // view unless the portals are linked.
    let portal = |link: i32| {
        json!([{ "index": 0, "class_name": "PortalComponent", "enabled": true, "data": {
            "enabled": true, "link_id": link, "width": radius * 3.0, "height": radius * 3.0
        } }])
    };
    let level = |name: &str, far_link: i32| {
        write(
            name,
            vec![
                object("near", json!("Empty"), [0.0; 3], 180.0),
                object("far", json!("Empty"), [100.0, 0.0, 0.0], 0.0),
                object(
                    "front",
                    json!({ "Mesh": "Custom" }),
                    [100.0, 0.0, radius * 2.0],
                    0.0,
                ),
                object(
                    "back",
                    json!({ "Mesh": "Custom" }),
                    [100.0, 0.0, -radius * 2.0],
                    0.0,
                ),
            ],
            json!({
                "near": portal(5),
                "far": portal(far_link),
                "front": mesh_component,
                "back": mesh_component,
            }),
        )
    };
    let linked = level("linked.level", 5);
    let unlinked = level("unlinked.level", 6);
    let distance = radius * 4.0;
    let target = Target::new(device, queue);

    for runtime in [Runtime::Standalone, Runtime::Embedded, Runtime::Editor] {
        let reference = render_frames(runtime, &target, &load(&unlinked), distance, PORTAL_FRAMES);
        let scene = load(&linked);
        let shown = changed(
            &render_frames(runtime, &target, &scene, distance, PORTAL_FRAMES),
            &reference,
        );
        println!("PORTALS {runtime:?}: the far side changes {shown} pixels");
        assert!(
            shown > (SIZE * SIZE / 100) as usize,
            "{runtime:?} showed nothing through a linked portal ({shown} pixels)"
        );

        {
            let mut scene = scene.write();
            let far = scene.world.entity_for("far").unwrap();
            let instance = attachments::instances(&scene.world, far)[0];
            scene
                .world
                .get_mut::<PortalComponent>(instance)
                .expect("the far portal's component")
                .enabled = false;
        }
        let disabled = changed(
            &render_frames(runtime, &target, &scene, distance, PORTAL_FRAMES),
            &reference,
        );
        assert!(
            disabled < (SIZE * SIZE / 200) as usize,
            "{runtime:?} still shows the far side through a disabled portal ({disabled} pixels)"
        );
    }
}

/// The game clock drives the game's animation: as the
/// Play-in-Editor game does (`pulsar_game::embed`), every frame ticks the
/// game loop and hands the renderer the tick's delta. A running game's
/// particles move from frame to frame; paused, the clock reports a zero
/// delta and the frame stops changing; a single step moves it on by one
/// tick, and resuming runs it again.
#[test]
fn the_game_clock_drives_animation_and_pause_freezes_it() {
    use pulsar_game::tick::TickLoop;
    use pulsar_game::TickMode;

    let Some((device, queue)) = device() else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    // The shipped pipeline is offered only while a project is open. One another test opened stays
    // (tests share the process).
    let project = tempfile::tempdir().unwrap();
    if engine_state::get_project_path().is_none() {
        engine_state::EngineContext::new().set_global();
        engine_state::set_project_path(project.path().display().to_string());
    }
    let level = json!({
        "version": "2.1",
        "objects": [{
            "id": "fountain", "name": "Fountain", "object_type": "Empty",
            "transform": { "position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
            "parent": null, "visible": true, "locked": false, "props": {}
        }],
        "components": { "fountain": [{
            "index": 0, "class_name": "ParticleEmitterComponent", "enabled": true,
            "data": {
                "max_particles": 2000, "emit_rate": 3000.0, "lifetime": 30.0,
                "lifetime_variation": 0.0, "shape": "Sphere", "spawn_radius": 0.5,
                "velocity": [0.0, 0.6, 0.0], "velocity_variation": [0.6, 0.6, 0.6],
                "start_size": 0.08, "end_size": 0.08,
                "start_color": [1.0, 0.4, 0.1, 1.0], "end_color": [1.0, 0.4, 0.1, 1.0]
            }
        }]},
        "metadata": {}
    });
    let path = project.path().join("fountain.level");
    std::fs::write(&path, level.to_string()).unwrap();

    let mut game = TickLoop::new(
        TickMode::Fixed {
            dt: std::time::Duration::from_secs_f64(1.0 / 30.0),
        },
        1,
    );
    game.scene_store = RuntimeLevel::load(&path).expect("level loads").scene();
    let scene = game.scene_store.clone();
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("game-clock-target"),
        size: wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let target = Target {
        device,
        queue,
        texture,
    };
    let view = target.texture.create_view(&Default::default());
    let mut renderer = game_renderer(&target, &scene, DeviceOwner::Host);
    // Temporal filters and rasterization deterministic: what changes is the
    // game clock's doing.
    renderer.renderer.set_frame_delta_override(Some(1.0 / 30.0));
    renderer
        .renderer
        .set_camera_jitter_override(Some([0.0, 0.0]));
    let camera = look_at(
        glam::Vec3::new(0.0, 1.0, 5.0),
        glam::Vec3::new(0.0, 0.5, 0.0),
        100.0,
    );
    // The pipeline builds in the background, showing the status screen meanwhile. The game does not
    // tick until it is in: the fountain fills its pool once and then drifts out of view.
    let start = std::time::Instant::now();
    while renderer.renderer.pipeline_change_pending()
        || !renderer.renderer.pipeline_status().is_ready()
    {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(120),
            "the pipeline was not built: {:?}",
            renderer.renderer.pipeline_status()
        );
        let frame = renderer.prepare_frame(&camera, [SIZE, SIZE]);
        renderer.render(&frame.camera, &view).expect("render");
        target.finish_frame();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let mut frames = |game: &mut TickLoop, count: usize| {
        for _ in 0..count {
            // The embedded game's frame: tick, the game clock to the
            // renderer, step the world, render.
            let time = game.tick_once();
            renderer
                .renderer
                .set_frame_clock_delta(Some(time.delta.as_secs_f32()));
            renderer.step_scene(&mut scene.write());
            let frame = renderer.prepare_frame(&camera, [SIZE, SIZE]);
            renderer.render(&frame.camera, &view).expect("render");
            target.finish_frame();
        }
        target.read()
    };

    let running = frames(&mut game, 20);
    let later = frames(&mut game, 2);
    let moved = changed(&running, &later);
    println!("GAME CLOCK running: {moved} pixels changed over two frames");
    assert!(moved > 100, "the running game's particles did not move");

    game.set_paused(true);
    // Let the temporal history settle on the frozen frame.
    let paused = frames(&mut game, 30);
    let still = changed(&paused, &frames(&mut game, 8));
    println!("GAME CLOCK paused: {still} pixels changed over eight frames");
    assert_eq!(still, 0, "animation ran while the game was paused");

    game.step(1);
    let stepped = frames(&mut game, 1);
    let step = changed(&paused, &stepped);
    println!("GAME CLOCK stepped: {step} pixels changed");
    assert!(step > 0, "a step did not advance the animation");

    game.set_paused(false);
    let resumed = frames(&mut game, 2);
    assert!(
        changed(&stepped, &resumed) > 100,
        "the resumed game's particles did not move"
    );
}
