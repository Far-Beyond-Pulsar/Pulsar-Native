//! The water's attenuation controls in the picture: a glowing block seen from
//! under water loses the colour the extinction takes and fades with the fog
//! density, which also shows in open water and from above.

#![expect(clippy::disallowed_methods)]

use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::EditorCameraState;
use serde_json::json;

use installed_plugins as _;

mod common;

use common::regress_target::Target;
use common::screen::{level, stage, Object};
use common::settled_frames::settled_frames;

const SIZE: u32 = 128;
/// Three metres under the surface, looking at the block four metres ahead.
const CAMERA: EditorCameraState = EditorCameraState {
    position: [0.0, -3.0, 4.0],
    yaw: 0.0,
    pitch: 0.0,
};

#[test]
fn extinction_and_fog_density_attenuate_what_is_seen_under_water() {
    let Some((device, queue)) = common::pictures::device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: underwater attenuation");
        return;
    };
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), "# a test project\n").unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    engine_state::register_default_settings();
    pipelines::ensure_project_pipelines();
    let target = Target::new(device, queue, SIZE);

    // The block's colour at the middle of the picture, under water with this
    // extinction and fog density.
    let seen = |extinction: [f32; 3], fog_density: f32| -> [f32; 3] {
        let glowing = json!({
            "base_color": [0.0, 0.0, 0.0, 1.0], "metallic": 0.0, "roughness": 1.0,
            "emissive_color": [1.0, 1.0, 1.0], "emissive_intensity": 1.0, "alpha": 1.0,
        });
        let water = json!({
            "size": [40.0, 12.0, 40.0], "bounded": true,
            "wave_amplitude": 0.0, "wind_strength": 0.0,
            "extinction": extinction, "fog_density": fog_density,
            "caustics_enabled": false, "god_rays_intensity": 0.0,
        });
        let scene = level(&[
            Object::block([0.0, -3.0, -1.0], [2.0, 2.0, 2.0], glowing),
            Object::new("WaterVolumeComponent", [0.0, 0.0, 0.0], water),
        ]);
        let mut renderer = stage(&scene, CAMERA);
        target
            .until(&mut renderer, CAMERA, "the view", |renderer| {
                !renderer.debug_pass_activity().is_empty()
            })
            .unwrap();
        settled_frames(8, |_| target.frames(&mut renderer, CAMERA, 1));
        let picture = target.pixels();
        let mut sum = [0.0; 3];
        let middle = SIZE / 2 - 4..SIZE / 2 + 4;
        for y in middle.clone() {
            for x in middle.clone() {
                let at = ((y * SIZE + x) * 4) as usize;
                for channel in 0..3 {
                    sum[channel] += f32::from(picture[at + channel]) / (255.0 * 64.0);
                }
            }
        }
        eprintln!("extinction {extinction:?}, fog density {fog_density}: {sum:?}");
        sum
    };

    let clear = seen([0.05, 0.05, 0.05], 0.03);
    let red_taken = seen([0.6, 0.05, 0.05], 0.03);
    assert!(
        red_taken[0] < 0.75 * clear[0] && red_taken[1] > 0.9 * clear[1],
        "the extinction takes its channel alone: {red_taken:?} against {clear:?}"
    );
    let thick = seen([0.05, 0.05, 0.05], 0.4);
    assert!(
        thick[0] < 0.75 * clear[0],
        "a denser fog hides more of the block: {thick:?} against {clear:?}"
    );

    // Fog Density where nothing stands close: open water seen from within,
    // and a bed seen from above.
    let open_water = |camera: EditorCameraState, bed: bool, fog_density: f32| -> f32 {
        let lit = json!({
            "base_color": [0.6, 0.55, 0.4, 1.0], "metallic": 0.0, "roughness": 1.0,
            "emissive_color": [0.6, 0.55, 0.4], "emissive_intensity": 0.5, "alpha": 1.0,
        });
        let water = json!({
            "size": [40.0, 12.0, 40.0], "bounded": true,
            "wave_amplitude": 0.0, "wind_strength": 0.0, "fog_density": fog_density,
        });
        let mut objects = vec![
            Object::new("WaterVolumeComponent", [0.0, 0.0, 0.0], water),
            Object::new("AtmosphereComponent", [0.0, 0.0, 0.0], json!({})),
            Object {
                rotation: [35.0, 20.0, 0.0],
                ..Object::new(
                    "LightComponent",
                    [0.0, 8.0, 0.0],
                    json!({
                        "general": { "light_type": "Directional" },
                        "intensity": { "intensity": 10.0 },
                    }),
                )
            },
        ];
        if bed {
            objects.push(Object::block([0.0, -6.5, 0.0], [40.0, 1.0, 40.0], lit));
        }
        let scene = level(&objects);
        let mut renderer = stage(&scene, camera);
        target
            .until(&mut renderer, camera, "the view", |renderer| {
                !renderer.debug_pass_activity().is_empty()
            })
            .unwrap();
        settled_frames(8, |_| target.frames(&mut renderer, camera, 1));
        let picture = target.pixels();
        // The mean green and blue level of the lower half, which is water.
        let lower = &picture[picture.len() / 2..];
        let sum: f32 = lower
            .chunks_exact(4)
            .map(|pixel| f32::from(pixel[1]) + f32::from(pixel[2]))
            .sum();
        sum / (lower.len() / 2) as f32
    };
    let within = EditorCameraState {
        position: [0.0, -3.0, 8.0],
        yaw: 0.0,
        pitch: 0.0,
    };
    let above = EditorCameraState {
        position: [0.0, 5.0, 10.0],
        yaw: 0.0,
        pitch: -0.5,
    };
    for (name, camera, bed) in [("open water", within, false), ("from above", above, true)] {
        let usual = open_water(camera, bed, 0.03);
        let thick = open_water(camera, bed, 0.15);
        eprintln!("{name}: fog density 0.03 gives {usual}, 0.15 gives {thick}");
        assert!(
            (thick - usual).abs() > 4.0,
            "{name}: a denser fog changes the picture: {thick} against {usual}"
        );
    }
}
