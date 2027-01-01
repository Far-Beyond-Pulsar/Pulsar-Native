//! Where shadow maps tend to fail: a floor under a sun near the horizon stays even, a thin wall
//! casts a shadow, and the shadow starts where the wall meets the floor.

#![expect(clippy::disallowed_methods)]

use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::EditorCameraState;
use serde_json::{json, Value};

use installed_plugins as _;

mod common;

use common::regress_target::Target;
use common::screen::{level, stage, Object};
use common::settled_frames::settled_frames;

const SIDE: u32 = 192;
/// Straight down from 8 m: the picture is 6.6 m across, +X to the right.
const CAMERA: EditorCameraState = EditorCameraState {
    position: [0.0, 8.0, 0.0],
    yaw: 0.0,
    // Just short of vertical, where yaw still means something.
    pitch: -(std::f32::consts::FRAC_PI_2 - 1e-4),
};
const PIXELS_PER_METRE: f64 = 29.0;

/// The brightness of the floor `x` metres right of the middle, across the middle rows.
fn at(picture: &[u8], x: f64) -> f64 {
    let column = (f64::from(SIDE) / 2.0 + x * PIXELS_PER_METRE).round() as u32;
    let mut sum = 0u64;
    let mut count = 0u64;
    for y in SIDE / 2 - 20..SIDE / 2 + 20 {
        let i = ((y * SIDE + column) * 4) as usize;
        sum += picture[i..i + 3].iter().map(|&c| u64::from(c)).sum::<u64>();
        count += 3;
    }
    sum as f64 / count as f64
}

/// A sun `elevation` degrees above the horizon, shining towards +X.
fn sun(elevation: f32) -> Object {
    let mut sun = Object::new(
        "LightComponent",
        [0.0, 10.0, 0.0],
        json!({
            "general": { "light_type": "Directional" },
            "intensity": { "intensity": 10.0 },
        }),
    );
    sun.rotation = [0.0, 0.0, 90.0 - elevation];
    sun
}

fn grey() -> Value {
    json!({
        "base_color": [0.6, 0.6, 0.6, 1.0], "metallic": 0.0, "roughness": 0.9,
        "emissive_color": [0.0, 0.0, 0.0], "emissive_intensity": 0.0, "alpha": 1.0,
    })
}

#[test]
fn a_low_sun_leaves_an_even_floor_and_a_thin_wall_casts_from_its_foot() {
    let Some((device, queue)) = common::pictures::device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: shadow edges");
        return;
    };
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), "# a test project\n").unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    engine_state::register_default_settings();
    pipelines::ensure_project_pipelines();
    let target = Target::new(device, queue, SIDE);
    let floor = || Object::block([0.0, -0.5, 0.0], [40.0, 1.0, 40.0], grey());
    let picture = |name: &str, objects: &[Object]| {
        let scene = level(objects);
        let mut renderer = stage(&scene, CAMERA);
        target
            .until(&mut renderer, CAMERA, name, |renderer| {
                !renderer.debug_pass_activity().is_empty()
            })
            .unwrap();
        settled_frames(12, |_| target.frames(&mut renderer, CAMERA, 1));
        if let Some(dir) = std::env::var_os("SCREEN_DUMP_DIR") {
            target
                .write(&std::path::Path::new(&dir).join(format!("{name}.png")))
                .unwrap();
        }
        target.pixels()
    };

    // Grazing light: no stripes or speckle on the floor.
    for elevation in [20.0, 8.0, 3.0] {
        let pixels = picture(&format!("floor-{elevation}"), &[floor(), sun(elevation)]);
        let middle: Vec<f64> = (SIDE / 4..SIDE * 3 / 4)
            .flat_map(|y| (SIDE / 4..SIDE * 3 / 4).map(move |x| ((y * SIDE + x) * 4) as usize))
            .map(|i| pixels[i..i + 3].iter().map(|&c| f64::from(c)).sum::<f64>() / 3.0)
            .collect();
        let mean = middle.iter().sum::<f64>() / middle.len() as f64;
        let spread =
            (middle.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / middle.len() as f64).sqrt();
        eprintln!("sun at {elevation}: floor {mean:.1} +- {spread:.2}");
        assert!(mean > 10.0, "the floor is not lit: {mean:.1}");
        assert!(
            spread < 4.0,
            "sun at {elevation}: the floor is uneven, {spread:.2}"
        );
    }

    // A 2 cm wall, 1 m high, under a sun at 45 degrees: its shadow reaches 1 m.
    let wall = Object::block([0.0, 0.5, 0.0], [0.02, 1.0, 4.0], grey());
    let pixels = picture("wall", &[floor(), wall, sun(45.0)]);
    let open = at(&pixels, -1.0);
    for x in [0.08, 0.3, 0.8] {
        let shaded = at(&pixels, x);
        eprintln!("{x} m behind the wall: {shaded:.1}, in the open {open:.1}");
        assert!(
            shaded < 0.6 * open,
            "{x} m behind the wall is not in shadow: {shaded:.1} against {open:.1}"
        );
    }
    let beyond = at(&pixels, 1.5);
    assert!(
        beyond > 0.85 * open,
        "past the shadow's end: {beyond:.1} against {open:.1}"
    );
}
