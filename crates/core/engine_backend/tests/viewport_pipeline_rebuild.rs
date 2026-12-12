//! A viewport that has gone idle must apply a project setting without input.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use engine_backend::services::gpu_renderer::GpuRendererBuilder;
use engine_backend::services::render_runtimes::{
    self, FrameKind, OffscreenTarget, Presence, RuntimeDescription, RuntimeState, UpdateMode,
};
use engine_backend::subsystems::render::helio_renderer::pipelines;
use helio::{IntoGraph, PassBuildContext, PipelineFailure};
use helio_core::{PassContext, RenderGraph, RenderPass};

struct RecordConfiguration {
    samples: u32,
    rendered: Arc<AtomicU32>,
}

impl RenderPass for RecordConfiguration {
    fn name(&self) -> &'static str {
        "RecordConfiguration"
    }

    fn execute(&mut self, _: &mut PassContext<'_>) -> helio_core::Result<()> {
        self.rendered.store(self.samples, Ordering::Release);
        Ok(())
    }
}

type BuildGate = Arc<Mutex<Option<(u32, mpsc::Receiver<()>)>>>;

struct Pipeline {
    started: mpsc::Sender<u32>,
    blocked: BuildGate,
    rendered: Arc<AtomicU32>,
}

impl IntoGraph for Pipeline {
    fn into_graph(
        self: Box<Self>,
        ctx: PassBuildContext<'_>,
    ) -> Result<RenderGraph, PipelineFailure> {
        let samples = ctx.config.motion_blur.max_samples;
        let _ = self.started.send(samples);
        let gate = self
            .blocked
            .lock()
            .unwrap()
            .take_if(|(gated_samples, _)| *gated_samples == samples);
        if let Some((_, release)) = gate {
            let _ = release.recv_timeout(Duration::from_secs(30));
        }
        if samples == 6 {
            return Err(PipelineFailure::new("deliberate build failure"));
        }
        let mut graph = RenderGraph::new_with_external_device(ctx.device, ctx.queue);
        graph.add_pass(Box::new(RecordConfiguration {
            samples,
            rendered: self.rendered,
        }));
        graph.lock(ctx.config.width, ctx.config.height);
        Ok(graph)
    }
}

fn wait_for(target: &OffscreenTarget, message: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !done() {
        assert!(Instant::now() < deadline, "{message}");
        target.take_image();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// This integration test owns the process's scheduler. Join it before the
/// graphics driver is unloaded at process exit, including on a failed assertion.
struct RuntimeShutdown;

impl Drop for RuntimeShutdown {
    fn drop(&mut self) {
        render_runtimes::global().shutdown();
    }
}

#[test]
fn a_graph_setting_reaches_an_idle_viewport_without_input() {
    let Some(target) = OffscreenTarget::new(128, 128) else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: viewport pipeline rebuild");
        return;
    };
    let _shutdown = RuntimeShutdown;
    let target = Arc::new(target);
    let config = engine_state::settings::global_config();
    pulsar_settings::project::rendering::register(config);
    pulsar_settings::editor::viewport::register(config);
    let viewport = config.owner_handle("editor", "viewport").unwrap();
    let rendering = config.owner_handle("project", "rendering").unwrap();

    let id = "tests/viewport_pipeline_rebuild.rendergraph";
    let rendered = Arc::new(AtomicU32::new(u32::MAX));
    let (started, builds) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let blocked = Arc::new(Mutex::new(Some((0, blocked))));
    pipelines::register_project_pipeline(id, "Rebuild test", "", {
        let rendered = Arc::clone(&rendered);
        let blocked = Arc::clone(&blocked);
        Arc::new(move || {
            Box::new(Pipeline {
                started: started.clone(),
                blocked: Arc::clone(&blocked),
                rendered: Arc::clone(&rendered),
            })
        })
    });

    let renderer = GpuRendererBuilder::new(128, 128).build();
    renderer
        .editor_mailbox()
        .unwrap()
        .set_render_pipeline(Some(id.into()));
    let runtime = render_runtimes::global().create(
        RuntimeDescription {
            label: "Viewport pipeline rebuild test".into(),
            origin: pulsar_plugins::engine_origin!(),
            scene_label: "Empty viewport".into(),
            priority: 0,
            mode: UpdateMode::WhenVisible,
        },
        Arc::new(Mutex::new(renderer)),
    );
    runtime.set_output(target.clone());

    let rendered_samples = || rendered.load(Ordering::Acquire);
    let idle = || {
        runtime
            .renderer()
            .try_lock()
            .is_ok_and(|r| r.frame_kind() == FrameKind::Idle)
    };
    wait_for(
        &target,
        "the initial graph renders and becomes idle",
        || rendered_samples() == 16 && idle(),
    );
    assert_eq!(builds.try_recv().unwrap(), 16);

    runtime.set_presence(Presence {
        focused: false,
        minimized: false,
    });
    rendering.set("motion_blur_quality", "off").unwrap();
    wait_for(&target, "the first setting change starts a build", || {
        builds.try_recv() == Ok(0)
    });

    rendering.set("motion_blur_quality", "medium").unwrap();
    wait_for(
        &target,
        "the newer configuration replaces the stalled one",
        || rendered_samples() == 10 && idle(),
    );
    release.send(()).unwrap();
    assert_eq!(builds.try_recv().unwrap(), 10);

    viewport.set("unfocused_fps", 0.0).unwrap();
    let asleep = || {
        editor_task_queue::global()
            .snapshots()
            .into_iter()
            .any(|task| task.title == "Helio runtime: Viewport pipeline rebuild test" && task.idle)
    };
    wait_for(
        &target,
        "the scheduler honors disabled unfocused pacing",
        asleep,
    );
    assert_eq!(rendered_samples(), 10, "the abandoned build never rendered");

    let (release, unblock) = mpsc::channel();
    *blocked.lock().unwrap() = Some((32, unblock));
    let before = runtime.frames();
    rendering.set("motion_blur_quality", "ultra").unwrap();
    wait_for(
        &target,
        "the sleeping viewport starts its pipeline build",
        || builds.try_recv() == Ok(32),
    );
    wait_for(
        &target,
        "the viewport returns to sleep during compilation",
        || runtime.frames() > before && asleep(),
    );
    assert_eq!(runtime.frames(), before + 1);
    assert_eq!(rendered_samples(), 10, "the new graph is still compiling");

    release.send(()).unwrap();
    wait_for(
        &target,
        "the completed graph renders and the viewport sleeps again",
        || rendered_samples() == 32 && runtime.frames() == before + 2 && asleep(),
    );
    assert_eq!(runtime.state(), RuntimeState::Running);

    let finding_key = format!("pipeline:{id}");
    let has_pipeline_error = || {
        pulsar_findings::snapshot()
            .values()
            .flat_map(|findings| findings.iter())
            .any(|finding| finding.key == finding_key)
    };
    rendering.set("motion_blur_quality", "low").unwrap();
    wait_for(
        &target,
        "a failed build reaches the Problems panel",
        has_pipeline_error,
    );
    rendering.set("motion_blur_quality", "high").unwrap();
    wait_for(
        &target,
        "a successful rebuild clears the reported failure",
        || rendered_samples() == 16 && !has_pipeline_error(),
    );
}
