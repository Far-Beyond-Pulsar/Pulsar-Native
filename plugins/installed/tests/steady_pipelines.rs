//! Once a view is warm, drawing it makes no pipeline: not while the camera moves, and not while an
//! object and a light do.

#![expect(clippy::disallowed_methods)]

use std::sync::Mutex;

use engine_backend::scene::script_ref_bridge::entity_with_stable_id;
use engine_backend::scene::Transform;
use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::EditorCameraState;
use serde_json::json;

use installed_plugins as _;

mod common;

use common::regress_target::Target;
use common::screen::{level, stage, Object};
use common::settled_frames::settled_frames;

const SIDE: u32 = 192;

/// The names of the pipelines Helio says it compiles.
static COMPILED: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Compiles;

impl log::Log for Compiles {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.target() == "helio::pipeline"
    }
    fn log(&self, record: &log::Record) {
        let text = record.args().to_string();
        if self.enabled(record.metadata()) && text.starts_with("compiling ") {
            COMPILED.lock().unwrap().push(text);
        }
    }
    fn flush(&self) {}
}

fn compiled() -> Vec<String> {
    COMPILED.lock().unwrap().clone()
}

/// The render and compute pipelines the device holds.
fn held(device: &wgpu::Device) -> (isize, isize) {
    let hal = device.get_internal_counters().hal;
    (hal.render_pipelines.read(), hal.compute_pipelines.read())
}

#[test]
fn drawing_a_warm_view_makes_no_pipeline() {
    log::set_logger(&Compiles).expect("no logger yet");
    log::set_max_level(log::LevelFilter::Info);
    let Some((device, queue)) = common::pictures::device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: steady pipelines");
        return;
    };
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), "# a test project\n").unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    engine_state::register_default_settings();
    pipelines::ensure_project_pipelines();
    let target = Target::new(device.clone(), queue, SIDE);

    let grey = json!({
        "base_color": [0.7, 0.7, 0.7, 1.0], "metallic": 0.0, "roughness": 0.6,
        "emissive_color": [0.0, 0.0, 0.0], "emissive_intensity": 0.0, "alpha": 1.0,
    });
    let sun = json!({
        "general": { "light_type": "Directional" },
        "intensity": { "intensity": 10.0 },
    });
    let scene = level(&[
        Object::block([0.0, -0.5, 0.0], [20.0, 1.0, 20.0], grey.clone()),
        Object::block([0.0, 1.0, 0.0], [2.0, 2.0, 2.0], grey),
        Object::new("LightComponent", [4.0, 8.0, 6.0], sun),
        Object::new(
            "LightComponent",
            [2.0, 3.0, 2.0],
            json!({ "intensity": { "intensity": 200.0 } }),
        ),
    ]);
    let camera = EditorCameraState {
        position: [0.0, 2.5, 9.0],
        yaw: 0.0,
        pitch: -0.18,
    };
    let moved = |frame: u32| {
        let t = frame as f32 / 30.0;
        EditorCameraState {
            position: [f64::from(t.sin()) * 3.0, 2.5, 9.0 - f64::from(t)],
            yaw: t.sin() * 0.5,
            pitch: -0.18,
        }
    };

    let mut renderer = stage(&scene, camera);
    renderer.editor_mailbox().set_viewport_realtime(true);
    target
        .until(&mut renderer, camera, "a warm view", |renderer| {
            !renderer.debug_pass_activity().is_empty()
        })
        .unwrap();
    // The warm up includes a first move: what only a moving view uses builds then.
    for frame in 0..10 {
        target.frames(&mut renderer, moved(frame), 1);
    }
    settled_frames(20, |_| target.frames(&mut renderer, camera, 1));
    let warm = compiled();
    assert!(!warm.is_empty(), "Helio's compiles are not being heard");
    let pipelines_held = held(&device);
    assert!(
        pipelines_held.0 > 0,
        "the device does not count its pipelines"
    );

    for frame in 0..90 {
        let x = (f64::from(frame) / 10.0).sin();
        {
            let world = &mut *scene.scene.world_mut();
            for (name, at) in [
                ("StaticMeshComponent 1", [x, 1.0, 0.0]),
                ("LightComponent 3", [2.0 + x, 3.0, 2.0]),
            ] {
                let entity = entity_with_stable_id(world, name).expect(name);
                world
                    .get_mut::<Transform>(entity)
                    .unwrap()
                    .get_mut()
                    .position = at;
            }
        }
        target.frames(&mut renderer, moved(frame), 1);
    }

    let since = compiled().split_off(warm.len());
    assert!(since.is_empty(), "compiled while drawing: {since:#?}");
    assert_eq!(
        held(&device),
        pipelines_held,
        "pipelines made while drawing"
    );
    eprintln!(
        "{} compiles to warm up, {pipelines_held:?} pipelines held",
        warm.len()
    );
}
