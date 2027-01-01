//! What lights a particle: its own colour with `lighting` at 0, and the scene's lights with
//! `lighting` at 1.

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

/// The mean colour of the middle of the picture, where the particles are.
fn middle(picture: &[u8]) -> [f64; 3] {
    let mut sum = [0u64; 3];
    let mut count = 0u64;
    for y in SIDE / 2 - 8..SIDE / 2 + 8 {
        for x in SIDE / 2 - 8..SIDE / 2 + 8 {
            let at = ((y * SIDE + x) * 4) as usize;
            for (channel, sum) in sum.iter_mut().enumerate() {
                *sum += u64::from(picture[at + channel]);
            }
            count += 1;
        }
    }
    sum.map(|sum| sum as f64 / count as f64)
}

#[test]
fn particles_keep_their_own_colour_or_take_the_lights() {
    let Some((device, queue)) = common::pictures::device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: particle lighting");
        return;
    };
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), "# a test project\n").unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    engine_state::register_default_settings();
    pipelines::ensure_project_pipelines();
    let target = Target::new(device, queue, SIDE);

    let draw = |what: &str, lighting: f32, lamp: Option<[f32; 3]>| {
        // A still, dense ball of white particles 6 m ahead.
        let mut objects = vec![Object::new(
            "ParticleEmitterComponent",
            [0.0, 0.0, -6.0],
            json!({
                "max_particles": 4096, "emit_rate": 20000.0, "lifetime": 600.0,
                "lifetime_variation": 0.0, "shape": "Sphere", "spawn_radius": 0.8,
                "velocity": [0.0, 0.0, 0.0], "velocity_variation": [0.0, 0.0, 0.0],
                "wind": 0.0, "start_size": 0.3, "end_size": 0.3,
                "start_color": [1.0, 1.0, 1.0, 1.0], "end_color": [1.0, 1.0, 1.0, 1.0],
                "additive": 0.0, "lighting": lighting,
            }),
        )];
        if let Some(colour) = lamp {
            objects.push(Object::new(
                "LightComponent",
                [0.0, 0.0, -3.0],
                // The flat form of a light's properties.
                json!({
                    "color": [colour[0], colour[1], colour[2], 1.0],
                    "intensity": 400.0,
                    "range": 20.0,
                }),
            ));
        }
        let scene = level(&objects);
        let mut renderer = stage(&scene, CAMERA);
        renderer.editor_mailbox().set_viewport_realtime(true);
        target
            .until(&mut renderer, CAMERA, what, |renderer| {
                !renderer.debug_pass_activity().is_empty()
            })
            .unwrap();
        settled_frames(40, |_| target.frames(&mut renderer, CAMERA, 1));
        if let Some(dir) = std::env::var_os("SCREEN_DUMP_DIR") {
            target
                .write(&std::path::Path::new(&dir).join(format!("{what}.png")))
                .unwrap();
        }
        let colour = middle(&target.pixels());
        eprintln!("{what}: {colour:.1?}");
        colour
    };

    let own = draw("own-colour", 0.0, None);
    assert!(own.iter().all(|&c| c > 60.0), "its own colour: {own:?}");
    let dark = draw("lit-without-a-light", 1.0, None);
    assert!(
        dark.iter().sum::<f64>() < 0.5 * own.iter().sum::<f64>(),
        "lit particles with no light: {dark:?} against {own:?}"
    );
    let red = draw("lit-by-red", 1.0, Some([1.0, 0.0, 0.0]));
    assert!(
        red[0] > 60.0 && red[0] > 2.0 * red[1].max(red[2]),
        "under a red lamp: {red:?}"
    );
    let blue = draw("lit-by-blue", 1.0, Some([0.0, 0.0, 1.0]));
    assert!(
        blue[2] > 60.0 && blue[2] > 2.0 * blue[0].max(blue[1]),
        "under a blue lamp: {blue:?}"
    );
}
