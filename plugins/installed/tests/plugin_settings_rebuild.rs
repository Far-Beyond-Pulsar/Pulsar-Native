//! A plugin's setting that the render graph is built from can be changed while frames go on: the
//! graph is built again once, and is then the graph that a renderer opened with that setting has,
//! at the size the window has by then.
//!
//! A process of its own, because it changes the project's settings. Needs a GPU device; without
//! one it skips.

use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_backend::scene::{new_scene, SharedScene};
use engine_backend::subsystems::render::{
    DeviceOwner, FrameProjection, FrameView, PipelineBuildMode, SceneRenderer, SceneRendererOptions,
};
use engine_state::settings::global_config;
use helio::helio_settings::{Applies, Kind, Setting, Value, RENDERER};
use helio::PipelineStatus;
use pulsar_settings::project::rendering;

// Every installed plugin is linked, as the editor links them.
use installed_plugins as _;

const DEFERRED: &str = "plugins/Default Pipelines/default/Deferred.rendergraph";
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const SMALL: [u32; 2] = [96, 64];
const LARGE: [u32; 2] = [160, 128];
const PATIENCE: Duration = Duration::from_secs(270);

struct View {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    scene: SharedScene,
    renderer: SceneRenderer,
}

impl View {
    fn open(gpu: &(Arc<wgpu::Device>, Arc<wgpu::Queue>), size: [u32; 2]) -> Self {
        let (device, queue) = gpu.clone();
        let scene: SharedScene = Arc::new(parking_lot::RwLock::new(new_scene()));
        let renderer = SceneRenderer::new(
            Arc::clone(&device),
            Arc::clone(&queue),
            &scene,
            size[0],
            size[1],
            FORMAT,
            SceneRendererOptions {
                pipeline: Some(DEFERRED.to_owned()),
                // As in the editor's viewport: frames go on while the graph builds.
                pipeline_build: PipelineBuildMode::Background,
                ..SceneRendererOptions::game(DeviceOwner::Renderer, false)
            },
        );
        let mut view = Self {
            device,
            queue,
            scene,
            renderer,
        };
        view.settle(size);
        view
    }

    fn draw(&mut self, size: [u32; 2]) {
        let [width, height] = size;
        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("plugin settings target"),
            size: wgpu::Extent3d {
                width,
                height,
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
        let camera = FrameView {
            coordinate_space: None,
            identity: None,
            blend: Default::default(),
            cuts: 0,
            eye: glam::DVec3::new(0.0, 2.0, 6.0),
            forward: glam::Vec3::NEG_Z,
            up: glam::Vec3::Y,
            aspect: width as f32 / height as f32,
            projection: FrameProjection::Perspective {
                fov_y: std::f32::consts::FRAC_PI_4,
                near: 0.1,
                far: 1000.0,
            },
            crop: None,
        };
        self.renderer.renderer.set_render_size(width, height);
        self.renderer.step_scene(&mut self.scene.write());
        let frame = self.renderer.prepare_frame(&camera, size);
        self.renderer
            .render(frame, &target.create_view(&Default::default()))
            .expect("a frame");
        self.queue.submit([]);
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let status = self.renderer.renderer.pipeline_status();
        assert!(
            !matches!(status, PipelineStatus::Invalid { .. }),
            "{status:?}"
        );
    }

    /// Draws until nothing is being built.
    fn settle(&mut self, size: [u32; 2]) {
        let started = Instant::now();
        let mut quiet = 0;
        while quiet < 3 {
            self.draw(size);
            let renderer = &self.renderer.renderer;
            let building = !renderer.pipeline_status().is_ready()
                || renderer.pipeline_change_pending()
                || helio_core::compile::in_flight() > 0;
            quiet = if building { 0 } else { quiet + 1 };
            assert!(started.elapsed() < PATIENCE, "never built");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// What a graph is told apart by: its passes and the memory of its textures.
    fn graph(&self) -> (Vec<&'static str>, u64) {
        let renderer = &self.renderer.renderer;
        (renderer.graph_members(), renderer.graph_texture_bytes())
    }

    fn revision(&self) -> u64 {
        self.renderer.renderer.graph_revision()
    }
}

/// The settings of the plugins that the graph is built from, each with the first or the last value it
/// can have. Where that is its default, it has the one from the other end.
fn settings(last: bool) -> Vec<(&'static str, &'static Setting, Value)> {
    let mut found = Vec::new();
    for group in rendering::groups() {
        let of_a_plugin = !std::ptr::eq(group, &RENDERER);
        for setting in group.settings.iter().filter(|_| of_a_plugin) {
            if setting.applies == Applies::Rebuild {
                let mut ends = ends(setting);
                if last {
                    ends.reverse();
                }
                let value = ends.into_iter().find(|value| *value != setting.default);
                found.push((group.key, setting, value.expect("it can be changed")));
            }
        }
    }
    found
}

/// The first and the last value `setting` can have.
fn ends(setting: &Setting) -> [Value; 2] {
    match &setting.kind {
        Kind::Toggle => [false, true].map(Value::Bool),
        Kind::Number { min, max, .. } => [*min, *max].map(Value::Number),
        Kind::Integer { min, max } => [*min, *max].map(|n| Value::Number(n as f64)),
        Kind::Choice(options) => {
            [0, options.len() - 1].map(|at| Value::Text(options[at].value.into()))
        }
        Kind::Color => [0.25, 0.75].map(|c| Value::Color([c, c, c, 1.0])),
    }
}

fn set(owner: &str, key: &str, value: &Value) {
    rendering::set(global_config(), owner, key, rendering::config_value(value)).unwrap();
}

#[test]
fn a_plugin_setting_changes_the_graph_while_frames_go_on() {
    engine_state::EngineContext::new().set_global();
    let project = tempfile::tempdir().unwrap();
    engine_state::set_project_path(project.path().display().to_string());
    pulsar_settings::register_all_settings(global_config());

    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: plugin settings and the render graph");
        return;
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: helio::required_wgpu_features(adapter.features()),
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        experimental_features: helio::required_experimental_features(adapter.features()),
        ..Default::default()
    }))
    .unwrap();
    let gpu = (Arc::new(device), Arc::new(queue));
    let mut scope = gpu.0.push_error_scope(wgpu::ErrorFilter::Validation);

    let mut view = View::open(&gpu, SMALL);
    let first = view.graph();
    for last in [false, true] {
        let changed = settings(last);
        assert!(changed.len() > 100, "{}", changed.len());
        let revision = view.revision();
        for (owner, setting, value) in &changed {
            set(owner, setting.key, value);
        }
        // The build starts at one size, and the window has another before it is done.
        view.draw(SMALL);
        assert!(view.renderer.renderer.pipeline_change_pending());
        view.settle(LARGE);
        assert_eq!(view.revision(), revision + 1, "one build for all of them");
        let opened = View::open(&gpu, LARGE).graph();
        assert_eq!(view.graph(), opened, "last: {last}");
        assert_ne!(opened.0, first.0);

        for (owner, setting, _) in &changed {
            set(owner, setting.key, &setting.default);
        }
        view.draw(LARGE);
        view.settle(SMALL);
        assert_eq!(view.graph(), first, "as before, last: {last}");
        let refused = pollster::block_on(scope.pop());
        assert!(refused.is_none(), "last: {last}: {refused:?}");
        scope = gpu.0.push_error_scope(wgpu::ErrorFilter::Validation);
    }
}
