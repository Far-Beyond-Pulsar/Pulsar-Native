//! The sun on the water, with something between them: the glare, the light in
//! the water and the foam all lose it, whether the frame traces its shadows or
//! draws maps.
//!
//! `SCREEN_DUMP_DIR` writes each frame it looks at as a PNG.

use engine_backend::subsystems::render::EditorCameraState;
use installed_plugins as _;
use serde_json::json;

#[path = "common/screen.rs"]
mod screen;

use screen::{level, mean, screen, screen_without_rays, stage, Object, Screen};

/// Looks into a sun 30 degrees up, over a sea. A wall stands to the left, and
/// its shadow comes toward the eye.
fn draw(screen: &Screen, name: &str, casts_shadows: bool) -> image::RgbaImage {
    let sun = Object {
        rotation: [-60.0, 0.0, 0.0],
        ..Object::new(
            "LightComponent",
            [0.0, 500.0, 0.0],
            json!({
                "general": { "light_type": "Directional" },
                "intensity": { "intensity": 20.0 },
                "shadows": { "cast_shadows": casts_shadows },
            }),
        )
    };
    let sea = json!({ "bounded": false, "wave_amplitude": 0.05 });
    let grey = json!({
        "base_color": [0.4, 0.4, 0.4, 1.0],
        "metallic": 0.0,
        "roughness": 1.0,
        "emissive_color": [0.0, 0.0, 0.0],
        "emissive_intensity": 0.0,
        "alpha": 1.0,
    });
    let level = level(&[
        sun,
        Object::new("AtmosphereComponent", [0.0; 3], json!({})),
        Object::new("WaterVolumeComponent", [0.0; 3], sea),
        Object::block([-10.0, 5.0, -8.0], [20.0, 30.0, 1.0], grey),
    ]);
    let camera = EditorCameraState {
        position: [0.0, 4.0, 12.0],
        yaw: 0.0,
        pitch: -0.5,
    };
    screen.frame(&level, &mut stage(&level, camera), name)
}

fn a_wall_takes_the_sun_from_the_water(screen: &Screen, tier: &str) {
    // The glare on the wall's side of its shadow's edge, over the glare on the
    // other side. Both are of one frame, as the waves move between two.
    let share = |name, casts_shadows| {
        let frame = draw(screen, &format!("{tier}_{name}"), casts_shadows);
        let [behind, open] =
            [[40, 25, 49, 80], [51, 25, 60, 80]].map(|part| mean(&frame, part).iter().sum::<f64>());
        behind / open
    };
    let (lit, shadowed) = (share("unshadowed", false), share("shadowed", true));
    assert!(lit > 0.8, "[{tier}] the glare lies across the edge: {lit}");
    assert!(shadowed < 0.4, "[{tier}] {shadowed} of the glare is left");
}

#[test]
fn a_wall_takes_the_sun_from_the_water_by_rays() {
    let Some(screen) = screen() else {
        return;
    };
    if screen.traces_shadows() {
        a_wall_takes_the_sun_from_the_water(&screen, "rays");
    } else {
        eprintln!("skipping: no ray queries");
    }
}

#[test]
fn a_wall_takes_the_sun_from_the_water_by_maps() {
    if let Some(screen) = screen_without_rays() {
        a_wall_takes_the_sun_from_the_water(&screen, "maps");
    }
}
