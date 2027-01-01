//! The shipped pipelines on a device with the smallest workgroups and storage bindings WebGPU
//! guarantees, and no more bindings a shader stage than a Mac: a picture, and nothing rejected.

#![expect(clippy::disallowed_methods)]

use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::EditorCameraState;
use serde_json::json;

use installed_plugins as _;

mod common;

use common::regress_target::Target;
use common::screen::{level, stage, Object};
use common::settled_frames::settled_frames;

const SIDE: u32 = 192;

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    let features = helio::required_wgpu_features(helio::usable_adapter_features(&adapter));
    let least = wgpu::Limits::default();
    let limits = wgpu::Limits {
        max_compute_workgroup_storage_size: least.max_compute_workgroup_storage_size,
        max_compute_invocations_per_workgroup: least.max_compute_invocations_per_workgroup,
        max_compute_workgroup_size_x: least.max_compute_workgroup_size_x,
        max_compute_workgroup_size_y: least.max_compute_workgroup_size_y,
        max_compute_workgroup_size_z: least.max_compute_workgroup_size_z,
        max_compute_workgroups_per_dimension: least.max_compute_workgroups_per_dimension,
        max_storage_buffer_binding_size: least.max_storage_buffer_binding_size,
        ..helio::with_metal_stage_limits(helio::required_wgpu_limits(adapter.limits()))
    };
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        required_limits: limits,
        experimental_features: helio::required_experimental_features(features),
        ..Default::default()
    }))
    .ok()
}

#[test]
fn the_shipped_pipelines_draw_within_the_least_workgroup_and_storage_limits() {
    let Some((device, queue)) = device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: device limits");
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

    for name in ["Deferred", "DeferredFxaa", "Forward"] {
        let errors = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut renderer = stage(&scene, camera);
        renderer.editor_mailbox().set_render_pipeline(Some(format!(
            "plugins/Default Pipelines/default/{name}.rendergraph"
        )));
        target
            .until(&mut renderer, camera, name, |renderer| {
                !renderer.debug_pass_activity().is_empty()
            })
            .unwrap();
        settled_frames(6, |_| target.frames(&mut renderer, camera, 1));
        let lit = target
            .pixels()
            .chunks_exact(4)
            .filter(|p| p[..3].iter().any(|&c| c > 8))
            .count();
        let idle: Vec<_> = renderer
            .debug_pass_activity()
            .into_iter()
            .filter(|(_, ran)| !ran)
            .collect();
        eprintln!("{name}: {lit} lit pixels, idle {idle:?}");
        let refused = pollster::block_on(errors.pop());
        assert!(refused.is_none(), "{name}: {refused:?}");
        assert!(
            lit > (SIDE * SIDE / 4) as usize,
            "{name}: only {lit} pixels are lit"
        );
        assert!(idle.is_empty(), "{name}: passes did not run: {idle:?}");
    }
}
