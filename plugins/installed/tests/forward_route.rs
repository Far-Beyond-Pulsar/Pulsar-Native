//! What a level drawn by Forward puts through the G-buffer, with every plugin
//! installed (`helio_frame_api::surface_route`): nothing in a level that shows
//! only ordinary meshes, so a kind that never says it has nothing to draw makes
//! every forward level pay for a G-buffer, and fails here.

#![expect(clippy::disallowed_methods)]

use std::sync::Arc;

use engine_backend::scene::RuntimeLevel;
use engine_backend::subsystems::render::{
    DeviceOwner, FrameProjection, FrameView, SceneRenderer, SceneRendererOptions,
};
use serde_json::json;

// Every installed plugin is linked, as the editor links them.
use installed_plugins as _;

const FORWARD: &str = "plugins/Default Pipelines/default/Forward.rendergraph";
const SIZE: u32 = 64;
/// Frames for a level's rows to reach the graph.
const FRAMES: u32 = 12;

fn device() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>)> {
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: helio::required_wgpu_features(adapter.features()),
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        experimental_features: helio::required_experimental_features(adapter.features()),
        ..Default::default()
    }))
    .expect("the adapter gives the device the editor asks for");
    Some((Arc::new(device), Arc::new(queue)))
}

/// The passes in a forward frame of a level holding one object of each of
/// `classes`.
fn members(
    device: &Arc<wgpu::Device>,
    queue: &Arc<wgpu::Queue>,
    project: &std::path::Path,
    classes: &[&str],
) -> Vec<&'static str> {
    let objects: Vec<_> = classes
        .iter()
        .map(|class| {
            json!({
                "id": class, "name": class, "object_type": "Empty",
                "transform": { "position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
                "parent": null, "visible": true, "locked": false, "props": {}
            })
        })
        .collect();
    let components: serde_json::Map<_, _> = classes
        .iter()
        .map(|class| {
            let data = if *class == "StaticMeshComponent" {
                json!({ "mesh_asset": "meshes/cube.fbx" })
            } else if *class == "FoliageVolume" {
                json!({ "plants": [{}] })
            } else {
                json!({})
            };
            let of = json!([{ "index": 0, "class_name": class, "enabled": true, "data": data }]);
            ((*class).to_owned(), of)
        })
        .collect();
    let path = project.join("test.level");
    let level =
        json!({ "version": "2.1", "objects": objects, "components": components, "metadata": {} });
    std::fs::write(&path, level.to_string()).unwrap();
    let scene = RuntimeLevel::load(&path).expect("the level loads").scene();

    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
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
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = target.create_view(&Default::default());
    let eye = glam::Vec3::new(0.0, 2.0, 6.0);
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
            far: 1000.0,
        },
        crop: None,
    };
    let mut renderer = SceneRenderer::new(
        Arc::clone(device),
        Arc::clone(queue),
        &scene,
        SIZE,
        SIZE,
        format,
        SceneRendererOptions {
            pipeline: Some(FORWARD.into()),
            ..SceneRendererOptions::game(DeviceOwner::Renderer, false)
        },
    );
    let started = std::time::Instant::now();
    let mut drawn = 0;
    while drawn < FRAMES {
        renderer.step_scene(&mut scene.write());
        let frame = renderer.prepare_frame(&camera, [SIZE, SIZE]);
        renderer.render(frame, &view).expect("a frame");
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let status = renderer.renderer.pipeline_status();
        assert!(
            started.elapsed().as_secs() < 270,
            "the pipeline is not built: {status:?}"
        );
        if status.is_ready() && !renderer.renderer.pipeline_change_pending() {
            drawn += 1;
        } else {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    renderer.renderer.graph_members()
}

#[test]
fn only_a_level_with_a_kind_that_needs_it_has_a_gbuffer_in_forward() {
    engine_state::EngineContext::new().set_global();
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), "# a test project\n").unwrap();
    std::fs::create_dir_all(project.path().join("meshes")).unwrap();
    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/meshes/primitives/SM_Cube.fbx"),
        project.path().join("meshes/cube.fbx"),
    )
    .unwrap();
    engine_state::set_project_path(project.path().display().to_string());
    let Some((device, queue)) = device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: what forward puts through the G-buffer");
        return;
    };
    let members = |classes: &[&str]| members(&device, &queue, project.path(), classes);

    let plain = members(&["StaticMeshComponent", "LightComponent"]);
    eprintln!("a level of meshes: {plain:?}");
    assert!(plain.contains(&"ForwardLit"), "{plain:?}");
    let of_the_gbuffer = ["GBufferClear", "GBuffer", "ForwardResolve"];
    let held: Vec<_> = plain
        .iter()
        .filter(|name| of_the_gbuffer.contains(name))
        .collect();
    assert!(
        held.is_empty(),
        "a level of ordinary meshes goes through the G-buffer: {plain:?}"
    );

    // A decal is painted by the shaders of the surfaces under it.
    let decal = members(&["StaticMeshComponent", "LightComponent", "DecalComponent"]);
    eprintln!("with a decal: {decal:?}");
    for own in ["DecalBin", "ForwardLit"] {
        assert!(decal.contains(&own), "{own}: {decal:?}");
    }
    for name in of_the_gbuffer.iter().chain(&["DecalApply"]) {
        assert!(!decal.contains(name), "{decal:?}");
    }
    // Procedural plants are lit as they are drawn.
    let plants = members(&["StaticMeshComponent", "LightComponent", "FoliageVolume"]);
    eprintln!("with plants: {plants:?}");
    for own in ["FoliageForward", "ForwardLit"] {
        assert!(plants.contains(&own), "{own}: {plants:?}");
    }
    for name in of_the_gbuffer.iter().chain(&["FoliageGBuffer"]) {
        assert!(!plants.contains(name), "{plants:?}");
    }
}
