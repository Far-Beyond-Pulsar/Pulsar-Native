//! Diagnostic, never committed: what the sky's cloud passes cost in one view at
//! 1920x1080, for two pins of the sky plugin.
use engine_backend::subsystems::render::EditorCameraState;
// Links the plugins, which register themselves.
use installed_plugins as _;
use serde_json::json;

#[path = "common/screen.rs"]
mod screen;
use screen::{level, mean, screen, stage, Object};

#[test]
fn what_the_clouds_cost() {
    let Some(screen) = screen() else { return };
    let sky = json!({ "clouds_enabled": true, "cloud_coverage": 0.5 });
    let mut sun = Object::new("LightComponent", [0.0, 500.0, 0.0], json!({ "general": { "light_type": "Directional" }, "intensity": { "intensity": 20.0 } }));
    sun.rotation = [-40.0, 0.0, 0.0];
    let grey = json!({ "base_color": [0.4, 0.4, 0.4, 1.0], "metallic": 0.0, "roughness": 1.0, "emissive_color": [0.0, 0.0, 0.0], "emissive_intensity": 0.0, "alpha": 1.0 });
    let ground = Object::block([0.0, -0.5, 0.0], [400.0, 1.0, 400.0], grey);
    let level = level(&[Object::new("AtmosphereComponent", [0.0; 3], sky), sun, ground]);
    let camera = EditorCameraState { position: [0.0, 2.0, 0.0], yaw: 0.0, pitch: 0.35 };
    let mut renderer = stage(&level, camera);
    // A dark picture would time a night sky.
    let day = mean(&screen.frame(&level, &mut renderer, "day"), [0, 0, 100, 100]);
    eprintln!("COST_PICTURE mean {day:?}");
    assert!(day.iter().sum::<f64>() > 120.0, "the scene is dark: {day:?}");
    let costs = screen.costs(&level, &mut renderer, [1920, 1080]);
    assert!(!costs.is_empty(), "no GPU timings");
    let in_all: f32 = costs.values().sum();
    eprintln!("COST all {in_all:.3}");
    for (pass, ms) in &costs {
        eprintln!("COST {pass} {ms:.4}");
    }
}
