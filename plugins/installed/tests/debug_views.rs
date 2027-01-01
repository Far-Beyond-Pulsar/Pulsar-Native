//! Every debug view a shipped pipeline offers, drawn where the passes that feed it are on, off or
//! absent, and across a resize while it is on: nothing the GPU rejects, and the lit picture comes
//! back.

#![expect(clippy::disallowed_methods)]

use std::collections::BTreeSet;

use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::EditorCameraState;
use engine_state::settings::{global_config, NS_PROJECT};
use serde_json::json;

use installed_plugins as _;

mod common;

use common::regress_target::Target;
use common::screen::{level, stage, Object};
use common::settled_frames::settled_frames;

const SIDE: u32 = 192;
/// The size the view is taken to while a debug view is on.
const RESIZED: u32 = 128;

fn lit(picture: &[u8]) -> usize {
    picture
        .chunks_exact(4)
        .filter(|p| p[..3].iter().any(|&c| c > 8))
        .count()
}

#[test]
fn debug_views_draw_with_their_producers_on_off_or_absent_and_across_a_resize() {
    let Some((device, queue)) = common::pictures::device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: debug views");
        return;
    };
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), "# a test project\n").unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    engine_state::register_default_settings();
    pipelines::ensure_project_pipelines();
    let target = Target::new(device.clone(), queue.clone(), SIDE);
    let resized = Target::new(device.clone(), queue, RESIZED);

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

    // Low turns passes off that high runs, and Forward has no G-buffer at all.
    for (name, preset) in [
        ("Deferred", "high"),
        ("Deferred", "low"),
        ("Forward", "high"),
    ] {
        global_config()
            .owner_handle(NS_PROJECT, "rendering")
            .expect("the rendering settings are registered")
            .set("quality_preset", preset)
            .unwrap();
        let what = format!("{name} at {preset}");
        let errors = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut renderer = stage(&scene, camera);
        renderer.editor_mailbox().set_render_pipeline(Some(format!(
            "plugins/Default Pipelines/default/{name}.rendergraph"
        )));
        target
            .until(&mut renderer, camera, &what, |renderer| {
                !renderer.editor_mailbox().viewport_debug_views().is_empty()
                    && lit(&target.pixels()) > (SIDE * SIDE / 4) as usize
            })
            .unwrap();
        let views = renderer.editor_mailbox().viewport_debug_views();
        let modes: BTreeSet<u32> = views.iter().map(|view| view.debug_mode).collect();
        eprintln!(
            "{what}: {:?}",
            views.iter().map(|view| view.name).collect::<Vec<_>>()
        );
        assert_eq!(views.len(), modes.len(), "{what}: a view is listed twice");

        for mode in modes {
            renderer.editor_mailbox().set_viewport_debug_mode(mode);
            for (size, frames_into) in [(SIDE, &target), (RESIZED, &resized), (SIDE, &target)] {
                settled_frames(3, |_| frames_into.frames(&mut renderer, camera, 1));
                assert_eq!(frames_into.pixels().len(), (size * size * 4) as usize);
            }
        }

        renderer.editor_mailbox().set_viewport_debug_mode(0);
        settled_frames(3, |_| target.frames(&mut renderer, camera, 1));
        let seen = lit(&target.pixels());
        assert!(
            seen > (SIDE * SIDE / 4) as usize,
            "{what}: {seen} pixels lit after the debug views"
        );
        let refused = pollster::block_on(errors.pop());
        assert!(refused.is_none(), "{what}: {refused:?}");
    }
}
