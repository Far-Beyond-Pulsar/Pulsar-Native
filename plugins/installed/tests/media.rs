//! Fog, smoke, clouds, water and glass in one level, drawn by the pipeline the
//! engine ships: each of them is another plugin's, and one pass puts the media
//! at their place among the rest (`helio_frame_api::media`).
//!
//! `SCREEN_DUMP_DIR` writes each frame it looks at as a PNG.

use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use installed_plugins::post_plugin::post_component::{PostProcessVolumeComponent, TonemapOperator};
use serde_json::json;
use ui_level_editor::LevelEditorState;

#[path = "common/screen.rs"]
mod screen;

use screen::{changed, level, mean, screen, stage, Object, Screen};

/// A sea under a sun and a clouded sky, with `objects` in it, and a renderer
/// that looks at it.
fn scene(objects: impl IntoIterator<Item = Object>) -> (LevelEditorState, HelioRenderer) {
    let sun = json!({
        "general": { "light_type": "Directional" },
        "intensity": { "intensity": 20.0 },
    });
    scene_under(sun, objects)
}

fn scene_under(
    sun: serde_json::Value,
    objects: impl IntoIterator<Item = Object>,
) -> (LevelEditorState, HelioRenderer) {
    let sky = json!({ "clouds_enabled": true, "cloud_coverage": 0.5 });
    let sea = json!({ "bounded": false, "wave_amplitude": 0.05 });
    let mut all = vec![
        Object::new("LightComponent", [0.0, 500.0, 0.0], sun),
        Object::new("AtmosphereComponent", [0.0; 3], sky),
        Object::new("WaterVolumeComponent", [0.0; 3], sea),
    ];
    all.extend(objects);
    let level = level(&all);
    let camera = EditorCameraState {
        position: [0.0, 3.0, 12.0],
        yaw: 0.0,
        pitch: -0.12,
    };
    let renderer = stage(&level, camera);
    (level, renderer)
}

fn draw(
    screen: &Screen,
    name: &str,
    objects: impl IntoIterator<Item = Object>,
) -> image::RgbaImage {
    let (level, mut renderer) = scene(objects);
    screen.frame(&level, &mut renderer, name)
}

/// A pane of milky glass, 6 m wide.
fn glass(position: [f64; 3]) -> Object {
    let material = json!({
        "base_color": [0.1, 0.9, 0.2, 1.0],
        "metallic": 0.0,
        "roughness": 0.4,
        "emissive_color": [0.1, 0.9, 0.2],
        "emissive_intensity": 2.0,
        "alpha": 0.7,
    });
    Object::block(position, [6.0, 6.0, 0.1], material)
}

/// Smoke nothing shows through, 8 m wide.
fn smoke(position: [f64; 3]) -> Object {
    let properties = json!({
        "density": 40.0,
        "emission": [6.0, 2.0, 0.5],
        "preset": "Blobs",
        "size": [8.0, 8.0, 8.0],
    });
    Object::new("FluidVolumeComponent", position, properties)
}

/// A low fog, as thick at the water as `extinction` (per metre).
fn fog(extinction: f32) -> Object {
    let properties = json!({
        "mode": "HeightBased",
        "extinction": extinction,
        "height_falloff": 0.15,
    });
    Object::new("GlobalFogComponent", [0.0; 3], properties)
}

/// The picture as values of the scene's light: no tone curve, no exposure.
fn scene_light() -> Object {
    let mut plain = PostProcessVolumeComponent::default();
    plain.unbound = true;
    plain.settings.tonemap_operator = TonemapOperator::None;
    plain.overrides.override_local_exposure = true;
    plain.settings.local_exposure_shadow_contrast = 1.0;
    let plain = serde_json::to_value(plain).expect("a component's values");
    Object::new("PostProcessVolumeComponent", [0.0; 3], plain)
}

/// How green a part of the frame is: the pane is, nothing else here.
fn green(image: &image::RgbaImage, part: [u32; 4]) -> f64 {
    let [red, green, blue] = mean(image, part);
    green - 0.5 * (red + blue)
}

/// The middle of the pane and of the smoke, as the camera sees them.
const MIDDLE: [u32; 4] = [47, 36, 53, 44];

/// Glass is drawn after the media, at its own depth: smoke in front of it hides
/// it, and it stands in front of smoke behind it.
#[test]
fn smoke_and_glass_hide_each_other_by_distance() {
    let Some(screen) = screen() else { return };
    let draw = |name, objects: Vec<Object>| draw(&screen, name, objects);
    let near = [0.0, 3.0, 0.0];
    let far = [0.0, 3.0, -12.0];
    let nothing = draw("nothing", vec![]);
    let pane = draw("pane", vec![glass(far)]);
    let smoky = draw("smoke", vec![smoke(near)]);
    let behind = draw("pane_behind_smoke", vec![glass(far), smoke(near)]);
    let front = draw("pane_before_smoke", vec![glass(near), smoke(far)]);

    let shown = changed(&nothing, &pane, MIDDLE);
    assert!(shown > 0.9, "the pane covers {shown} of the middle");
    let shown = changed(&nothing, &smoky, MIDDLE);
    assert!(shown > 0.9, "the smoke covers {shown} of the middle");
    // Nor does the pane show in the smoke's detail.
    let blurred = changed(&smoky, &behind, MIDDLE);
    assert!(blurred < 0.05, "the pane changes {blurred} of the smoke");
    let [seen, hidden] = [&pane, &behind].map(|frame| green(frame, MIDDLE));
    assert!(
        hidden < 0.1 * seen,
        "the pane is {seen} green, {hidden} behind smoke"
    );
    let shown = green(&front, MIDDLE);
    assert!(
        shown > 0.7 * seen,
        "the pane is {seen} green, {shown} before smoke"
    );
}

/// Water is no part of the scene's depth: fog ends at its surface, not at what
/// lies under it (here nothing, so the fog would hide the whole sea).
#[test]
fn fog_lies_between_the_eye_and_the_water() {
    let Some(screen) = screen() else { return };
    let foggy = draw(&screen, "fog", [fog(0.03)]);
    // Where the sea meets the sky there is only fog to see.
    let fog = mean(&foggy, [30, 30, 70, 34]);
    let apart = |part| {
        let seen = mean(&foggy, part);
        (0..3).map(|c| (seen[c] - fog[c]).abs()).sum::<f64>()
    };
    // The water some 6 m off, and just under the horizon.
    let (near, far) = (apart([30, 92, 70, 99]), apart([30, 38, 70, 41]));
    assert!(near > 120.0, "the water at the eye's feet is lost: {near}");
    assert!(far < 0.2 * near, "the far water is clear: {far} of {near}");
}

/// Fog that takes nothing from the sun itself still holds the light of the sky
/// the sun makes: a dense bank is bright, and bluer than white.
#[test]
fn fog_out_of_the_sun_holds_the_light_of_the_sky() {
    let Some(screen) = screen() else { return };
    let sun = json!({
        "general": { "light_type": "Directional" },
        "intensity": { "intensity": 20.0 },
        "volumetrics": { "affects_volumetric_fog": false },
    });
    let dense = json!({ "mode": "Uniform", "extinction": 0.5 });
    let bank = Object::new("GlobalFogComponent", [0.0; 3], dense);
    let (level, mut renderer) = scene_under(sun, [bank]);
    let frame = screen.frame(&level, &mut renderer, "fog_out_of_the_sun");
    let [red, green, blue] = mean(&frame, [10, 10, 90, 90]);
    println!("the bank: {red:.1} {green:.1} {blue:.1}");
    assert!(green > 40.0, "the bank is dark: {green} of 255");
    assert!(
        blue > red,
        "the bank is not the sky's: {red} red, {blue} blue"
    );
}

/// A wide pale floor under a high sun and a clear sky, in fog of extinction
/// `air` if any, without and with a dark cloud of smoke over the middle, as
/// values of the scene's light: a tone curve flattens a shadow in bright fog.
fn without_and_with_smoke(screen: &Screen, name: &str, air: Option<f32>) -> [image::RgbaImage; 2] {
    [false, true].map(|smoky| {
        let sun = json!({
            "general": { "light_type": "Directional" },
            "intensity": { "intensity": 5.0 },
        });
        let pale = json!({
            "base_color": [0.6, 0.6, 0.6, 1.0],
            "metallic": 0.0,
            "roughness": 0.9,
            "emissive_color": [0.0, 0.0, 0.0],
            "emissive_intensity": 0.0,
            "alpha": 1.0,
        });
        let dark = json!({
            "density": 40.0,
            "albedo": [0.1, 0.1, 0.1],
            "emission": [0.0, 0.0, 0.0],
            "preset": "Blobs",
            "size": [12.0, 6.0, 12.0],
        });
        let clear = json!({ "clouds_enabled": false });
        let mut objects = vec![
            Object {
                // 25 degrees from straight down.
                rotation: [-25.0, 0.0, 0.0],
                ..Object::new("LightComponent", [0.0, 500.0, 0.0], sun)
            },
            Object::new("AtmosphereComponent", [0.0; 3], clear),
            Object::block([0.0, -0.5, 0.0], [200.0, 1.0, 200.0], pale),
        ];
        objects.push(scene_light());
        objects.extend(air.map(fog));
        if smoky {
            objects.push(Object::new("FluidVolumeComponent", [0.0, 8.0, 0.0], dark));
        }
        let level = level(&objects);
        let camera = EditorCameraState {
            position: [0.0, 3.0, 22.0],
            yaw: 0.0,
            pitch: -0.1,
        };
        let mut renderer = stage(&level, camera);
        let name = format!("{name}{}", if smoky { "_under_smoke" } else { "" });
        screen.frame(&level, &mut renderer, &name)
    })
}

/// Smoke casts a shadow, on the floor and on the fog between.
#[test]
fn smoke_shades_what_lies_under_it() {
    let Some(screen) = screen() else { return };
    // How bright a part of the frame is with the smoke, of what it was.
    let kept = |[without, with]: &[image::RgbaImage; 2], part| {
        let [without, with] = [without, with].map(|image| mean(image, part).iter().sum::<f64>());
        println!("{part:?}: {with:.0} of {without:.0}");
        with / without
    };
    let floor = without_and_with_smoke(&screen, "floor", None);
    let foggy = without_and_with_smoke(&screen, "foggy_floor", Some(0.1));
    let (under, aside) = (
        kept(&floor, [45, 57, 58, 62]),
        kept(&floor, [2, 80, 10, 95]),
    );
    // The floor behind the shadow, seen through the shaded air above it.
    // Path traced, it keeps 0.90.
    let air = kept(&foggy, [45, 44, 58, 50]);
    assert!(under < 0.7, "the floor keeps {under} of its light");
    assert!((aside - 1.0).abs() < 0.03, "beside the shadow: {aside}");
    assert!(air < 0.95, "the fog keeps {air} of its light");
}

/// What the media cost at 1920x1080, one more of them at a time.
#[test]
#[ignore = "diagnostic: prints GPU timings"]
fn what_the_media_cost() {
    let Some(screen) = screen() else { return };
    let near = [0.0, 3.0, 0.0];
    let far = [0.0, 3.0, -12.0];
    for (name, objects) in [
        ("clouds", vec![]),
        ("and fog", vec![fog(0.03)]),
        ("and smoke", vec![fog(0.03), smoke(near)]),
        ("and glass", vec![fog(0.03), smoke(near), glass(far)]),
    ] {
        let (level, mut renderer) = scene(objects);
        let costs = screen.costs(&level, &mut renderer, [1920, 1080]);
        assert!(!costs.is_empty(), "no GPU timings");
        eprintln!("{name}: {:.3} ms in all", costs.values().sum::<f32>());
        for (pass, ms) in costs {
            if ["Air", "Media", "Fog", "Fluid", "Cloud", "Transparen"]
                .iter()
                .any(|part| pass.contains(part))
            {
                eprintln!("    {pass} {ms:.3} ms");
            }
        }
    }
}
