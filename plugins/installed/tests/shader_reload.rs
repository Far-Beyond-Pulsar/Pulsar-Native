//! Every `.wgsl` file the engine's own pipeline draws with can be edited while
//! it runs: each one, edited, is in a shader the next pipeline is built from.
//! A shader built past `helio_core::shader::module`, a file Rust rewrites
//! before anything knows it, or a pipeline kept outside the graph is caught
//! here by the name of the file whose edit goes nowhere.
//!
//! A process of its own: it edits every shader. Needs a GPU device; without
//! one it skips.

use std::sync::Arc;

use engine_backend::subsystems::render::{
    DeviceOwner, FrameProjection, FrameView, SceneRenderer, SceneRendererOptions,
};
use helio_core::shader::hot;
// Every installed plugin is linked, as the editor links them.
use installed_plugins as _;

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
    (SCENE, "water/feature/shaders/rows_hitboxes.wgsl"),
    (SCENE, "water/feature/shaders/rows_volumes.wgsl"),
    (SCENE, "water/feature/shaders/rows_wind.wgsl"),
    (
        "drawn only while the pipeline builds or fails",
        "helio-pass-status-screen/shaders/status_screen.wgsl",
    ),
];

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
    std::fs::write(dir.path().join("Pulsar.toml"), "# a test project\n").unwrap();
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
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    let eye = glam::Vec3::new(0.0, 2.0, 5.0);
    let camera = FrameView {
        coordinate_space: None,
        eye: eye.as_dvec3(),
        forward: (-eye).normalize(),
        up: glam::Vec3::Y,
        aspect: 1.0,
        projection: FrameProjection::Perspective {
            fov_y: std::f32::consts::FRAC_PI_4,
            near: 0.1,
            far: 100.0,
        },
        crop: None,
    };
    let scene = Arc::new(parking_lot::RwLock::new(engine_backend::scene::new_scene()));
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
        renderer.step_scene(&mut scene.write());
        let frame = renderer.prepare_frame(&camera, [SIZE, SIZE]);
        renderer.render(&frame.camera, &view).expect("render");
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    };
    renderer.renderer.set_blocking_builds(true);
    for _ in 0..3 {
        draw(&mut renderer);
    }
    assert!(renderer.renderer.pipeline_status().is_ready());

    hot::index_composed();
    let files = hot::files_in_use();
    if let Some(list) = std::env::var_os("SHADER_RELOAD_FILES") {
        let names: Vec<String> = files.iter().map(|p| p.display().to_string()).collect();
        std::fs::write(list, names.join("\n")).unwrap();
    }
    assert!(files.len() > 100, "only {} files found", files.len());
    for path in &files {
        let text = std::fs::read_to_string(path).unwrap();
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
    let text = std::fs::read_to_string(one).unwrap();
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
        status.pipelines.compiled * 10 < status.pipelines.reused,
        "{:?}",
        status.pipelines
    );
    for _ in 0..4 {
        draw(&mut renderer);
    }
    assert!(status.not_reached.is_empty());
}
