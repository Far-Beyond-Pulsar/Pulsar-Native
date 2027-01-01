//! The gate before an editor is linked: every pipeline of every shipped graph
//! (Deferred, DeferredFxaa and Forward) is created on this machine's device, the
//! way the editor's viewport creates it, and nothing is refused.
//!
//! The variants a device or a project setting picks are built too: without
//! hardware ray queries, where lights, shadows and GI compile other shaders, and
//! with the temporal upscaler.
//!
//! What reading and validating the WGSL alone does not find, this does: text a
//! pass forgets to supply (`//!use`), a bind group layout that differs from
//! the shader's, and what the platform's own shader compiler refuses (on
//! Windows that is Direct3D 12's, which the editor runs on). Layouts with more
//! buffers than a Mac binds are refused on every machine.
//!
//! Two scenes, no level file of a project: an empty one, which builds the
//! graph, and one holding an object with every registered component class at
//! its defaults beside a cube, for the pipelines that are only compiled when
//! their content arrives (`helio_core::compile`). A class whose content needs a
//! file (a voxel volume, a set of mesh instances) stays without it here and is
//! covered by its own tests.
//!
//! Once all is built, the camera goes around the scene and no frame may make
//! another pipeline.
//!
//! `cargo test -p installed_plugins --test pipelines_on_device`. A device takes
//! the first error of a build only: fix it and run again.
//!
//! With `PULSAR_NOOP_DEVICE=1` the device is wgpu's do-nothing backend, for a
//! machine without a graphics card: every module is parsed and validated and
//! every pipeline checked against its layouts, but no platform compiler runs
//! and no shader is translated.

#![expect(clippy::disallowed_methods)]

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use engine_backend::scene::{RuntimeLevel, SharedScene};
use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::{
    DeviceOwner, FrameProjection, FrameView, SceneRenderer, SceneRendererOptions,
};
use helio::PipelineStatus;
use serde_json::{json, Value};

// Every installed plugin is linked, as the editor links them.
use installed_plugins as _;

const SHIPPED: &str = "plugins/Default Pipelines/default/";
/// Each shipped file has its cases below, but for Sprites2D: that one runs a
/// `.level2d`, and the levels here are 3D ones, which leave it nothing to draw.
const FILES: [&str; 4] = ["Deferred", "DeferredFxaa", "Forward", "Sprites2D"];
const SIZE: u32 = 256;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// Every pipeline of the graph from cold, on a machine that also builds.
const PATIENCE: Duration = Duration::from_secs(270);

/// Frames drawn after that, once around the scene.
const STEADY_FRAMES: usize = 48;
/// Frames in a row with nothing compiling and nothing asked for before a scene
/// counts as built. What a readback reveals comes a few frames late (draw
/// segments; the water's plane, which builds the reflection's view and that
/// view's pipelines), so one quiet frame can be followed by more to build.
const SETTLED_FRAMES: usize = 16;

/// The errors the engine logs: a bundle compiled off the frame that is refused
/// is logged by its job and drawn without.
#[derive(Clone, Default)]
struct Errors(Arc<Mutex<Vec<u8>>>);

impl Write for Errors {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Errors {
    fn take(&self) -> String {
        String::from_utf8_lossy(&std::mem::take(&mut *self.0.lock().unwrap())).into_owned()
    }
}

/// The backend the editor runs on, `ray_queries` off for the tier a machine
/// without them runs. It has a Mac's limits of a shader stage: a layout too
/// large for it is refused here on every PC.
fn device(ray_queries: bool) -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>)> {
    let mut descriptor = helio_core::wgpu_instance_descriptor();
    if cfg!(windows) {
        descriptor.backends = wgpu::Backends::DX12;
    }
    if std::env::var_os("PULSAR_NOOP_DEVICE").is_some() {
        descriptor.backends = wgpu::Backends::NOOP;
        descriptor.backend_options.noop = wgpu::NoopBackendOptions::enabled();
        // It reports no limits at all, where wgpu needs real ones: those of a
        // desktop graphics card.
        descriptor.backend_options.noop.limits = Some(wgpu::Limits {
            max_bind_groups: 8,
            max_buffer_size: 1 << 31,
            max_storage_buffer_binding_size: 1 << 31,
            max_uniform_buffer_binding_size: 1 << 16,
            max_texture_dimension_1d: 16384,
            max_texture_dimension_2d: 16384,
            max_texture_dimension_3d: 2048,
            max_texture_array_layers: 2048,
            ..wgpu::Limits::unlimited()
        });
    }
    let instance = wgpu::Instance::new(descriptor);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .ok()?;
    println!("on {:?}", adapter.get_info());
    let mut features = adapter.features();
    if !ray_queries {
        features.remove(wgpu::Features::EXPERIMENTAL_RAY_QUERY);
    }
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: helio::required_wgpu_features(features),
        required_limits: helio::with_metal_stage_limits(helio::required_wgpu_limits(
            adapter.limits(),
        )),
        experimental_features: helio::required_experimental_features(features),
        ..Default::default()
    }))
    .expect("the adapter gives the device the editor asks for");
    Some((Arc::new(device), Arc::new(queue)))
}

fn load(project: &Path, name: &str, objects: &[(String, Value)]) -> SharedScene {
    let mut components = serde_json::Map::new();
    let listed: Vec<Value> = objects
        .iter()
        .map(|(class, data)| {
            components.insert(
                class.clone(),
                json!([{ "index": 0, "class_name": class, "enabled": true, "data": data }]),
            );
            json!({
                "id": class, "name": class, "object_type": "Empty",
                "transform": { "position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
                "parent": null, "visible": true, "locked": false, "props": {}
            })
        })
        .collect();
    let level =
        json!({ "version": "2.1", "objects": listed, "components": components, "metadata": {} });
    let path = project.join(name);
    std::fs::write(&path, level.to_string()).unwrap();
    RuntimeLevel::load(&path).expect("the level loads").scene()
}

/// An object of every registered class that has defaults.
fn every_class() -> Vec<(String, Value)> {
    let mut scratch = engine_backend::scene::new_scene();
    let mut objects = Vec::new();
    for class in pulsar_world_registry::registered_world_component_classes() {
        let data = match class {
            "StaticMeshComponent" => json!({ "mesh_asset": "meshes/cube.fbx" }),
            _ => json!({}),
        };
        let entity = scratch.world.spawn();
        match pulsar_world_registry::hydrate_world_component_for_class(
            class,
            &mut scratch.world,
            entity,
            &data,
        ) {
            Ok(_) => objects.push((class.to_string(), data)),
            Err(reason) => println!("left out: {class} has no defaults ({reason})"),
        }
    }
    objects
}

/// Draws `scene` until a frame starts and ends with every pipeline it asks for
/// built, then once around it, and says what was refused on the way.
fn refused(
    pipeline: &str,
    scene: &SharedScene,
    device: &Arc<wgpu::Device>,
    queue: &Arc<wgpu::Queue>,
    errors: &Errors,
) -> Vec<String> {
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("pipelines on device target"),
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
    let view = target.create_view(&Default::default());
    let eye = glam::Vec3::new(0.0, 2.0, 6.0);
    let camera = |eye: glam::Vec3| FrameView {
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
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut renderer = SceneRenderer::new(
        Arc::clone(device),
        Arc::clone(queue),
        scene,
        SIZE,
        SIZE,
        FORMAT,
        SceneRendererOptions {
            pipeline: Some(pipeline.into()),
            ..SceneRendererOptions::game(DeviceOwner::Renderer, false)
        },
    );
    let started = Instant::now();
    let mut found = Vec::new();
    let mut settled = 0;
    loop {
        let quiet = renderer.renderer.pipeline_status().is_ready()
            && !renderer.renderer.pipeline_change_pending()
            && helio_core::compile::in_flight() == 0;
        let asked = helio_core::compile::started();
        renderer.step_scene(&mut scene.write());
        let frame = renderer.prepare_frame(&camera(eye), [SIZE, SIZE]);
        if let Err(error) = renderer.render(frame, &view) {
            found.push(format!("a frame failed: {error}"));
            break;
        }
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        if let PipelineStatus::Invalid {
            id,
            reason,
            details,
        } = renderer.renderer.pipeline_status()
        {
            found.push(format!("`{id}`: {reason}\n{}", details.join("\n")));
            break;
        }
        settled = if quiet && helio_core::compile::started() == asked {
            settled + 1
        } else {
            0
        };
        if settled == SETTLED_FRAMES {
            break;
        }
        if started.elapsed() > PATIENCE {
            found.push(format!(
                "not built after {PATIENCE:?}: {:?}, {} compiles running",
                renderer.renderer.pipeline_status(),
                helio_core::compile::in_flight()
            ));
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if found.is_empty() {
        // From here the camera moves about a scene that was drawn whole: a
        // pipeline made now is one a player would have seen the game stop for.
        let asked = helio_core::compile::started();
        helio_core::shader::take_build_cost();
        for frame in 0..STEADY_FRAMES {
            let turn = std::f32::consts::TAU * frame as f32 / STEADY_FRAMES as f32;
            let eye = glam::Quat::from_rotation_y(turn) * eye;
            renderer.step_scene(&mut scene.write());
            let frame = renderer.prepare_frame(&camera(eye), [SIZE, SIZE]);
            if let Err(error) = renderer.render(frame, &view) {
                found.push(format!("a steady frame failed: {error}"));
                break;
            }
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        }
        let late = helio_core::shader::take_build_cost();
        let asked = helio_core::compile::started() - asked;
        if late.pipelines > 0 || asked > 0 {
            found.push(format!(
                "after everything was built, steady frames made {} pipelines in the frame \
                 ({:?}) and asked for {asked} more",
                late.pipelines, late.pipeline_time
            ));
        }
    }
    println!(
        "{} compiles started, {:.1} s",
        helio_core::compile::started(),
        started.elapsed().as_secs_f32()
    );
    drop(renderer);
    if let Some(error) = pollster::block_on(scope.pop()) {
        found.push(format!("a frame was refused: {error}"));
    }
    let logged = errors.take();
    if logged.contains("helio") {
        found.push(logged);
    }
    found
}

/// The errors logged by any case: the subscriber is the process's, set once.
fn errors() -> Errors {
    static ERRORS: OnceLock<Errors> = OnceLock::new();
    ERRORS
        .get_or_init(|| {
            let errors = Errors::default();
            let sink = errors.clone();
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::ERROR)
                .with_ansi(false)
                .with_writer(move || sink.clone())
                .init();
            errors
        })
        .clone()
}

/// The project, its settings and the log are the process's: one case at a time.
static PROCESS: Mutex<()> = Mutex::new(());

fn open_project() -> tempfile::TempDir {
    engine_state::EngineContext::new().set_global();
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), "# a test project\n").unwrap();
    std::fs::create_dir_all(project.path().join("meshes")).unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/meshes/primitives/SM_Cube.fbx"),
        project.path().join("meshes/cube.fbx"),
    )
    .unwrap();
    engine_state::set_project_path(project.path().display().to_string());
    project
}

/// The project's TSR setting, as the editor's Project Settings write it.
fn set_tsr(quality: &str) {
    use engine_state::settings::{global_config, NS_PROJECT};
    global_config()
        .owner_handle(NS_PROJECT, "rendering")
        .or_else(|| {
            engine_state::register_default_settings();
            global_config().owner_handle(NS_PROJECT, "rendering")
        })
        .expect("the project's rendering settings are registered")
        .set("tsr_quality", quality)
        .expect("tsr_quality is a project setting");
}

/// Builds every pipeline of the shipped `file` for an empty level and for one
/// with an object of every class.
fn accepted(file: &str, ray_queries: bool, tsr: &str) {
    let _one = PROCESS.lock().unwrap_or_else(|e| e.into_inner());
    let errors = errors();
    let project = open_project();
    set_tsr(tsr);
    errors.take();
    let Some((device, queue)) = device(ray_queries) else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: the shipped pipelines on the device");
        return;
    };
    let pipeline = format!("{SHIPPED}{file}.rendergraph");
    for (name, objects) in [
        ("empty.level", Vec::new()),
        ("every_class.level", every_class()),
    ] {
        let scene = load(project.path(), name, &objects);
        println!("{file}, {name}: {} objects", objects.len());
        let found = refused(&pipeline, &scene, &device, &queue, &errors);
        assert!(
            found.is_empty(),
            "{file} (ray queries {ray_queries}, tsr {tsr}), {name}: the device refused\n{}",
            found.join("\n\n")
        );
    }
}

/// A new shipped file needs its cases here.
#[test]
fn every_shipped_pipeline_file_has_a_case() {
    let _one = PROCESS.lock().unwrap_or_else(|e| e.into_inner());
    let _project = open_project();
    pipelines::ensure_project_pipelines();
    let mut shipped: Vec<String> = pipelines::list_pipelines()
        .into_iter()
        .filter_map(|info| {
            Some(
                info.id
                    .strip_prefix(SHIPPED)?
                    .strip_suffix(".rendergraph")?
                    .to_string(),
            )
        })
        .collect();
    shipped.sort();
    assert_eq!(shipped, FILES);
}

#[test]
fn every_pipeline_of_the_shipped_graph_is_accepted_by_the_device() {
    accepted("Deferred", true, "off");
}

#[test]
fn deferred_without_ray_queries_is_accepted() {
    accepted("Deferred", false, "off");
}

#[test]
fn deferred_with_the_temporal_upscaler_is_accepted() {
    accepted("Deferred", true, "quality");
}

#[test]
fn deferred_fxaa_is_accepted() {
    accepted("DeferredFxaa", true, "off");
}

#[test]
fn forward_is_accepted() {
    accepted("Forward", true, "off");
}

#[test]
fn forward_without_ray_queries_is_accepted() {
    accepted("Forward", false, "off");
}
