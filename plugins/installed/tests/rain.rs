//! Rain falls in front of a house and not in it: the sky's clouds say that it
//! rains, the scene's rays what is over a place, and the particles' pass draws
//! what falls.
//!
//! `SCREEN_DUMP_DIR` writes each frame it looks at as a PNG.

use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use installed_plugins as _;
use serde_json::{json, Value};
use ui_level_editor::LevelEditorState;

#[path = "common/screen.rs"]
mod screen;

use screen::{changed, level, screen_of_dry_land, stage, Object, Screen};

/// Enough for the frame to know where the roof is, and for its history to forget
/// the time before. The bounced light settles later, and the same in both.
const FRAMES: u32 = 60;
/// The part of the picture where one sees out of the house, and the wall and the
/// ceiling beside it, in hundredths.
const OUTSIDE: [u32; 4] = [35, 35, 65, 60];
const WALL: [u32; 4] = [0, 20, 8, 80];
const CEILING: [u32; 4] = [20, 0, 80, 10];

fn matt(colour: [f32; 3]) -> Value {
    json!({
        "base_color": [colour[0], colour[1], colour[2], 1.0],
        "metallic": 0.0,
        "roughness": 1.0,
        "emissive_color": [0.0, 0.0, 0.0],
        "emissive_intensity": 0.0,
        "alpha": 1.0,
    })
}

fn lamp(position: [f64; 3], intensity: f32) -> Object {
    Object::new(
        "LightComponent",
        position,
        json!({
            "general": { "light_type": "Point" },
            "intensity": { "intensity": intensity },
        }),
    )
}

/// A house without a front, under clouds that hide all of the sky and give so
/// many millimetres of rain an hour.
fn house(rain: f32) -> (LevelEditorState, HelioRenderer) {
    let wall = || matt([0.12, 0.1, 0.09]);
    let level = level(&[
        Object {
            rotation: [-60.0, 0.0, 0.0],
            ..Object::new(
                "LightComponent",
                [0.0, 500.0, 0.0],
                json!({
                    "general": { "light_type": "Directional" },
                    "intensity": { "intensity": 60.0 },
                }),
            )
        },
        Object::new(
            "AtmosphereComponent",
            [0.0; 3],
            json!({
                "clouds_enabled": true, "cloud_coverage": 1.0,
                "rain_mm_per_hour": rain, "rain_cloud_cover": 0.1,
            }),
        ),
        Object::block(
            [0.0, -0.5, 0.0],
            [120.0, 1.0, 120.0],
            matt([0.1, 0.12, 0.07]),
        ),
        Object::block([0.0, 3.6, -4.0], [9.0, 0.3, 9.0], wall()),
        Object::block([-4.0, 1.7, -4.0], [0.3, 3.5, 8.0], wall()),
        Object::block([4.0, 1.7, -4.0], [0.3, 3.5, 8.0], wall()),
        Object::block([0.0, 1.7, -8.0], [8.0, 3.5, 0.3], wall()),
        // A wood before it.
        Object::block(
            [0.0, 5.0, 30.0],
            [100.0, 12.0, 1.0],
            matt([0.03, 0.05, 0.02]),
        ),
        lamp([5.5, 3.4, 2.5], 1500.0),
        lamp([0.0, 2.8, -7.6], 150.0),
    ]);
    // At the back of the house, looking out.
    let camera = EditorCameraState {
        position: [0.0, 1.7, -7.0],
        yaw: std::f32::consts::PI,
        pitch: 0.0,
    };
    let renderer = stage(&level, camera);
    (level, renderer)
}

fn draw(screen: &Screen, name: &str, rain: f32) -> image::RgbaImage {
    let (level, mut renderer) = house(rain);
    screen.frame_after(&level, &mut renderer, name, FRAMES)
}

#[test]
fn it_rains_beside_a_house_and_not_in_it() {
    let Some(screen) = screen_of_dry_land() else {
        return;
    };
    let [dry, wet] = [("dry", 0.0), ("wet", 60.0)].map(|(name, rain)| draw(&screen, name, rain));
    let [outside, wall, ceiling] = [OUTSIDE, WALL, CEILING].map(|part| changed(&dry, &wet, part));
    eprintln!(
        "the rain changes {outside} of the view, {wall} of the wall, {ceiling} of the ceiling"
    );
    assert!(outside > 0.05, "it rains in {outside} of the view");
    if screen.traces_shadows() {
        assert!(
            wall < 0.01 && ceiling < 0.01,
            "{wall} and {ceiling} in the house"
        );
    } else {
        eprintln!("no ray queries: nobody knows where the roof is");
    }
}

#[test]
#[ignore = "a measurement: run it on the graphics card it is for"]
fn what_the_rain_costs() {
    let Some(screen) = screen_of_dry_land() else {
        return;
    };
    for rain in [0.0, 5.0, 60.0] {
        let (level, mut renderer) = house(rain);
        let costs = screen.costs(&level, &mut renderer, [1920, 1080]);
        let all: f32 = costs.values().sum();
        let of = |name: &&str| ["Corona", "Shelter"].iter().any(|part| name.contains(part));
        let rains: Vec<_> = costs.iter().filter(|(name, _)| of(name)).collect();
        eprintln!("{rain} mm an hour: {all:.3} ms, of it {rains:.3?}");
    }
}
