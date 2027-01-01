//! A project without the sky or the fog plugin still has a whole picture: every
//! shipped pipeline, made for the plugins that are left, builds and draws a lit
//! level as it would with the plugin and nothing of it in the level. The sky's
//! and the fog's passes give the frame its background, the light around and the
//! media in front of everything, so a pass that waits for one of them would
//! leave it black.
//!
//! `SCREEN_DUMP_DIR` writes each frame it looks at as a PNG.

#![expect(clippy::disallowed_methods)]

mod common;

use common::screen::{changed, level, mean, screen_of_dry_land, stage, Object, Screen};
use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::EditorCameraState;
use serde_json::json;

// Every installed plugin is linked, as the editor links them.
use installed_plugins as _;

const PRESETS: [&str; 3] = ["Deferred", "DeferredFxaa", "Forward"];

/// Opens a project without the plugins `off`.
fn project_without(off: &[&str]) -> tempfile::TempDir {
    let project = tempfile::tempdir().unwrap();
    let lines: String = off.iter().map(|id| format!("\"{id}\" = false\n")).collect();
    std::fs::write(
        project.path().join("Pulsar.toml"),
        format!("[plugins]\n{lines}"),
    )
    .unwrap();
    engine_state::set_project_path(project.path().display().to_string());
    for id in off {
        assert!(!pulsar_plugins::is_enabled(id), "{id} is disabled");
    }
    project
}

/// A pale block on a floor under a sun, as `preset` draws it.
fn picture(screen: &Screen, preset: &str, name: &str) -> image::RgbaImage {
    let pale = json!({
        "base_color": [0.8, 0.6, 0.4, 1.0], "metallic": 0.0, "roughness": 0.8,
        "emissive_color": [0.0, 0.0, 0.0], "emissive_intensity": 0.0, "alpha": 1.0,
    });
    let sun = Object {
        rotation: [-50.0, 30.0, 0.0],
        ..Object::new(
            "LightComponent",
            [0.0, 50.0, 0.0],
            json!({
                "general": { "light_type": "Directional" },
                "intensity": { "intensity": 5.0 },
            }),
        )
    };
    let level = level(&[
        sun,
        Object::block([0.0, -0.5, 0.0], [60.0, 1.0, 60.0], pale.clone()),
        Object::block([0.0, 1.5, 0.0], [3.0, 3.0, 3.0], pale),
    ]);
    let camera = EditorCameraState {
        position: [0.0, 2.0, 9.0],
        yaw: 0.0,
        pitch: 0.0,
    };
    let mut renderer = stage(&level, camera);
    let id = format!("plugins/Default Pipelines/default/{preset}.rendergraph");
    assert!(
        matches!(
            pipelines::pipeline_state(Some(&id)),
            pipelines::PipelineState::Assigned { .. }
        ),
        "{name}: {:?}",
        pipelines::pipeline_state(Some(&id))
    );
    renderer.editor_mailbox().set_render_pipeline(Some(id));
    screen.frame(&level, &mut renderer, name)
}

#[test]
fn every_preset_draws_a_level_without_the_sky_or_the_fog_plugin() {
    let Some(screen) = screen_of_dry_land() else {
        return;
    };
    // Parts of the frame: the block, the floor before it.
    const BLOCK: [u32; 4] = [44, 40, 56, 60];
    const FLOOR: [u32; 4] = [20, 80, 80, 95];
    const ALL: [u32; 4] = [0, 0, 100, 100];
    let mut faults = Vec::new();
    for preset in PRESETS {
        let whole = {
            let _project = project_without(&[]);
            picture(&screen, preset, &format!("{preset}_whole"))
        };
        for part in [BLOCK, FLOOR] {
            let light = mean(&whole, part);
            assert!(light[0] > 30.0, "{preset} with every plugin: {light:?}");
        }
        for off in [
            &["pulsar.sky"][..],
            &["pulsar.fog"],
            &["pulsar.sky", "pulsar.fog"],
        ] {
            let _project = project_without(off);
            let without = off.join(" and ");
            let name = format!("{preset}_without_{}", off.join("_"));
            let seen = picture(&screen, preset, &name);
            let other = changed(&whole, &seen, ALL);
            println!(
                "{preset} without {without}: block {:.1?}, floor {:.1?}, {other:.4} of the frame another",
                mean(&seen, BLOCK),
                mean(&seen, FLOOR)
            );
            if other > 0.01 {
                faults.push(format!("{preset} without {without}: {other:.4} differs"));
            }
        }
    }
    assert!(faults.is_empty(), "{faults:#?}");
}
