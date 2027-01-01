//! A plugin a project does not enable is absent (Phase C step 2): with the
//! voxel, lights and materials plugins disabled in the project's
//! `Pulsar.toml`, everything installed is linked (as in the editor), yet
//!
//! - their components are not registered: a level holding them loads, keeps
//!   their data verbatim (unresolved) for saving, and refuses new ones;
//! - their Helio features are not in the renderer's feature set, so none of
//!   their passes is in a graph, and the frame's stand-ins take their place
//!   (`Unlit` for the lighting model, no material texture table input);
//! - their settings groups are absent, and so is their level editor UI: the
//!   editor crates' tool modes, Create entries, environment mixer entries
//!   and starter setups are simply not registered (`ui_level_editor::extend`);
//! - a mesh still renders, unlit, with its own albedo.
//!
//! Every preset also builds with each plugin that draws turned off in turn.
//!
//! Re-enabling them (another project) brings them back. A game built for
//! such a project does not even link them: `generated_game_links_only_enabled
//! _plugins` in engine_backend's project builder tests checks its manifest.
//! One test: the plugin set is process-wide. Needs a GPU adapter for the
//! render part (skipped without one).

#![expect(clippy::disallowed_methods)]

mod common;
use common::graph_passes;

use std::path::Path;
use std::sync::{Arc, Mutex};

use engine_backend::scene::{attachments, level_rules, RuntimeLevel, SceneWorldExt, SharedScene};
use engine_backend::subsystems::render::helio_renderer::render_features;
use engine_backend::subsystems::render::{
    DeviceOwner, FrameProjection, FrameView, SceneRenderer, SceneRendererOptions,
};
use helio::{DebugDrawState, PassBuildContext, RendererConfig};
use helio_core::GpuCameraUniforms;
use helio_presets::Preset;
use pulsar_scenedb::gpu::{EngineGpuContext, GpuMirrorHandle, SceneGpuConfig, SceneGpuStore};
use serde_json::json;

// Every installed plugin is linked, as the editor links them.
use installed_plugins as _;

const DISABLED: [&str; 3] = ["pulsar.voxel", "pulsar.lights", "pulsar.materials"];
const SIZE: u32 = 128;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

fn project(enabled: Option<bool>) -> tempfile::TempDir {
    project_listing(&DISABLED, enabled)
}

/// A project whose `Pulsar.toml` sets each of `ids` to `enabled` (or names
/// none of them).
fn project_listing(ids: &[&str], enabled: Option<bool>) -> tempfile::TempDir {
    let project = tempfile::tempdir().unwrap();
    let mut file = String::from("# a test project\n");
    if let Some(enabled) = enabled {
        file.push_str("[plugins]\n");
        for id in ids {
            file.push_str(&format!("\"{id}\" = {enabled}\n"));
        }
    }
    std::fs::write(project.path().join("Pulsar.toml"), file).unwrap();
    std::fs::create_dir_all(project.path().join("meshes")).unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/meshes/primitives/SM_Cube.fbx"),
        project.path().join("meshes/cube.fbx"),
    )
    .unwrap();
    project
}

/// A level with a cube (a mesh, which stays) and a light and a voxel
/// terrain on it (which go).
fn write_level(project: &Path) -> std::path::PathBuf {
    let level = json!({
        "version": "2.1",
        "objects": [{
            "id": "cube", "name": "Cube", "object_type": { "Mesh": "Custom" },
            "transform": { "position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
            "parent": null, "visible": true, "locked": false, "props": {}
        }],
        "components": { "cube": [
            { "index": 0, "class_name": "StaticMeshComponent", "enabled": true, "data": {
                "mesh_asset": "meshes/cube.fbx",
                "legacy_material_override": {
                    "base_color": [1.0, 0.5, 0.1, 1.0], "metallic": 0.0, "roughness": 0.7,
                    "emissive_color": [0.0, 0.0, 0.0], "emissive_intensity": 0.0, "alpha": 1.0
                }
            } },
            { "index": 1, "class_name": "LightComponent", "enabled": true, "data": { "kept": "verbatim" } },
            { "index": 2, "class_name": "VoxelTerrainComponent", "enabled": true, "data": { "radius": 42 } }
        ] },
        "metadata": {}
    });
    let path = project.join("absent.level");
    std::fs::write(&path, level.to_string()).unwrap();
    path
}

fn registered(class: &str) -> bool {
    pulsar_world_registry::component_id_for_class(class).is_some()
}

const ABSENT_FEATURES: [&str; 6] = [
    "helio.voxel",
    "helio.lights.binning",
    "helio.lights.shadow_views",
    "helio.lights.deferred",
    "helio.lights.direct",
    "pulsar.materials",
];

#[test]
fn a_disabled_plugin_is_absent() {
    engine_state::EngineContext::new().set_global();
    let off = project(Some(false));
    engine_state::set_project_path(off.path().display().to_string());

    // The project's plugins: everything but the three.
    for id in DISABLED {
        assert!(!pulsar_plugins::is_enabled(id), "{id} is disabled");
    }
    for id in [
        "pulsar.meshes",
        "pulsar.decals",
        "pulsar.sky",
        "pulsar.water",
    ] {
        assert!(pulsar_plugins::is_enabled(id), "{id} stays enabled");
    }

    // Their components are not registered; others are.
    for class in [
        "LightComponent",
        "ReflectionCaptureComponent",
        "TimeOfDayComponent",
        "VoxelTerrainComponent",
    ] {
        assert!(!registered(class), "{class} is registered");
    }
    for class in [
        "StaticMeshComponent",
        "DecalComponent",
        "AtmosphereComponent",
    ] {
        assert!(registered(class), "{class} is not registered");
    }

    // Their features are not in the renderer's set; the others' are.
    let features = render_features::plugin_features();
    for id in ABSENT_FEATURES {
        assert!(!features.contains(id), "{id} is in the feature set");
    }
    assert!(features.contains("helio.decals") || features.ids().len() > 10);

    // Their settings groups are absent.
    let groups: Vec<_> = pulsar_settings::project::rendering::groups()
        .iter()
        .map(|group| group.key)
        .collect();
    assert!(
        groups
            .iter()
            .all(|key| !key.contains("voxel") && !key.starts_with("shadows")),
        "{groups:?}"
    );

    // Their level editor UI is not registered; the others' is.
    level_editor_ui(false);

    // Their assets: no loader serves a material, a mesh slot naming one
    // draws its imported surface, and a changed material file reloads nothing.
    material_assets(off.path(), false);

    // A level holding them loads; their instances keep their data verbatim.
    let level = write_level(off.path());
    let scene = RuntimeLevel::load(&level).expect("the level loads").scene();
    {
        let scene = scene.read();
        let cube = scene.world.entity_for("cube").unwrap();
        let records = pulsar_world_registry::component_records(&scene.world, cube);
        let classes: Vec<_> = records.iter().map(|r| r.class_name.as_str()).collect();
        assert_eq!(
            classes,
            [
                "StaticMeshComponent",
                "LightComponent",
                "VoxelTerrainComponent"
            ]
        );
        assert_eq!(records[1].data["kept"], json!("verbatim"));
        assert_eq!(records[2].data["radius"], json!(42));
        let instances = attachments::instances(&scene.world, cube);
        assert!(scene
            .world
            .get::<attachments::UnresolvedComponent>(instances[1])
            .is_some());
        // Adding one is refused.
        assert_eq!(
            level_rules::check_new_component(&scene.world, "LightComponent", None, true),
            Err(level_rules::NOT_REGISTERED)
        );
        assert_eq!(
            level_rules::check_new_component(&scene.world, "DecalComponent", None, true),
            Ok(())
        );
    }

    render_with_stand_ins(&scene);

    // Another project enables them: they are back.
    let on = project(Some(true));
    engine_state::set_project_path(on.path().display().to_string());
    for class in ["LightComponent", "VoxelTerrainComponent"] {
        assert!(registered(class), "{class} is back");
    }
    let features = render_features::plugin_features();
    for id in ABSENT_FEATURES {
        assert!(features.contains(id), "{id} is back in the feature set");
    }
    level_editor_ui(true);
    material_assets(on.path(), true);
    // A project that does not list them has every plugin's default (on).
    let silent = project(None);
    engine_state::set_project_path(silent.path().display().to_string());
    assert!(registered("LightComponent"));

    meshes_absent();
    each_plugin_absent_from_presets();
}

/// Every preset builds, with its wiring whole, with each plugin that brings
/// render features turned off in turn (PLUG-005).
fn each_plugin_absent_from_presets() {
    let Some((device, queue)) = device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: presets without each plugin");
        return;
    };
    let drawing: std::collections::BTreeSet<&str> = pulsar_plugins::contributions()
        .iter()
        .filter(|summary| summary.category == "render.features")
        .filter_map(|summary| pulsar_plugins::plugin_of(summary.origin))
        .map(|plugin| plugin.id.as_str())
        .collect();
    assert!(drawing.contains("pulsar.water"), "{drawing:?}");
    for id in drawing {
        // Named first, so a panic below says which plugin was off.
        eprintln!("presets without {id}");
        let off = project_listing(&[id], Some(false));
        engine_state::set_project_path(off.path().display().to_string());
        assert!(!pulsar_plugins::is_enabled(id), "{id} is disabled");
        preset_passes(&device, &queue);
    }
}

/// A project without the meshes (Phase C step 3 part B): no mesh class,
/// feature, importer, content geometry or skinned access; their create
/// entries are absent; a level holding a mesh keeps it verbatim; every
/// preset builds without a mesh pass, the spine clearing the G-buffer.
fn meshes_absent() {
    let off = project_listing(&["pulsar.meshes"], Some(false));
    engine_state::set_project_path(off.path().display().to_string());
    assert!(!pulsar_plugins::is_enabled("pulsar.meshes"));
    for class in [
        "StaticMeshComponent",
        "SkeletalMeshComponent",
        "LODComponent",
        "VirtualGeometryComponent",
        "SplineMeshComponent",
    ] {
        assert!(!registered(class), "{class} is registered");
    }
    assert!(registered("LightComponent"), "the lights stay");
    // the animator stays: it drives skinned meshes through a contract, and has none
    assert!(registered("AnimationComponent"), "the animator stays");
    assert!(helio_component::skinning::skeletal_pose_access().is_some());
    let features = render_features::plugin_features();
    for id in [
        "helio.mesh.batch",
        "helio.mesh.cull",
        "helio.mesh.gbuffer",
        "helio.mesh.shadow",
    ] {
        assert!(!features.contains(id), "{id} is in the feature set");
    }
    assert!(
        asset_import::importer_for("fbx").is_none(),
        "a model importer is registered"
    );
    assert!(helio_component::skinning::skinned_mesh_access().is_none());
    let entries: Vec<_> = ui_level_editor::extend::create_entries()
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    assert!(!entries.contains(&"mesh_cube"), "{entries:?}");
    assert!(entries.contains(&"light_point"), "{entries:?}");

    // The level loads; its mesh is kept as it was, and adding one is refused.
    // (Only the cube: the other plugins are enabled here, and the shared
    // level's light and voxel records are placeholders their classes refuse.)
    let level = write_level(off.path());
    let mut cube_only: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&level).unwrap()).unwrap();
    cube_only["components"]["cube"]
        .as_array_mut()
        .unwrap()
        .truncate(1);
    std::fs::write(&level, cube_only.to_string()).unwrap();
    let scene = RuntimeLevel::load(&level).expect("the level loads").scene();
    {
        let scene = scene.read();
        let cube = scene.world.entity_for("cube").unwrap();
        let records = pulsar_world_registry::component_records(&scene.world, cube);
        assert_eq!(records[0].class_name, "StaticMeshComponent");
        assert_eq!(records[0].data["mesh_asset"], json!("meshes/cube.fbx"));
        let instances = attachments::instances(&scene.world, cube);
        assert!(scene
            .world
            .get::<attachments::UnresolvedComponent>(instances[0])
            .is_some());
        assert_eq!(
            level_rules::check_new_component(&scene.world, "StaticMeshComponent", None, true),
            Err(level_rules::NOT_REGISTERED)
        );
    }

    // No mesh pass in any preset's graph; the spine clears the G-buffer.
    if let Some((device, queue)) = device() {
        for (preset, passes) in preset_passes(&device, &queue) {
            for name in [
                "ObjectBatch",
                "GBuffer",
                "Shadow",
                "IndirectDispatch",
                "OcclusionCull",
                // No emitter sampler: the frame's tree serves the lights'
                // records alone.
                "MeshEmitterRecords",
                "MeshEmitterResolve",
                "MeshEmitterDensity",
            ] {
                assert!(!passes.contains(&name), "{preset}: {name} is in the graph");
            }
            if passes.contains(&"DeferredLight") {
                assert!(
                    passes.contains(&"GBufferClear"),
                    "{preset}: nothing writes the G-buffer: {passes:?}"
                );
            }
        }
    } else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: absent meshes graphs");
    }

    // Enabled again: back.
    let on = project_listing(&["pulsar.meshes"], Some(true));
    engine_state::set_project_path(on.path().display().to_string());
    assert!(registered("StaticMeshComponent"));
    assert!(asset_import::importer_for("fbx").is_some());
    assert!(helio_component::skinning::skinned_mesh_access().is_some());
}

/// Every engine preset's graph over the enabled plugins' features: its
/// name and pass names.
fn preset_passes(
    device: &Arc<wgpu::Device>,
    queue: &Arc<wgpu::Queue>,
) -> Vec<(String, Vec<&'static str>)> {
    let buffer = |label: &str, size: u64| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::UNIFORM
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    };
    let camera = buffer(
        "Scene Camera Buffer",
        (std::mem::size_of::<GpuCameraUniforms>() * 2) as u64,
    );
    let debug_camera = buffer("Debug Camera Buffer", 64);
    let stats = helio::FrameStats::new(device);
    let gpu_context = EngineGpuContext::new(Arc::clone(device), Arc::clone(queue));
    let store = SceneGpuStore::new(
        &gpu_context,
        SceneGpuConfig {
            classes: Vec::new(),
            tombstone_headroom: 0,
            max_cells_metadata: 0,
        },
    );
    let scene_db = GpuMirrorHandle::new(Arc::new(store), Arc::clone(queue));
    let features = render_features::plugin_features();
    let config = render_features::configure(RendererConfig::new(SIZE, SIZE, FORMAT));
    Preset::ALL
        .into_iter()
        .map(|preset| {
            let graph = preset.with_features(&features).build(PassBuildContext {
                device,
                queue,
                config: config.clone(),
                debug_state: Arc::new(Mutex::new(DebugDrawState::default())),
                camera_buffer: &camera,
                debug_camera_buffer: &debug_camera,
                stats: &stats,
                owns_device: false,
                scene_db: scene_db.clone(),
            });
            if let Err(error) = graph.validate_dependencies() {
                panic!("{}: {error}", preset.name());
            }
            let passes = graph
                .pass_identities()
                .into_iter()
                .map(|pass| pass.name)
                .collect();
            (preset.name().to_string(), passes)
        })
        .collect()
}

/// The materials' assets are served (`present`) or not: the material asset
/// kind's loader and reloads are the materials plugin's, reached by the
/// meshes through the materials' api only.
fn material_assets(project: &Path, present: bool) {
    use helio_component::asset_component::{asset_sources_for_file, load_asset_now};
    use helio_mats::asset::{SurfaceMaterialDocument, SurfaceValues, MATERIAL_ASSET_KIND};
    use installed_plugins::meshes_plugin::meshes_component::components::{
        resolve_slot_material, StaticMeshMaterialSlot,
    };
    let red = [1.0, 0.0, 0.0, 1.0];
    let file = project.join("materials/red.mat");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let document = SurfaceMaterialDocument::from(SurfaceValues {
        base_color: red,
        ..Default::default()
    });
    std::fs::write(&file, serde_json::to_vec(&document).unwrap()).unwrap();

    assert_eq!(
        load_asset_now(MATERIAL_ASSET_KIND, "materials/red.mat").is_ok(),
        present
    );
    let slot = StaticMeshMaterialSlot {
        material_asset: "materials/red.mat".into(),
        ..Default::default()
    };
    let drawn = resolve_slot_material(Some(&slot), None).row.base_color;
    if present {
        assert_eq!(drawn, red, "the slot draws its material");
    } else {
        assert_eq!(
            drawn,
            SurfaceValues::default().base_color,
            "the slot draws its imported surface"
        );
    }
    let reloads = asset_sources_for_file(&plugin_editor_api::AssetKind::Material, &file);
    assert_eq!(!reloads.is_empty(), present, "{reloads:?}");
}

/// The disabled plugins' level editor UI is registered (`present`) or not;
/// the enabled plugins' always is.
fn level_editor_ui(present: bool) {
    use ui_level_editor::extend;
    let state = ui_level_editor::LevelEditorState::new();
    let modes: Vec<_> = state
        .editor
        .tool_mode_registry
        .modes()
        .iter()
        .map(|mode| mode.id().0)
        .collect();
    for (mode, disabled) in [
        ("level_edit", false),
        ("spline", false),
        ("foliage", false),
        ("voxel_sculpt", true),
        ("terrain", true),
    ] {
        assert_eq!(
            modes.contains(&mode),
            present || !disabled,
            "{mode}: {modes:?}"
        );
    }
    let entries: Vec<_> = extend::create_entries()
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    for (entry, disabled) in [
        ("light_point", true),
        ("light_directional", true),
        ("mesh_cube", false),
        ("sky", false),
        ("wind", false),
        ("environment_global_fog", false),
    ] {
        assert_eq!(
            entries.contains(&entry),
            present || !disabled,
            "{entry}: {entries:?}"
        );
    }
    // The starter setups are the lights'.
    assert_eq!(!extend::environment_presets().is_empty(), present);
    let listed: Vec<_> = extend::environment_listings()
        .into_iter()
        .map(|listing| listing.class_name)
        .collect();
    assert_eq!(listed.contains(&"LightComponent"), present, "{listed:?}");
    assert!(listed.contains(&"GlobalFogComponent"), "{listed:?}");
    let sections: Vec<_> = extend::level_component_sections()
        .into_iter()
        .map(|section| section.class_name)
        .collect();
    assert_eq!(
        sections,
        ["AtmosphereComponent", "WindComponent", "World2DComponent"]
    );
}

fn device() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>)> {
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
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

/// The engine's presets without the three: no light, voxel or material
/// passes or inputs, the spine's `Unlit` resolving the G-buffer; and the
/// cube renders, unlit, in its albedo.
fn render_with_stand_ins(scene: &SharedScene) {
    let Some((device, queue)) = device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: absent plugins render");
        return;
    };
    let buffer = |label: &str, size: u64| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::UNIFORM
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    };
    let camera = buffer(
        "Scene Camera Buffer",
        (std::mem::size_of::<GpuCameraUniforms>() * 2) as u64,
    );
    let debug_camera = buffer("Debug Camera Buffer", 64);
    let stats = helio::FrameStats::new(&device);
    let gpu_context = EngineGpuContext::new(Arc::clone(&device), Arc::clone(&queue));
    let store = SceneGpuStore::new(
        &gpu_context,
        SceneGpuConfig {
            classes: Vec::new(),
            tombstone_headroom: 0,
            max_cells_metadata: 0,
        },
    );
    let scene_db = GpuMirrorHandle::new(Arc::new(store), Arc::clone(&queue));
    let features = render_features::plugin_features();
    let config = render_features::configure(RendererConfig::new(SIZE, SIZE, FORMAT));
    for preset in Preset::ALL {
        let graph = preset.with_features(&features).build(PassBuildContext {
            device: &device,
            queue: &queue,
            config: config.clone(),
            debug_state: Arc::new(Mutex::new(DebugDrawState::default())),
            camera_buffer: &camera,
            debug_camera_buffer: &debug_camera,
            stats: &stats,
            owns_device: false,
            scene_db: scene_db.clone(),
        });
        let passes: Vec<_> = graph
            .pass_identities()
            .into_iter()
            .map(|pass| pass.name)
            .collect();
        for name in [
            "ShadowMatrix",
            "LightCull",
            "DeferredLight",
            "DirectCandidates",
            "DirectReuse",
            "DirectCombine",
            "DirectShade",
        ] {
            assert!(
                !passes.contains(&name),
                "{}: {name} is in the graph",
                preset.name()
            );
        }
        assert!(
            passes.iter().all(|pass| !pass.contains("Voxel")),
            "{}: a voxel pass is in the graph: {passes:?}",
            preset.name()
        );
        assert!(
            !graph_passes::inputs(&graph)
                .iter()
                .any(|input| input == helio_mats::MATERIAL_TEXTURES),
            "{}: the material texture table is an input",
            preset.name()
        );
        if passes.contains(&"GBuffer") {
            assert!(
                passes.contains(&"Unlit"),
                "{}: nothing resolves the G-buffer: {passes:?}",
                preset.name()
            );
        }
    }

    // The cube, unlit: its albedo (orange) where it is drawn.
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("absent-plugins-target"),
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
    let view = texture.create_view(&Default::default());
    let mut renderer = SceneRenderer::new(
        Arc::clone(&device),
        Arc::clone(&queue),
        scene,
        SIZE,
        SIZE,
        FORMAT,
        SceneRendererOptions {
            // The pipeline a level that names none runs: the render pipelines
            // plugin's deferred graph, made for this project's plugins.
            pipeline: Some(
                engine_backend::subsystems::render::helio_renderer::pipelines::migrate_pipeline_id(
                    engine_backend::subsystems::render::helio_renderer::pipelines::LEGACY_DEFAULT_PIPELINE
                        .to_string(),
                ),
            ),
            ..SceneRendererOptions::game(DeviceOwner::Renderer, false)
        },
    );
    // Framed from the cube's own size, as the runtime parity test does.
    let radius = {
        let scene = scene.read();
        let cube = scene.world.entity_for("cube").unwrap();
        let instance = attachments::instances(&scene.world, cube)[0];
        scene
            .world
            .get::<installed_plugins::meshes_plugin::meshes_component::components::StaticMeshComponent>(instance)
            .expect("the cube's mesh is registered (the meshes plugin is enabled)")
            .bounds_local[3]
    };
    assert!(radius > 0.0, "the cube's geometry loaded");
    let distance = radius * 4.0;
    let eye = glam::Vec3::new(0.0, distance / 6.0, distance);
    let camera = FrameView {
        eye: eye.as_dvec3(),
        coordinate_space: None,
        identity: None,
        blend: Default::default(),
        cuts: 0,
        forward: (-eye).normalize(),
        up: glam::Vec3::Y,
        aspect: 1.0,
        projection: FrameProjection::Perspective {
            fov_y: std::f32::consts::FRAC_PI_4,
            near: 0.1,
            far: distance * 10.0,
        },
        crop: None,
    };
    // Frames until one starts with no pipeline compile in flight and starts none
    // (they compile off the frame: `helio_core::compile`): that frame ran every
    // pass with its pipelines ready, however long the compiles took. Nothing in
    // flight at both ends is not enough, as a draw's variant is asked for while
    // the frame records and can be built before it ends, after its draw was
    // skipped. The renderer must also have asked for no more frames: without
    // `MULTI_DRAW_INDIRECT_COUNT` (Metal) the mesh draws are sized by counts
    // read back from the GPU some frames after the content appears.
    let started = std::time::Instant::now();
    let mut frames = 0;
    loop {
        let before = frames > 0 && helio_core::compile::in_flight() == 0 && !renderer.needs_frame();
        let started_before = helio_core::compile::started();
        renderer.step_scene(&mut scene.write());
        let frame = renderer.prepare_frame(&camera, [SIZE, SIZE]);
        renderer.render(frame, &view).expect("render");
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        frames += 1;
        if before && helio_core::compile::started() == started_before {
            break;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(600),
            "the renderer has not settled after ten minutes ({frames} frames)"
        );
    }
    let pixels = read(&device, &queue, &texture);
    let centre = ((SIZE / 2 * SIZE + SIZE / 2) * 4) as usize;
    let [r, g, b] = [pixels[centre], pixels[centre + 1], pixels[centre + 2]];
    println!("ABSENT_PLUGINS centre pixel {r} {g} {b}");
    if let Ok(dir) = std::env::var("ABSENT_PLUGINS_DUMP") {
        image::save_buffer(
            Path::new(&dir).join("absent_plugins.png"),
            &pixels,
            SIZE,
            SIZE,
            image::ColorType::Rgba8,
        )
        .unwrap();
    }
    assert!(
        r > g && g > b && r > 60,
        "the cube is not drawn in its albedo: {r} {g} {b}"
    );
}

fn read(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<u8> {
    let row = SIZE * 4;
    let padded =
        row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (padded * SIZE) as u64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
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
    queue.submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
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
