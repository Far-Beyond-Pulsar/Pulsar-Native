//! The sun on the water, with something between them: the glare, the light in
//! the water and the foam all lose it, whether the frame traces its shadows or
//! draws maps.
//!
//! `SCREEN_DUMP_DIR` writes each frame it looks at as a PNG.

use engine_backend::subsystems::render::EditorCameraState;
use installed_plugins as _;
use serde_json::json;

use crate::common::screen::{level, mean, screen, screen_without_rays, stage, Object, Screen};
use crate::common::session::session;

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
    let mut renderer = stage(&level, camera);
    // Two frames are compared: the waves stand still.
    renderer.editor_mailbox().set_viewport_realtime(false);
    screen.frame(&level, &mut renderer, name)
}

fn a_wall_takes_the_sun_from_the_water(screen: &Screen, tier: &str) {
    let [lit, shadowed] = [("unshadowed", false), ("shadowed", true)]
        .map(|(name, casts_shadows)| draw(screen, &format!("{tier}_{name}"), casts_shadows));
    // How much of the glare is left on the wall's side of its shadow's edge,
    // and on the other side.
    let [behind, open] = [[40, 25, 49, 80], [51, 25, 60, 80]].map(|part| {
        let [lit, shadowed] = [&lit, &shadowed].map(|f| mean(f, part).iter().sum::<f64>());
        shadowed / lit
    });
    eprintln!("[{tier}] {behind:.3} of the glare is left behind the wall, {open:.3} beside it");
    assert!(behind < 0.6, "[{tier}] {behind} of the glare is left");
    assert!(
        open > 0.8,
        "[{tier}] the sun beside the wall falls to {open}"
    );
}

#[test]
fn a_wall_takes_the_sun_from_the_water_by_rays() {
    let _session = session();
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
    let _session = session();
    if let Some(screen) = screen_without_rays() {
        a_wall_takes_the_sun_from_the_water(&screen, "maps");
    }
}
