//! Every `.wgsl` file the engine's own pipeline draws with can be edited while
//! it runs: each one, edited, is in a shader the next pipeline is built from.
//! A shader built past `helio_core::shader::module`, a file Rust rewrites
//! before anything knows it, or a pipeline kept outside the graph is caught
//! here by the name of the file whose edit goes nowhere.
//!
//! An object stays on the screen while the shader it is drawn with is edited:
//! no frame between the old picture and the new one is without it.
//!
//! A process of its own: it edits every shader. Needs a GPU device; without
//! one it skips.

use std::path::Path;
use std::sync::Arc;

use engine_backend::scene::{attachments, RuntimeLevel, SceneWorldExt, SharedScene};
use engine_backend::subsystems::render::{
    DeviceOwner, FrameProjection, FrameView, SceneRenderer, SceneRendererOptions,
};
use helio::ReloadMode;
use helio_core::shader::hot;
// Every installed plugin is linked, as the editor links them.
use installed_plugins as _;
use installed_plugins::meshes_plugin::meshes_component::components::StaticMeshComponent;
use serde_json::json;

const DEFERRED: &str = "plugins/Default Pipelines/default/Deferred.rendergraph";

/// Files whose edit does not show until the view is opened again, with why. Shrink it; never add a file a pass of the graph draws with.
const NOT_WITH_THE_PIPELINE: &[(&str, &str)] = &[
    (SCENE, "helio-frame-api/src/shaders/collision_place.wgsl"),
    (
        SCENE,
        "helio-scene-derivations/shaders/hierarchy_resolve.wgsl",
    ),
    (SCENE, "helio-scene-join/shaders/row_join.wgsl"),
    (SCENE, "decals/feature/src/rows_decals.wgsl"),
    (SCENE, "fog/feature/ray/shaders/rows_ray_fog_volume.wgsl"),
    (SCENE, "foliage/feature/place/shaders/rows_layers.wgsl"),
    (SCENE, "light2d/src/rows_light2d.wgsl"),
    (SCENE, "light2d/src/rows_occluder2d.wgsl"),
    (SCENE, "lights/feature/cull/shaders/directional_lights.wgsl"),
    (SCENE, "lights/feature/cull/shaders/scene_join_lights.wgsl"),
    (SCENE, "meshes/api/src/shaders/mesh_join_rows.wgsl"),
    (SCENE, "meshes/component/src/authored_lod.wgsl"),
    (SCENE, "meshes/component/src/authored_lod_apply.wgsl"),
    (SCENE, "meshes/component/src/skin_cache.wgsl"),
    (
        SCENE,
        "meshes/component/src/virtual_geometry_instances.wgsl",
    ),
    (
        SCENE,
        "meshes/feature/object-batch/shaders/scene_join_meshes.wgsl",
    ),
    (
        SCENE,
        "meshes/feature/object-batch/shaders/scene_join_motion.wgsl",
    ),
    (
        SCENE,
        "meshes/feature/object-batch/shaders/scene_join_moved.wgsl",
    ),
    (
        SCENE,
        "neural_fluids/feature/shaders/rows_neural_fluids_volume.wgsl",
    ),
    (SCENE, "particles/feature/src/rows_emitters.wgsl"),
    (SCENE, "sky/feature/src/rows_atmospheres.wgsl"),
    (SCENE, "sprites/feature/batch/src/rows_sprites.wgsl"),
    (SCENE, "sprites/feature/batch/src/rows_sprites2d.wgsl"),
    (SCENE, "water/feature/shaders/rows_volumes.wgsl"),
    (SCENE, "water/feature/shaders/rows_wind.wgsl"),
    (
        "drawn only while the pipeline builds or fails",
        "helio-pass-status-screen/shaders/status_screen.wgsl",
    ),
];

/// A level with one glowing orange cube at the origin, and the cube's radius.
fn level(project: &Path) -> (SharedScene, f32) {
    let cube =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/meshes/primitives/SM_Cube.fbx");
    let cube = engine_fs::virtual_fs::read_file(&cube).unwrap();
    let write = |name: &str, content: &[u8]| {
        let path = project.join(name);
        engine_fs::virtual_fs::create_dir_all(path.parent().unwrap()).unwrap();
        engine_fs::virtual_fs::write_file(&path, content).unwrap();
        path
    };
    write("meshes/cube.fbx", &cube);
    let level = json!({
        "version": "2.1",
        "objects": [{
            "id": "cube", "name": "Cube", "object_type": "Empty",
            "transform": {
                "position": [0.0, 0.0, 0.0], "rotation": [0.0, 25.0, 0.0], "scale": [1.0, 1.0, 1.0]
            },
            "parent": null, "visible": true, "locked": false, "props": {}
        }],
        "components": { "cube": [{
            "index": 0, "class_name": "StaticMeshComponent", "enabled": true, "data": {
                "mesh_asset": "meshes/cube.fbx",
                "legacy_material_override": {
                    "base_color": [1.0, 0.4, 0.05, 1.0], "metallic": 0.0, "roughness": 0.7,
                    "emissive_color": [1.0, 0.4, 0.05], "emissive_intensity": 4.0, "alpha": 1.0
                }
            }
        }] },
        "metadata": {}
    });
    let path = write("mesh.level", level.to_string().as_bytes());
    let scene = RuntimeLevel::load(&path).expect("the level loads").scene();
    let radius = {
        let scene = scene.read();
        let cube = scene.world.entity_for("cube").unwrap();
        let instance = attachments::instances(&scene.world, cube)[0];
        let mesh = scene.world.get::<StaticMeshComponent>(instance).unwrap();
        mesh.bounds_local[3]
    };
    (scene, radius)
}

/// The pixel in the middle of `texture`.
fn middle(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> [u8; 4] {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("shader reload pixel"),
        size: 256,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut from = texture.as_image_copy();
    from.origin = wgpu::Origin3d {
        x: texture.width() / 2,
        y: texture.height() / 2,
        z: 0,
    };
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        from,
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout::default(),
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = buffer.slice(..).get_mapped_range().unwrap();
    [data[0], data[1], data[2], data[3]]
}

/// Joins the scene's rows before the graph runs, with the renderer's life.
const SCENE: &str = "a scene derivation";

/// `text` with a line added between two of its declarations, about halfway: a
/// shader may use a file without its end, or its start.
fn edited(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let declaration = |line: &&str| {
        [
            "fn ",
            "struct ",
            "const ",
            "@compute",
            "@vertex",
            "@fragment",
        ]
        .iter()
        .any(|start| line.starts_with(start))
    };
    let half = lines.len() / 2;
    let at = (half..lines.len())
        .chain((0..half).rev())
        .find(|&at| declaration(&lines[at]) && (at == 0 || !lines[at - 1].starts_with('@')))
        .unwrap_or(lines.len());
    let mut lines = lines;
    lines.insert(at, "// edited while it runs");
    lines.join("\n") + "\n"
}

#[test]
fn an_edit_of_any_shader_of_the_default_pipeline_reaches_it() {
    let dir = tempfile::tempdir().unwrap();
    engine_fs::virtual_fs::write_file(&dir.path().join("Pulsar.toml"), b"# a test project\n")
        .unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(dir.path().display().to_string());

    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: shader reload of the default pipeline");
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

    const SIZE: u32 = 96;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("shader reload target"),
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
    let view = texture.create_view(&Default::default());
    let (scene, radius) = level(dir.path());
    let eye = glam::Vec3::new(0.0, radius, radius * 4.0);
    let camera = FrameView {
        coordinate_space: None,
        identity: None,
        blend: Default::default(),
        cuts: 0,
        eye: eye.as_dvec3(),
        forward: (-eye).normalize(),
        up: glam::Vec3::Y,
        aspect: 1.0,
        projection: FrameProjection::Perspective {
            fov_y: std::f32::consts::FRAC_PI_4,
            near: 0.1,
            far: radius * 40.0,
        },
        crop: None,
    };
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
    let draw = |renderer: &mut SceneRenderer| {
        engine_backend::scene::pump_assets(&scene);
        renderer.step_scene(&mut scene.write());
        let frame = renderer.prepare_frame(&camera, [SIZE, SIZE]);
        renderer.render(frame, &view).expect("render");
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    };
    renderer.renderer.set_blocking_builds(true);
    // The cube is drawn, and nothing is dark as a pipeline is missing.
    let glows = || {
        let [r, g, b, _] = middle(&device, &queue, &texture);
        r > g && r > b.saturating_add(40)
    };
    for frame in 0.. {
        draw(&mut renderer);
        if glows() && helio_core::compile::in_flight() == 0 {
            break;
        }
        assert!(
            frame < 200,
            "no cube: {:?}",
            middle(&device, &queue, &texture)
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(renderer.renderer.pipeline_status().is_ready());

    hot::index_composed();
    let files = hot::files_in_use();
    assert!(files.len() > 100, "only {} files found", files.len());
    for path in &files {
        let text = engine_fs::virtual_fs::read_to_string(path).unwrap();
        hot::set_override(path, edited(&text));
    }
    let edits = hot::generation();
    let started = std::time::Instant::now();
    draw(&mut renderer);
    let frame = started.elapsed();
    // What is built when it is first needed is needed by now.
    for _ in 0..4 {
        draw(&mut renderer);
    }
    let status = renderer.renderer.shader_reload_status();
    eprintln!(
        "{} files edited, one frame of {:.1} s: {:?}",
        files.len(),
        frame.as_secs_f32(),
        status.last_mode
    );
    assert_eq!(status.last_error, None);
    assert_eq!(status.generation, edits);

    let missed: Vec<String> = status
        .not_reached
        .iter()
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .filter(|path| {
            !NOT_WITH_THE_PIPELINE
                .iter()
                .any(|(_, file)| path.ends_with(file))
        })
        .collect();
    for (why, file) in NOT_WITH_THE_PIPELINE {
        assert!(
            files.iter().any(|path| {
                let path = path.to_string_lossy().replace('\\', "/");
                path.ends_with(file)
            }),
            "{file} ({why}) is not in use any more: take it off the list"
        );
    }
    assert!(
        missed.is_empty(),
        "edits that went nowhere:\n{}",
        missed.join("\n")
    );

    // One edit compiles its own shaders and takes the other pipelines over.
    let one = files
        .iter()
        .find(|path| path.ends_with("shaders/postprocess.wgsl"))
        .expect("the grading shader");
    let text = engine_fs::virtual_fs::read_to_string(one).unwrap();
    hot::set_override(one, format!("// edited again\n{text}"));
    let started = std::time::Instant::now();
    draw(&mut renderer);
    let status = renderer.renderer.shader_reload_status();
    eprintln!(
        "{} edited, one frame of {:.1} s: {:?}, {:?}",
        one.display(),
        started.elapsed().as_secs_f32(),
        status.pipelines,
        status.last_mode
    );
    assert_eq!(status.last_error, None);
    assert!(
        matches!(status.last_mode, Some(ReloadMode::Selective { .. })),
        "the other passes keep their state: {:?}",
        status.last_mode
    );
    assert!(
        status.pipelines.compiled * 10 < status.pipelines.reused,
        "{:?}",
        status.pipelines
    );
    for _ in 0..4 {
        draw(&mut renderer);
    }
    assert!(status.not_reached.is_empty());

    // The shader the cube is drawn with, while frames go on as in the editor:
    // the first frame with the edit has the cube, its pipelines compiled.
    assert!(glows());
    renderer.renderer.set_blocking_builds(false);
    let one = files
        .iter()
        .find(|path| path.ends_with("shaders/gbuffer.wgsl"))
        .expect("the G-buffer's shader");
    let text = engine_fs::virtual_fs::read_to_string(one).unwrap();
    hot::set_override(one, format!("// edited again\n{text}"));
    let edit = hot::generation();
    let started = std::time::Instant::now();
    let mut with_the_edit = 0;
    let mut frames = 0;
    while with_the_edit < 4 {
        draw(&mut renderer);
        frames += 1;
        assert!(
            glows(),
            "frame {frames}, {with_the_edit} with the edit, has no cube: {:?}",
            middle(&device, &queue, &texture)
        );
        let status = renderer.renderer.shader_reload_status();
        assert_eq!(status.last_error, None);
        with_the_edit += usize::from(status.generation >= edit);
        assert!(started.elapsed().as_secs() < 900, "the edit never arrives");
    }
    eprintln!(
        "{} edited, {frames} frames in {:.1} s: {:?}",
        one.display(),
        started.elapsed().as_secs_f32(),
        renderer.renderer.shader_reload_status().last_mode
    );
}
