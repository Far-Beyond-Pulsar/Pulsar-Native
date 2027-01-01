//! Every quality preset of every shipped pipeline, drawn.

use std::collections::BTreeSet;

use engine_backend::subsystems::render::helio_renderer::{pipelines, render_features};
use engine_backend::subsystems::render::EditorCameraState;
use engine_state::settings::{global_config, NS_PROJECT};
use serde_json::json;

use super::regress_target::Target;
use super::screen::{level, stage, Object};
use super::settled_frames::settled_frames;

const SIDE: u32 = 192;

fn set_preset(level: &str) {
    global_config()
        .owner_handle(NS_PROJECT, "rendering")
        .expect("the rendering settings are registered")
        .set("quality_preset", level)
        .unwrap();
}

/// Draws every preset of every shipped pipeline in a project that disables
/// the plugins `disabled`: nothing the GPU rejects, and a picture.
pub fn draw_every_preset(disabled: &[&str]) {
    let Some((device, queue)) = super::pictures::device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: quality presets");
        return;
    };
    let project = tempfile::tempdir().unwrap();
    let mut file = String::from("# a test project\n");
    if !disabled.is_empty() {
        file.push_str("[plugins]\n");
        for id in disabled {
            file.push_str(&format!("\"{id}\" = false\n"));
        }
    }
    std::fs::write(project.path().join("Pulsar.toml"), file).unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    engine_state::register_default_settings();
    pipelines::ensure_project_pipelines();
    let features = render_features::plugin_features();
    for id in disabled {
        assert!(!pulsar_plugins::is_enabled(id), "{id} is disabled");
        let feature = id.strip_prefix("pulsar.").unwrap();
        assert!(
            !features.contains(&format!("helio.{feature}")),
            "{id}'s feature is still in the set"
        );
    }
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
    ]);
    let camera = EditorCameraState {
        position: [0.0, 2.5, 9.0],
        yaw: 0.0,
        pitch: -0.18,
    };

    let mut texture_bytes = BTreeSet::new();
    for name in ["Deferred", "DeferredFxaa", "Forward"] {
        let pipeline = format!("plugins/Default Pipelines/default/{name}.rendergraph");
        for preset in ["low", "medium", "high", "ultra"] {
            let what = format!("{name} at {preset}");
            set_preset(preset);
            let errors = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let mut renderer = stage(&scene, camera);
            renderer
                .editor_mailbox()
                .set_render_pipeline(Some(pipeline.clone()));
            target
                .until(&mut renderer, camera, &what, |renderer| {
                    !renderer.debug_pass_activity().is_empty()
                })
                .unwrap();
            settled_frames(4, |_| target.frames(&mut renderer, camera, 1));

            let passes = renderer.debug_pass_activity();
            let idle: Vec<&str> = passes
                .iter()
                .filter(|(_, ran)| !ran)
                .map(|(pass, _)| pass.as_str())
                .collect();
            let bytes = renderer.graph_texture_bytes().unwrap();
            texture_bytes.insert(bytes);
            let picture = target.pixels();
            let lit = picture
                .chunks_exact(4)
                .filter(|p| p[..3].iter().any(|&c| c > 8))
                .count();
            eprintln!(
                "{what}: {} passes, idle {idle:?}, {bytes} texture bytes, {lit} lit pixels",
                passes.len()
            );
            assert!(
                lit > (SIDE * SIDE / 4) as usize,
                "{what}: only {lit} pixels are lit"
            );
            let refused = pollster::block_on(errors.pop());
            assert!(refused.is_none(), "{what}: {refused:?}");
        }
    }
    assert!(
        texture_bytes.len() > 1,
        "no preset changed what the graph allocates: the presets were not applied"
    );
}
