//! Runtime parity: one level file,
//! loaded by the runtime loader, renders its mesh through the standalone
//! game's renderer, the embedded (Play-in-Editor) game's renderer and the
//! editor viewport's, all headless; and a disabled mesh is drawn by none.
//! A packaged game's virtual geometry is drawn out of its pak.
//!
//! The standalone and embedded renderers are the ones the game window and
//! the PIE viewport build (`SceneRenderer`, the editor viewport's
//! construction); only the window surface is replaced by an offscreen
//! texture. Needs a GPU adapter (lavapipe works); skips without one.

#![expect(clippy::disallowed_methods)]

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

/// The open project and the installed content are the process's: one test at a
/// time.
static PROJECT: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    PROJECT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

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
        identity: None,
        blend: Default::default(),
        cuts: 0,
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
                renderer.render(frame, &view).expect("render");
                target.finish_frame();
            }
        }
    }
    target.read()
}

#[test]
fn every_runtime_renders_the_same_level() {
    let _project = one_at_a_time();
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
    let _project = one_at_a_time();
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

/// The picture `camera` has of `scene`, once `renderer` has settled on it.
fn seen_by(
    target: &Target,
    renderer: &mut SceneRenderer,
    scene: &SharedScene,
    camera: &FrameView,
) -> Vec<u8> {
    let view = target.texture.create_view(&Default::default());
    for _ in 0..PORTAL_FRAMES {
        engine_backend::scene::pump_assets(scene);
        renderer.step_scene(&mut scene.write());
        let frame = renderer.prepare_frame(camera, [SIZE, SIZE]);
        renderer.render(frame, &view).expect("render");
        target.finish_frame();
    }
    target.read()
}

/// Show or hide the mesh of the object `id`.
fn show_mesh(scene: &SharedScene, id: &str, shown: bool) {
    let mut scene = scene.write();
    let object = scene.world.entity_for(id).unwrap();
    let instance = attachments::instances(&scene.world, object)[0];
    attachments::set_enabled(&mut scene.world, instance, shown);
}

/// A camera on a ship (a rigid frame) sees the ship and the world around it, as
/// does one that came through a portal back into the world. A camera that flew
/// through a portal into a room of its own sees that room alone.
#[test]
fn a_camera_in_a_frame_sees_the_world_and_one_behind_a_portal_only_its_room() {
    let _project = one_at_a_time();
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

    let object = |id: &str, parent: Option<&str>, position: [f64; 3], yaw: f32, frame: bool| {
        let props = if frame {
            json!({ "rigid_frame": true })
        } else {
            json!({})
        };
        // The cube of the file is 200 m wide.
        let is_cube = ["bow", "rock", "chair"].contains(&id);
        let scale = [if is_cube { 0.01 } else { 1.0 }; 3];
        json!({
            "id": id, "name": id, "object_type": "Empty",
            "transform": { "position": position, "rotation": [0.0, yaw, 0.0], "scale": scale },
            "parent": parent, "visible": true, "locked": false, "props": props
        })
    };
    let mesh = json!([{ "index": 0, "class_name": "StaticMeshComponent", "enabled": true, "data": {
        "mesh_asset": "meshes/cube.fbx",
        "legacy_material_override": {
            "base_color": [1.0, 0.5, 0.1, 1.0], "metallic": 0.0, "roughness": 0.7,
            "emissive_color": [1.0, 0.5, 0.1], "emissive_intensity": 4.0, "alpha": 1.0
        }
    } }]);
    let portal = json!([{ "index": 0, "class_name": "PortalComponent", "enabled": true, "data": {
        "enabled": true, "link_id": 5, "width": 6.0, "height": 6.0
    } }]);
    let load = |name: &str, objects: Vec<serde_json::Value>, components: serde_json::Value| {
        let path = project.path().join(name);
        let level = json!({
            "version": "2.2", "objects": objects, "components": components, "metadata": {}
        });
        std::fs::write(&path, level.to_string()).unwrap();
        RuntimeLevel::load(&path).expect("level loads").scene()
    };
    let target = Target::new(device, queue);
    // How much of the picture the object `id` is.
    let share =
        |renderer: &mut SceneRenderer, scene: &SharedScene, camera: &FrameView, id: &str| {
            let with = seen_by(&target, renderer, scene, camera);
            show_mesh(scene, id, false);
            let without = seen_by(&target, renderer, scene, camera);
            show_mesh(scene, id, true);
            let share = changed(&with, &without);
            println!("FRAMES: {id} is {share} pixels");
            share
        };
    let visible = (SIZE * SIZE / 100) as usize;

    // The camera on the deck looks at the bow and past it at a rock.
    let scene = load(
        "ship.level",
        vec![
            object("ship", None, [50.0, 0.0, 0.0], 0.0, true),
            object("deck", Some("ship"), [0.0; 3], 0.0, false),
            object("bow", Some("ship"), [-1.2, 0.0, -5.0], 0.0, false),
            object("rock", None, [51.2, 0.0, -5.0], 0.0, false),
        ],
        json!({
            "deck": [{ "index": 0, "class_name": "CameraComponent", "data": {}, "enabled": true }],
            "bow": mesh,
            "rock": mesh,
        }),
    );
    let on_deck = pulsar_game::camera_selection::select_world_camera(&scene.read(), None)
        .expect("the deck's camera")
        .frame_view(1.0);
    assert!((on_deck.eye.x - 50.0).abs() < 1e-3, "{}", on_deck.eye);
    let back_in_the_world = FrameView {
        coordinate_space: Some(0),
        ..on_deck
    };
    let mut renderer = game_renderer(&target, &scene, DeviceOwner::Renderer);
    for camera in [on_deck, back_in_the_world] {
        for id in ["bow", "rock"] {
            let share = share(&mut renderer, &scene, &camera, id);
            assert!(share > visible, "{id} is not seen ({share} pixels)");
        }
    }

    // A portal at the origin leads into a room far away, which a rock of the
    // world stands in too.
    let scene = load(
        "room.level",
        vec![
            object("near", None, [0.0; 3], 180.0, false),
            object("room", None, [500.0, 0.0, 0.0], 0.0, true),
            object("far", Some("room"), [0.0; 3], 0.0, false),
            object("chair", Some("room"), [-1.2, 0.0, -6.0], 0.0, false),
            object("rock", None, [501.2, 0.0, -6.0], 0.0, false),
        ],
        json!({ "near": portal, "far": portal, "chair": mesh, "rock": mesh }),
    );
    let mut camera =
        pulsar_game::freecam::FreeCam::default().place(glam::DVec3::new(0.0, 0.0, 1.0), 0.0, 0.0);
    let view = target.texture.create_view(&Default::default());
    let mut renderer = game_renderer(&target, &scene, DeviceOwner::Renderer);
    let frame = renderer.prepare_frame(&camera.to_render_camera().frame_view(1.0), [SIZE, SIZE]);
    renderer.render(frame, &view).expect("render");
    camera.on_key(winit::keyboard::KeyCode::KeyW as i64, true);
    for _ in 0..100 {
        camera.fly(0.02, &renderer);
        if camera.position().x > 400.0 {
            break;
        }
    }
    let in_the_room = camera.to_render_camera().frame_view(1.0);
    assert!(in_the_room.eye.x > 400.0, "{}", in_the_room.eye);
    let chair = share(&mut renderer, &scene, &in_the_room, "chair");
    assert!(chair > visible, "the room is not seen ({chair} pixels)");
    let rock = share(&mut renderer, &scene, &in_the_room, "rock");
    assert!(
        rock < visible / 2,
        "the world is seen inside the room ({rock} pixels)"
    );
}

/// A crate on a ship (a rigid frame) that flies and turns, far out in the level:
/// what a ray meets is what is drawn of the same tick, pixel by pixel. So the
/// colliders, the queries and the renderer have the ship in one place.
#[test]
fn a_ray_ends_on_what_is_drawn_on_a_ship_that_flies_and_turns() {
    use engine_backend::scene::frames::{pose_of, set_pose, FramePose};
    use glam::{DVec3, Vec3};
    use installed_plugins::physics_plugin::{self, physics};
    use pulsar_game::tick::TickLoop;

    let _project = one_at_a_time();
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

    let object = |id: &str, parent: Option<&str>, position: [f64; 3], scale: [f64; 3]| {
        json!({
            "id": id, "name": id, "object_type": "Empty",
            "transform": { "position": position, "rotation": [0.0, 20.0, 10.0], "scale": scale },
            "parent": parent, "visible": true, "locked": false,
            "props": { "rigid_frame": parent.is_none() }
        })
    };
    // The cube of the file is 200 m wide.
    let level = json!({
        "version": "2.2",
        "objects": [
            object("ship", None, [2.0e7, 500.0, 0.0], [1.0; 3]),
            object("crate", Some("ship"), [1.0, 0.0, 0.5], [0.02, 0.01, 0.01]),
        ],
        "components": { "crate": [
            { "index": 0, "class_name": "StaticMeshComponent", "enabled": true, "data": {
                "mesh_asset": "meshes/cube.fbx",
                "legacy_material_override": {
                    "base_color": [1.0, 0.5, 0.1, 1.0], "metallic": 0.0, "roughness": 0.7,
                    "emissive_color": [1.0, 0.5, 0.1], "emissive_intensity": 4.0, "alpha": 1.0
                }
            } },
            { "index": 1, "class_name": "ColliderComponent", "enabled": true, "data": {
                "half_extents": [2.0, 1.0, 1.0]
            } }
        ] },
        "metadata": {}
    });
    let path = project.path().join("ship.level");
    std::fs::write(&path, level.to_string()).unwrap();
    let step = std::time::Duration::from_secs_f64(1.0 / 60.0);
    let mut game = TickLoop::new(pulsar_game::TickMode::Fixed { dt: step }, 1);
    game.scene_store = RuntimeLevel::load(&path).expect("level loads").scene();
    let scene = game.scene_store.clone();
    let find = |id: &str| scene.read().world.entity_for(id).expect("it is there");
    let (ship, crate_) = (find("ship"), find("crate"));
    {
        let world = &mut scene.write().world;
        let flies = FramePose {
            velocity: DVec3::new(300.0, 20.0, -50.0),
            spin: DVec3::new(0.1, 0.8, 0.3),
            ..pose_of(world, ship).expect("a frame")
        };
        set_pose(world, ship, flies).expect("a frame");
    }

    let target = Target::new(device, queue);
    let mut renderer = game_renderer(&target, &scene, DeviceOwner::Host);
    let mut last = DVec3::ZERO;
    for look in 0..2 {
        for _ in 0..40 {
            game.tick_once();
            physics_plugin::wait_idle(game.session());
        }
        let at = pose_of(&scene.read().world, ship)
            .expect("a frame")
            .position;
        assert!(at.distance(last) > 100.0, "it flies");
        last = at;
        let camera = FrameView {
            eye: at + DVec3::new(0.0, 3.0, 9.0),
            ..look_at(Vec3::new(0.0, 3.0, 9.0), Vec3::ZERO, 100.0)
        };
        let with = seen_by(&target, &mut renderer, &scene, &camera);
        show_mesh(&scene, "crate", false);
        let without = seen_by(&target, &mut renderer, &scene, &camera);
        show_mesh(&scene, "crate", true);
        let is_drawn = |x: u32, y: u32| {
            let pixel = ((y * SIZE + x) * 4) as usize;
            let of = |picture: &[u8]| i32::from(picture[pixel]);
            (of(&with) - of(&without)).abs() > 60
        };

        let FrameProjection::Perspective { fov_y, .. } = camera.projection else {
            unreachable!("it is one");
        };
        let half = (fov_y / 2.0).tan();
        let right = camera.forward.cross(camera.up).normalize();
        let up = right.cross(camera.forward);
        // Physics runs beside the game: what it made of the tick that is drawn is
        // here in the next one, when the ship is 5 m further.
        game.tick_once();
        let store = scene.read();
        let world = physics::of(&store.world).expect("it plays");
        let mut counts = [0; 3];
        for y in (2..SIZE - 2).step_by(3) {
            for x in (2..SIZE - 2).step_by(3) {
                let across = |pixel: u32| (pixel as f32 + 0.5) / SIZE as f32 * 2.0 - 1.0;
                let way = camera.forward + (right * across(x) - up * across(y)) * half;
                let ray = physics::Ray::new(camera.eye, way.normalize(), 100.0);
                let hit = world.raycast(&ray, &physics::Filter::default());
                assert!(hit.as_ref().is_none_or(|hit| hit.object == Some(crate_)));
                let drawn = is_drawn(x, y);
                // The edge is between two pixels, and is smoothed.
                let around = [(x - 2, y), (x + 2, y), (x, y - 2), (x, y + 2)];
                if around.iter().any(|(x, y)| is_drawn(*x, *y) != drawn) {
                    counts[2] += 1;
                    continue;
                }
                assert_eq!(
                    hit.is_some(),
                    drawn,
                    "look {look}: the ray through {x}, {y} and the picture differ"
                );
                counts[usize::from(drawn)] += 1;
            }
        }
        println!("look {look}: {counts:?} of nothing, the crate and its edge");
        assert!(counts[0] > 500 && counts[1] > 100, "{counts:?}");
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
    let _project = one_at_a_time();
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
        renderer.render(frame, &view).expect("render");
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
            renderer.render(frame, &view).expect("render");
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

/// A closed sphere of `2 * rings * segments` triangles with ridges along it, so
/// that a cluster out of place shows in its outline.
fn ridged_sphere(rings: u32, segments: u32) -> helio_mesh_api::MeshUpload {
    use std::f32::consts::{PI, TAU};
    let mut vertices = Vec::new();
    for ring in 0..=rings {
        let theta = PI * ring as f32 / rings as f32;
        for segment in 0..=segments {
            // The seam repeats its column bit for bit and each pole is one point.
            let phi = TAU * (segment % segments) as f32 / segments as f32;
            let s = if ring % rings == 0 { 0.0 } else { theta.sin() };
            let out = glam::Vec3::new(s * phi.cos(), theta.cos(), s * phi.sin());
            let radius = 1.0 + 0.08 * (theta * 14.0).sin() * s;
            vertices.push(helio_mesh_api::PackedVertex::from_components(
                (out * radius).into(),
                out.into(),
                [segment as f32 / segments as f32, ring as f32 / rings as f32],
                [-phi.sin(), 0.0, phi.cos()],
                1.0,
            ));
        }
    }
    let row = segments + 1;
    let indices = (0..rings)
        .flat_map(|ring| (0..segments).map(move |segment| ring * row + segment))
        .flat_map(|a| [a, a + row, a + 1, a + 1, a + row, a + row + 1])
        .collect();
    helio_mesh_api::MeshUpload { vertices, indices }
}

/// A dense mesh packaged into a pak draws through virtual geometry, from the
/// cluster data the packaging put in it: with the mesh unpacked beside the game,
/// as a desktop game's meshes are, and with every page read out of the pak.
#[test]
fn a_packaged_games_virtual_geometry_is_drawn_from_its_pak() {
    use installed_plugins::meshes_plugin::meshes_component::host_part::MeshesHostPart;
    use installed_plugins::meshes_plugin::meshes_component::mesh_cache::{
        embedded_vgeo, encode_asset, MeshAssetSettings, MeshAssetUpload, MeshLocalBounds,
        MeshSection,
    };
    use installed_plugins::meshes_plugin::meshes_component::vg_settings::{
        VirtualGeometryMode, VirtualGeometrySettings,
    };

    const MESH: &str = "assets/ridged.mesh";
    let _project = one_at_a_time();
    let Some((device, queue)) = device() else {
        eprintln!("skipping: no GPU adapter available");
        return;
    };
    let limits = device.limits();
    if limits.max_storage_buffers_per_shader_stage < 20
        || limits.max_storage_textures_per_shader_stage < 8
    {
        eprintln!("skipping: the adapter lacks the virtual-geometry device limits");
        return;
    }
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    let write = |rel: &str, bytes: &[u8]| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    };
    write(
        "Pulsar.toml",
        b"[project]\nname = \"Dense\"\nengine_version = \"nightly\"\n",
    );
    write(
        "Pulsar/project.json",
        br#"{ "startup_level": "scene/a.level", "levels": [] }"#,
    );
    let geometry = ridged_sphere(300, 400);
    let count = geometry.indices.len() as u32;
    let mesh = MeshAssetUpload {
        bounds: MeshLocalBounds::from_geometry(&geometry).expect("bounds"),
        geometry,
        sections: vec![MeshSection {
            first_index: 0,
            index_count: count,
            material_slot: 0,
        }],
        material_slots: vec![Default::default()],
        settings: MeshAssetSettings {
            virtual_geometry: true,
            ..Default::default()
        },
    };
    write(MESH, &encode_asset(&mesh, 0x9ac4_a6ed_0001));
    let level = json!({
        "version": "2.1",
        "objects": [{
            "id": "dense", "name": "Dense", "object_type": { "Mesh": "Custom" },
            "transform": { "position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
            "parent": null, "visible": true, "locked": false, "props": {}
        }],
        "components": { "dense": [{
            "index": 0, "class_name": "StaticMeshComponent", "enabled": true,
            "data": {
                "mesh_asset": MESH,
                "virtual_geometry": true,
                "legacy_material_override": {
                    "base_color": [1.0, 0.5, 0.1, 1.0], "metallic": 0.0, "roughness": 0.7,
                    "emissive_color": [1.0, 0.5, 0.1], "emissive_intensity": 4.0, "alpha": 1.0
                }
            }
        }] },
        "metadata": {}
    });
    write("scene/a.level", level.to_string().as_bytes());

    // As the packager's own program opens the project it packages.
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(root.display().to_string());
    let out = tempfile::tempdir().unwrap();
    let mut options = pulsar_package::PackageOptions::new(root, out.path());
    options.skip_build = true;
    let report = pulsar_package::package(&options).expect("packaged");
    assert!(report.pak.is_some(), "{report:?}");
    pulsar_content::install_content_key(pulsar_content::ContentKey::load_or_create(root).unwrap());
    let content = pulsar_content::ContentRoot::packaged(out.path().join("Content")).unwrap();
    let packed = content.read(MESH).unwrap();
    let clusters = embedded_vgeo(&packed).expect("packaging prepared the cluster data");
    println!("PACKED VG: {} KiB of cluster data", clusters.len() / 1024);
    content.install();
    let unpacked = content.asset_root_in(&out.path().join("cache")).unwrap();

    let target = Target::new(device, queue);
    let view = target.texture.create_view(&Default::default());
    let camera = look_at(glam::Vec3::new(0.0, 0.6, 3.6), glam::Vec3::ZERO, 40.0);
    // The frame `mode` settles on, the level's assets under `assets`.
    let draw = |assets: &Path, mode: VirtualGeometryMode| {
        engine_state::set_project_path(assets.display().to_string());
        let scene = RuntimeLevel::load(&content.path("scene/a.level"))
            .expect("level loads")
            .scene();
        let mut renderer = game_renderer(&target, &scene, DeviceOwner::Renderer);
        renderer
            .host_part_mut::<MeshesHostPart>()
            .expect("the meshes' host part")
            .set_virtual_geometry_settings(Some(VirtualGeometrySettings {
                mode,
                ..Default::default()
            }));
        let mut frames = |count: usize| {
            for _ in 0..count {
                engine_backend::scene::pump_assets(&scene);
                renderer.step_scene(&mut scene.write());
                let frame = renderer.prepare_frame(&camera, [SIZE, SIZE]);
                renderer.render(frame, &view).expect("render");
                target.finish_frame();
            }
            let part = renderer.host_part::<MeshesHostPart>().unwrap();
            part.virtual_geometry_runtime().any_ready()
        };
        let start = std::time::Instant::now();
        let clusters = !matches!(mode, VirtualGeometryMode::Off);
        while frames(4) != clusters
            || changed(&target.read(), &[0; 4].repeat((SIZE * SIZE) as usize)) == 0
        {
            assert!(
                start.elapsed() < std::time::Duration::from_secs(240),
                "{mode:?} was never drawn from {}",
                assets.display()
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        frames(24);
        target.read()
    };
    let classic = draw(&unpacked, VirtualGeometryMode::Off);
    let covered = classic
        .chunks_exact(4)
        .filter(|p| p[0] > p[2].saturating_add(40))
        .count();
    assert!(covered > (SIZE * SIZE / 10) as usize, "{covered} pixels");
    for assets in [unpacked.as_path(), content.root()] {
        let packed = draw(assets, VirtualGeometryMode::Auto);
        let differ = changed(&packed, &classic);
        println!("PACKED VG: {differ} of {covered} pixels differ from the triangles'");
        assert!(differ * 100 <= covered * 3, "{differ} of {covered} differ");
    }
    engine_fs::virtual_fs::serve_packaged_folders(None);
    engine_fs::virtual_fs::reset_to_local();
    pulsar_content::root::set_current(None);
}
