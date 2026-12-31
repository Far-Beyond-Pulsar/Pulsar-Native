//! The shipped render pipelines as the editor and the game see them: the
//! `pulsar.default_pipelines` plugin's files in every project's
//! `plugins/pulsar.default_pipelines/default/` folder, registered by the engine before
//! a renderer asks, made for the project's plugins, and the migration of a
//! level that names Helio's old default (or none, from before pipelines were
//! explicit) to them.
//!
//! The GPU part builds `Deferred.rendergraph` the way a viewport does and
//! requires the passes the deferred preset builds with every plugin's
//! features: the sky, the voxel terrain and the lights are in the frame.

#![expect(clippy::disallowed_methods)]

use std::sync::{Arc, Mutex};

use engine_backend::subsystems::render::helio_renderer::{pipelines, render_features};
use helio::{DebugDrawState, IntoGraph, PassBuildContext, RendererConfig};
use helio_core::GpuCameraUniforms;
use helio_presets::Preset;
use pulsar_scenedb::gpu::{EngineGpuContext, GpuMirrorHandle, SceneGpuConfig, SceneGpuStore};

// Every installed plugin is linked, as the editor links them.
use installed_plugins as _;

const DEFERRED: &str = "plugins/Default Pipelines/default/Deferred.rendergraph";
const DEFERRED_FXAA: &str = "plugins/Default Pipelines/default/DeferredFxaa.rendergraph";

/// The process's project and plugin set are global: one test at a time.
static PROJECT: Mutex<()> = Mutex::new(());

fn open_project(toml: &str) -> tempfile::TempDir {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), toml).unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    project
}

fn node_kinds(text: &str) -> Vec<String> {
    let asset = helio_graph_asset::GraphAsset::from_json(text).expect("the file parses");
    asset
        .nodes
        .iter()
        .chain(
            asset
                .sections
                .iter()
                .flat_map(|section| section.nodes.iter()),
        )
        .map(|node| node.kind.clone())
        .collect()
}

/// A new level names Forward on an Apple device, in a new file and in one that
/// is not saved yet. Elsewhere no plugin offers new levels a pipeline.
#[test]
fn a_new_level_starts_with_forward_on_an_apple_device_only() {
    use ui_level_editor::world_settings_data::{settings_of_new_level, WorldSettingsData};

    let _one = PROJECT.lock().unwrap_or_else(|e| e.into_inner());
    let _project = open_project("# a test project\n");
    pipelines::ensure_project_pipelines();
    let expected = cfg!(target_vendor = "apple")
        .then(|| "plugins/Default Pipelines/default/Forward.rendergraph".to_owned());

    let unsaved = WorldSettingsData::of_new_level();
    assert_eq!(unsaved.render_pipeline, expected);

    let mut level = serde_json::json!({ "world_settings": settings_of_new_level() });
    assert_eq!(
        level["world_settings"]
            .get("render_pipeline")
            .and_then(|id| id.as_str()),
        expected.as_deref()
    );
    // Reading the file keeps the choice: the migration is for old levels.
    WorldSettingsData::migrate_level(&mut level);
    if let Some(expected) = &expected {
        assert_eq!(
            level["world_settings"]["render_pipeline"],
            expected.as_str()
        );
    }
}

#[test]
fn forward_says_what_it_draws_through_a_gbuffer_and_leaves_nothing_out() {
    let _one = PROJECT.lock().unwrap_or_else(|e| e.into_inner());
    let _project = open_project("# a test project\n");
    pipelines::ensure_project_pipelines();
    // By what the plugins call it: no plugin says anything for this.
    const FORWARD: &str = "plugins/Default Pipelines/default/Forward.rendergraph";
    let slower = pipelines::through_gbuffer_of(FORWARD);
    println!("drawn through a G-buffer: {slower:?}");
    for name in [
        "Foliage",
        "Mesh Impostors, Second Batch",
        "Virtual Geometry",
        "Voxel",
    ] {
        assert!(slower.iter().any(|n| n == name), "{name} in {slower:?}");
    }
    // The surfaces' own shaders paint these.
    assert!(!slower.iter().any(|n| n == "Decals"), "{slower:?}");
    assert!(pipelines::through_gbuffer_of(DEFERRED).is_empty());
    for id in [FORWARD, DEFERRED] {
        assert!(pipelines::left_out_of(id).is_empty(), "{id}");
    }
}

#[test]
fn the_shipped_pipelines_are_the_plugins_files_and_old_levels_run_them() {
    let _one = PROJECT.lock().unwrap_or_else(|e| e.into_inner());
    let project = open_project("# a test project\n");

    // The folder is there, made for the installed plugins: the voxel
    // terrain's and the sky's nodes are in the deferred graph.
    let file = project.path().join(DEFERRED);
    let text = engine_fs::virtual_fs::read_to_string(&file).expect("the plugin serves the file");
    let kinds = node_kinds(&text);
    for kind in [
        "helio.pass.voxel_chunks",
        "helio.pass.atmosphere_composite",
        "helio.pass.deferred_light",
        helio_presets::features::ANTIALIASING,
    ] {
        assert!(kinds.iter().any(|k| k == kind), "{kind} is in the file");
    }

    // The engine registered it before anyone asked, by its project path.
    assert!(
        matches!(
            pipelines::pipeline_state(Some(DEFERRED)),
            pipelines::PipelineState::Assigned { .. }
        ),
        "state={:?}; listed={:?}",
        pipelines::pipeline_state(Some(DEFERRED)),
        pipelines::list_pipelines()
    );
    let listed: Vec<String> = pipelines::list_pipelines()
        .into_iter()
        .map(|pipeline| pipeline.id)
        .collect();
    for stem in ["Deferred", "DeferredFxaa", "Forward"] {
        let id = format!("plugins/Default Pipelines/default/{stem}.rendergraph");
        assert!(listed.contains(&id), "{id} in {listed:?}");
    }

    // A level from before pipelines were explicit, and one that names the old
    // default by id, both run the file.
    for level in [
        r#"{"version":"2.1"}"#,
        r#"{"world_settings":{"pipeline_version":1,"render_pipeline":"helio.deferred"}}"#,
    ] {
        assert_eq!(
            pipelines::render_pipeline_of_level(level).as_deref(),
            Some(DEFERRED),
            "{level}"
        );
    }
    // The deleted light-field (HLFS) pipelines, by their old built-in ids and
    // by the files that served them, run the deferred files.
    for (old, now) in [
        ("helio.hlfs", DEFERRED),
        ("helio.fxaa_hlfs", DEFERRED_FXAA),
        (
            "plugins/Default Pipelines/default/HLFS.rendergraph",
            DEFERRED,
        ),
        (
            "plugins/Default Pipelines/default/HLFS_FXAA.rendergraph",
            DEFERRED_FXAA,
        ),
        (
            "plugins/pulsar.default_pipelines/HLFS.rendergraph",
            DEFERRED,
        ),
    ] {
        assert_eq!(pipelines::migrate_pipeline_id(old.into()), now, "{old}");
    }
    assert_eq!(
        pipelines::migrate_pipeline_id("plugins/Default Pipelines/Deferred.rendergraph".into()),
        DEFERRED,
        "the former visible plugin-root path migrates to the default subfolder"
    );
    // A project's own graph keeps its id.
    assert_eq!(
        pipelines::migrate_pipeline_id("graphs/mine.rendergraph".into()),
        "graphs/mine.rendergraph"
    );
}

#[test]
fn without_a_kind_the_shipped_graph_has_none_of_its_nodes_and_still_runs() {
    let _one = PROJECT.lock().unwrap_or_else(|e| e.into_inner());
    let project = open_project("[plugins]\n\"pulsar.voxel\" = false\n");
    let text = engine_fs::virtual_fs::read_to_string(&project.path().join(DEFERRED))
        .expect("the plugin serves the file");
    assert!(!node_kinds(&text)
        .iter()
        .any(|k| k == "helio.pass.voxel_chunks"));
    assert!(matches!(
        pipelines::pipeline_state(Some(DEFERRED)),
        pipelines::PipelineState::Assigned { .. }
    ));
    pulsar_plugins::deactivate();
}

#[test]
fn with_the_plugin_disabled_an_old_level_says_its_pipeline_is_missing() {
    let _one = PROJECT.lock().unwrap_or_else(|e| e.into_inner());
    let _project = open_project("[plugins]\n\"pulsar.default_pipelines\" = false\n");
    assert_eq!(
        pipelines::render_pipeline_of_level(r#"{"version":"2.1"}"#).as_deref(),
        Some(pipelines::LEGACY_DEFAULT_PIPELINE)
    );
    assert_eq!(
        pipelines::pipeline_state(Some(pipelines::LEGACY_DEFAULT_PIPELINE)),
        pipelines::PipelineState::NotFound(pipelines::LEGACY_DEFAULT_PIPELINE.into())
    );
    pulsar_plugins::deactivate();
}

fn device() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>)> {
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: helio::required_wgpu_features(adapter.features()),
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        experimental_features: helio::required_experimental_features(adapter.features()),
        ..Default::default()
    }))
    .ok()?;
    Some((Arc::new(device), Arc::new(queue)))
}

/// The pass names a pipeline builds, in order.
fn passes(
    pipeline: Box<dyn IntoGraph>,
    device: &Arc<wgpu::Device>,
    queue: &Arc<wgpu::Queue>,
) -> Vec<String> {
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
    let store = SceneGpuStore::new(
        &EngineGpuContext::new(Arc::clone(device), Arc::clone(queue)),
        SceneGpuConfig {
            classes: Vec::new(),
            tombstone_headroom: 0,
            max_cells_metadata: 0,
        },
    );
    let graph = pipeline
        .into_graph(PassBuildContext {
            device,
            queue,
            config: render_features::configure(RendererConfig::new(
                256,
                256,
                wgpu::TextureFormat::Rgba8UnormSrgb,
            )),
            debug_state: Arc::new(std::sync::Mutex::new(DebugDrawState::default())),
            camera_buffer: &camera,
            debug_camera_buffer: &debug_camera,
            stats: &stats,
            owns_device: false,
            scene_db: GpuMirrorHandle::new(Arc::new(store), Arc::clone(queue)),
        })
        .expect("the pipeline builds");
    graph
        .pass_identities()
        .into_iter()
        .map(|pass| pass.name.to_string())
        .collect()
}

/// The shipped file builds exactly what the deferred preset builds with every
/// plugin's features (what `helio.deferred` was), the sky and the terrain
/// included.
#[test]
fn the_deferred_file_builds_the_deferred_preset_with_every_plugin() {
    let _one = PROJECT.lock().unwrap_or_else(|e| e.into_inner());
    let _project = open_project("# a test project\n");
    let Some((device, queue)) = device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: shipped deferred pipeline");
        return;
    };
    let from_file = passes(
        pipelines::create_pipeline(Some(DEFERRED)).expect("registered"),
        &device,
        &queue,
    );
    let from_preset = passes(
        Box::new(Preset::Deferred.with_features(&render_features::plugin_features())),
        &device,
        &queue,
    );
    assert_eq!(from_file, from_preset);
    for pass in ["AtmosphereComposite", "DeferredLight"] {
        assert!(
            from_file.iter().any(|p| p.contains(pass)),
            "{pass} in {from_file:?}"
        );
    }
}

/// Every backend this machine has an adapter for.
fn devices_by_backend() -> Vec<(wgpu::Backend, Arc<wgpu::Device>, Arc<wgpu::Queue>)> {
    let mut found = Vec::new();
    for backends in [
        wgpu::Backends::VULKAN,
        wgpu::Backends::DX12,
        wgpu::Backends::METAL,
    ] {
        let mut descriptor = helio_core::wgpu_instance_descriptor();
        descriptor.backends = backends;
        let instance = wgpu::Instance::new(descriptor);
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            continue;
        };
        let backend = adapter.get_info().backend;
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                required_features: helio::required_wgpu_features(adapter.features()),
                required_limits: helio::required_wgpu_limits(adapter.limits()),
                experimental_features: helio::required_experimental_features(adapter.features()),
                ..Default::default()
            }))
        else {
            continue;
        };
        found.push((backend, Arc::new(device), Arc::new(queue)));
    }
    found
}

/// The editor's viewport renderer builds and draws on every backend: first
/// with no pipeline (Helio's status screen, which draws its text with the
/// debug overlay), then the shipped deferred pipeline. The editor runs on
/// D3D12 on Windows, whose shader compiler (DXC) rejects what Vulkan's path
/// accepts: the status screen's text shader once ended a non-void function in
/// `discard`, the editor's first renderer build panicked and every viewport
/// stayed black (Pulsar-Native, 2026-11-11), while the Vulkan examples and the
/// headless tests drew.
#[test]
fn the_editor_renderer_builds_and_draws_on_every_backend() {
    let _one = PROJECT.lock().unwrap_or_else(|e| e.into_inner());
    let _project = open_project("# a test project\n");
    let devices = devices_by_backend();
    if devices.is_empty() {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: editor renderer backends");
        return;
    }
    const SIZE: u32 = 128;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    for (backend, device, queue) in devices {
        let scene = Arc::new(parking_lot::RwLock::new(engine_backend::scene::new_scene()));
        let mut renderer =
            engine_backend::services::gpu_renderer::GpuRendererBuilder::new(SIZE, SIZE)
                .scene_db(scene)
                .build();
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("backend test target"),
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
        let view = target.create_view(&Default::default());
        let errors = device.push_error_scope(wgpu::ErrorFilter::Validation);
        for pipeline in [None, Some(DEFERRED.to_string())] {
            if let Some(mailbox) = renderer.editor_mailbox() {
                mailbox.set_render_pipeline(pipeline.clone());
            }
            assert!(
                renderer.prepare_for_render(&device, &queue, SIZE, SIZE, format),
                "{backend:?}: the renderer builds with {pipeline:?}"
            );
            assert!(renderer.is_initialized(), "{backend:?}: {pipeline:?}");
            renderer.render_frame_to_surface(&device, &queue, &view, SIZE, SIZE, format);
        }
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        assert!(
            pollster::block_on(errors.pop()).is_none(),
            "{backend:?}: the GPU rejected what the renderer built"
        );
    }
}

/// The shipped Deferred is the readable form: the columns its passes share,
/// each node's ports bound to them, laid out in sections. Making and reading it
/// needs no device; it is the pipeline without errors, it builds what the
/// preset's own asset builds (one build key, so the engine does not rebuild a
/// renderer for the swap), and the render graph editor loads it.
#[test]
fn the_shipped_deferred_is_wired_and_loads() {
    let _one = PROJECT.lock().unwrap_or_else(|e| e.into_inner());
    let project = open_project("# a test project\n");
    let registry = pipelines::graph_node_registry();

    let text = engine_fs::virtual_fs::read_to_string(&project.path().join(DEFERRED))
        .expect("the plugin serves the file");
    let wired = helio_graph_asset::GraphAsset::from_json(&text).unwrap();
    assert!(!wired.columns.is_empty(), "the file records its columns");
    assert!(!wired.sections.is_empty(), "laid out in sections");
    let bound: usize = wired
        .nodes
        .iter()
        .chain(wired.sections.iter().flat_map(|s| s.nodes.iter()))
        .map(|node| node.inputs.len() + node.outputs.len())
        .sum();
    assert!(bound > 50, "every pass bound to its columns: {bound}");
    for kind in node_kinds(&text) {
        assert_ne!(kind, "helio.pass.unlit", "a lighting model is installed");
    }
    assert!(
        node_kinds(&text)
            .iter()
            .any(|kind| kind == "helio.pass.voxel_capture"),
        "the voxel terrain's capture pass ships"
    );

    let validation = helio_graph_asset::validate(&wired, &registry);
    let errors: Vec<String> = validation.errors().map(|e| e.to_string()).collect();
    assert!(errors.is_empty(), "{errors:#?}");
    for warning in validation
        .diagnostics
        .iter()
        .filter(|d| d.severity == helio_graph_asset::Severity::Warning)
    {
        eprintln!("DEFERRED_WARNING {warning}");
    }

    // The preset's own asset builds the same pipeline.
    let preset = helio_presets::graphs::graph_asset(Preset::Deferred, &registry);
    assert_eq!(
        helio_graph_asset::validate(&preset, &registry).build_key(&registry),
        validation.build_key(&registry),
        "the file and the preset build the same passes"
    );

    // The render graph editor loads it and would build what it saves.
    let reloaded = render_bps_plugin::document::parse(&text, &registry)
        .expect("the editor loads it")
        .asset;
    assert!(!helio_graph_asset::validate(&reloaded, &registry).has_errors());
}

/// A project makes its own pipeline from a shipped one: the shipped file is
/// read-only, the render graph editor saves a copy into the project, the copy
/// is edited (the lens flare switched off), selected for a level, and the
/// engine builds the edited graph: the shipped passes without the flare.
#[test]
fn a_copy_of_the_shipped_deferred_is_the_projects_own_pipeline() {
    let _one = PROJECT.lock().unwrap_or_else(|e| e.into_inner());
    let project = open_project("# a test project\n");
    let Some((device, queue)) = device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: a copy of the shipped pipeline");
        return;
    };
    let registry = pipelines::graph_node_registry();
    let shipped = project.path().join(DEFERRED);
    let text = engine_fs::virtual_fs::read_to_string(&shipped).unwrap();

    // The plugin's file cannot be written.
    let refused = engine_fs::virtual_fs::write_file_atomically(&shipped, b"{}").unwrap_err();
    assert!(engine_fs::virtual_fs::is_read_only(&refused), "{refused:#}");
    assert_eq!(
        engine_fs::virtual_fs::mount_of(&shipped).as_deref(),
        Some("plugins/Default Pipelines")
    );

    // Opened in the editor and saved as a copy.
    let mut document = render_bps_plugin::document::parse(&text, &registry)
        .unwrap()
        .asset;
    let copy = render_bps_plugin::document::save_copy_to_project(&shipped, &mut document)
        .expect("the copy is written");
    assert_eq!(
        copy,
        project.path().join("render_graphs/Deferred.rendergraph")
    );
    assert_eq!(
        engine_fs::virtual_fs::mount_of(&copy),
        None,
        "the project's own"
    );
    // A second copy gets a name of its own.
    let second =
        render_bps_plugin::document::save_copy_to_project(&shipped, &mut document).unwrap();
    assert_eq!(
        second,
        project.path().join("render_graphs/Deferred2.rendergraph")
    );
    std::fs::remove_file(&second).unwrap();

    // Edited: the lens flare off.
    let mut asset =
        helio_graph_asset::GraphAsset::from_json(&std::fs::read_to_string(&copy).unwrap()).unwrap();
    let flare = asset
        .nodes
        .iter_mut()
        .chain(asset.sections.iter_mut().flat_map(|s| s.nodes.iter_mut()))
        .find(|node| node.kind == "helio.pass.lens_flare")
        .expect("the shipped deferred has the lens flare");
    flare
        .params
        .insert("enabled".into(), serde_json::Value::Bool(false));
    engine_fs::virtual_fs::write_file_atomically(&copy, asset.to_json().as_bytes()).unwrap();

    // Registered (the engine's watcher does this on the save; here directly),
    // and offered beside the shipped ones.
    let report = pipelines::refresh_project_pipelines(project.path());
    let id = "render_graphs/Deferred.rendergraph";
    assert!(report.registered.iter().any(|r| r == id), "{report:?}");
    assert!(pipelines::list_pipelines().iter().any(|p| p.id == id));

    // A level that picks it runs the edited graph.
    assert!(matches!(
        pipelines::pipeline_state(Some(id)),
        pipelines::PipelineState::Assigned { .. }
    ));
    let edited = passes(
        pipelines::create_pipeline(Some(id)).expect("registered"),
        &device,
        &queue,
    );
    let original = passes(
        pipelines::create_pipeline(Some(DEFERRED)).expect("registered"),
        &device,
        &queue,
    );
    assert!(original.iter().any(|p| p == "LensFlare"), "{original:?}");
    let without_flare: Vec<String> = original.into_iter().filter(|p| p != "LensFlare").collect();
    assert_eq!(edited, without_flare);
}

/// Reads `texture` (RGBA8, `size` square) back.
fn read_rgba(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    size: u32,
) -> Vec<u8> {
    let row = (size * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("opaque output readback"),
        size: u64::from(row * size),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(size),
            },
        },
        wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let mapped = readback.slice(..).get_mapped_range().unwrap();
    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        let start = (y * row) as usize;
        pixels.extend_from_slice(&mapped[start..start + (size * 4) as usize]);
    }
    pixels
}

/// The frame's output is opaque (`helio_frame_api::color`: the chain's alpha
/// is the scene's coverage, and nothing clears to a transparent background
/// here). Every shipped pipeline, run by the engine's renderer, with temporal
/// resolve (the water plugin asks every graph for the reactive mask, so TSR
/// keeps transparency coverage) and without, draws frames whose every pixel
/// is opaque. The editor composites its viewport by alpha: TSR once put its
/// coverage in its output's alpha, every voxel scene's frame came out
/// transparent, and the viewport showed the UI behind it.
#[test]
fn every_shipped_pipeline_draws_an_opaque_frame() {
    use engine_backend::subsystems::render::{
        DeviceOwner, FrameProjection, FrameView, SceneRenderer, SceneRendererOptions,
    };
    let _one = PROJECT.lock().unwrap_or_else(|e| e.into_inner());
    let _project = open_project(
        "# a test project
",
    );
    let Some((device, queue)) = device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: opaque output of the shipped pipelines");
        return;
    };
    const SIZE: u32 = 96;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let shipped: Vec<String> = pipelines::list_pipelines()
        .into_iter()
        .map(|info| info.id)
        .filter(|id| id.starts_with("plugins/Default Pipelines/default/"))
        .collect();
    // Deferred, DeferredFxaa and Forward, and any pipeline a model brings.
    assert!(shipped.len() >= 3, "{shipped:?}");
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("opaque output target"),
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
    let eye = glam::Vec3::new(0.0, 2.0, 5.0);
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
            far: 100.0,
        },
        crop: None,
    };
    // The project's TSR setting, as the editor's Project Settings write it.
    let rendering = {
        use engine_state::settings::{global_config, NS_PROJECT};
        global_config()
            .owner_handle(NS_PROJECT, "rendering")
            .or_else(|| {
                engine_state::register_default_settings();
                global_config().owner_handle(NS_PROJECT, "rendering")
            })
            .expect("the project's rendering settings are registered")
    };
    for id in &shipped {
        for tsr in [None, Some(helio::TsrQuality::Quality)] {
            rendering
                .set("tsr_quality", if tsr.is_some() { "quality" } else { "off" })
                .expect("tsr_quality is a project setting");
            let scene = Arc::new(parking_lot::RwLock::new(engine_backend::scene::new_scene()));
            let mut renderer = SceneRenderer::new(
                Arc::clone(&device),
                Arc::clone(&queue),
                &scene,
                SIZE,
                SIZE,
                format,
                SceneRendererOptions {
                    pipeline: Some(id.clone()),
                    ..SceneRendererOptions::game(DeviceOwner::Renderer, false)
                },
            );
            for _ in 0..6 {
                renderer.step_scene(&mut scene.write());
                let frame = renderer.prepare_frame(&camera, [SIZE, SIZE]);
                renderer.render(frame, &view).expect("render");
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            }
            assert!(
                renderer.renderer.pipeline_status().is_ready(),
                "{id} (TSR {tsr:?}): {:?}",
                renderer.renderer.pipeline_status()
            );
            if let Some(quality) = tsr {
                assert!(
                    (renderer.renderer.render_scale() - quality.render_scale()).abs() < 1.0e-6,
                    "{id}: the frame resolves with TSR"
                );
            }
            let pixels = read_rgba(&device, &queue, &texture, SIZE);
            let not_opaque = pixels.chunks_exact(4).filter(|p| p[3] != 255).count();
            assert_eq!(
                not_opaque,
                0,
                "{id} (TSR {tsr:?}): {not_opaque} of {} pixels are not opaque",
                SIZE * SIZE
            );
        }
    }
}

#[test]
fn listers_that_meet_the_folder_being_made_wait_for_all_its_files() {
    let _one = PROJECT.lock().unwrap_or_else(|e| e.into_inner());
    // A plugin set no earlier test used, so the folder is made again, and made
    // while several threads list the project at once (the file tree, the file
    // index and the engine's registration do).
    let project = open_project("[plugins]\n\"pulsar.fog\" = false\n");
    let root = project.path().to_path_buf();
    let counts: Vec<usize> = (0..6)
        .map(|_| {
            let root = root.clone();
            std::thread::spawn(move || {
                engine_fs::virtual_fs::find_by_extension(&root, "rendergraph")
                    .into_iter()
                    .filter(|path| path.to_string_lossy().contains("Default Pipelines"))
                    .count()
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect();
    assert!(counts[0] >= 3, "{counts:?}");
    assert!(
        counts.iter().all(|count| *count == counts[0]),
        "a listing met the folder half made: {counts:?}"
    );
    // The project's registration read the whole folder too.
    assert!(matches!(
        pipelines::pipeline_state(Some(DEFERRED)),
        pipelines::PipelineState::Assigned { .. }
    ));
}

/// A debug view's id selects it in every pass of a graph, so two views that
/// share one both switch on: across the shipped pipelines, with the traced
/// impostor shadows in, no id names two views.
#[test]
fn every_debug_view_id_is_one_view() {
    use engine_backend::subsystems::render::{
        DeviceOwner, FrameProjection, FrameView, SceneRenderer, SceneRendererOptions,
    };
    use engine_state::settings::{global_config, NS_PROJECT};
    let _one = PROJECT.lock().unwrap_or_else(|e| e.into_inner());
    let _project = open_project("# a test project\n");
    let Some((device, queue)) = device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: debug view ids");
        return;
    };
    const SIZE: u32 = 64;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let impostors = global_config()
        .owner_handle(NS_PROJECT, "impostors")
        .or_else(|| {
            engine_state::register_default_settings();
            global_config().owner_handle(NS_PROJECT, "impostors")
        })
        .expect("the impostor settings are registered");
    impostors.set("traced_shadows", true).unwrap();
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("debug view target"),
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
    let view = texture.create_view(&Default::default());
    let eye = glam::Vec3::new(0.0, 2.0, 5.0);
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
            far: 100.0,
        },
        crop: None,
    };
    let mut named = std::collections::BTreeMap::<u32, (String, String)>::new();
    let mut clashes = Vec::new();
    for info in pipelines::list_pipelines()
        .into_iter()
        .filter(|info| info.id.starts_with("plugins/Default Pipelines/default/"))
    {
        let scene = Arc::new(parking_lot::RwLock::new(engine_backend::scene::new_scene()));
        let mut renderer = SceneRenderer::new(
            Arc::clone(&device),
            Arc::clone(&queue),
            &scene,
            SIZE,
            SIZE,
            format,
            SceneRendererOptions {
                pipeline: Some(info.id.clone()),
                ..SceneRendererOptions::game(DeviceOwner::Renderer, false)
            },
        );
        for _ in 0..3 {
            renderer.step_scene(&mut scene.write());
            let frame = renderer.prepare_frame(&camera, [SIZE, SIZE]);
            renderer.render(frame, &view).expect("render");
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        }
        for found in renderer.renderer.available_debug_views() {
            let (name, pipeline) = named
                .entry(found.debug_mode)
                .or_insert_with(|| (found.name.to_owned(), info.id.clone()));
            if name != found.name {
                clashes.push(format!(
                    "{}: `{name}` ({pipeline}) and `{}` ({})",
                    found.debug_mode, found.name, info.id
                ));
            }
        }
    }
    impostors.set("traced_shadows", false).unwrap();
    for (mode, (name, _)) in &named {
        eprintln!("debug view {mode:3}: {name}");
    }
    assert!(
        clashes.is_empty(),
        "ids that name two views:\n{}",
        clashes.join("\n")
    );
    for mode in (72..=75).chain(140..=157) {
        assert!(
            named.contains_key(&mode),
            "mesh impostor view {mode} is missing"
        );
    }
}
