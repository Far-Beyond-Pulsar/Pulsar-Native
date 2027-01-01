//! A mirrored mesh (a negative scale) is lit as the unmirrored one is: from the front its face is
//! bright, from behind it stays dark.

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
const CAMERA: EditorCameraState = EditorCameraState {
    position: [0.0, 0.0, 0.0],
    yaw: 0.0,
    pitch: 0.0,
};

/// The mean brightness of the middle of the picture, where the cube's face is.
fn face(picture: &[u8]) -> f64 {
    let middle = SIDE / 2;
    let mut sum = 0u64;
    let mut count = 0u64;
    for y in middle - 12..middle + 12 {
        for x in middle - 12..middle + 12 {
            let at = ((y * SIDE + x) * 4) as usize;
            sum += picture[at..at + 3]
                .iter()
                .map(|&c| u64::from(c))
                .sum::<u64>();
            count += 3;
        }
    }
    sum as f64 / count as f64
}

#[test]
fn a_mirrored_mesh_is_lit_from_the_front_and_dark_from_behind() {
    let Some((device, queue)) = common::pictures::device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: mirrored lighting");
        return;
    };
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), "# a test project\n").unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    engine_state::register_default_settings();
    pipelines::ensure_project_pipelines();
    let target = Target::new(device, queue, SIDE);

    let grey = json!({
        "base_color": [0.7, 0.7, 0.7, 1.0], "metallic": 0.0, "roughness": 0.8,
        "emissive_color": [0.0, 0.0, 0.0], "emissive_intensity": 0.0, "alpha": 1.0,
    });
    // The face looked at is at z = -5.5; the lamp is 1.5 m before it or 1.5 m past the back.
    for (light_z, lit) in [(-4.0, true), (-8.0, false)] {
        let mut seen = Vec::new();
        for size in [
            [1.0, 1.0, 1.0],
            [-1.0, 1.0, 1.0],
            [1.0, -1.0, 1.0],
            [1.0, 1.0, -1.0],
            [-1.0, -1.0, -1.0],
        ] {
            let lamp = json!({
                "intensity": { "intensity": 400.0 },
                "attenuation": { "range": 20.0 },
            });
            let scene = level(&[
                Object::block([0.0, 0.0, -6.0], size, grey.clone()),
                Object::new("LightComponent", [0.0, 0.0, light_z], lamp),
            ]);
            let mut renderer = stage(&scene, CAMERA);
            target
                .until(&mut renderer, CAMERA, "the cube", |renderer| {
                    !renderer.debug_pass_activity().is_empty()
                })
                .unwrap();
            settled_frames(12, |_| target.frames(&mut renderer, CAMERA, 1));
            let brightness = face(&target.pixels());
            eprintln!("lamp at {light_z}, size {size:?}: face {brightness:.1}");
            seen.push((size, brightness));
        }
        let plain = seen[0].1;
        for &(size, brightness) in &seen {
            assert!(
                (brightness - plain).abs() < 8.0,
                "lamp at {light_z}, size {size:?}: {brightness:.1} against {plain:.1}"
            );
        }
        if lit {
            assert!(plain > 60.0, "the face is not lit: {plain:.1}");
        } else {
            assert!(
                plain < 30.0,
                "light from behind shows on the face: {plain:.1}"
            );
        }
    }
}
