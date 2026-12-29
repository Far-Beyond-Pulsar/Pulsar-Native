//! Fog, smoke, clouds, water and glass in one level, drawn by the pipeline the
//! engine ships: each of them is another plugin's, and one pass puts the media
//! at their place among the rest (`helio_frame_api::media`).
//!
//! `SCREEN_DUMP_DIR` writes each frame it looks at as a PNG.

use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use installed_plugins::post_plugin::post_component::{PostProcessVolumeComponent, TonemapOperator};
use installed_plugins::sky_plugin::sky_component::AtmosphereComponent;
use serde_json::json;
use ui_level_editor::LevelEditorState;

use crate::screen::{changed, level, mean, screen, stage, Object, Screen};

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

/// Paths a pixel of a reference picture.
const REFERENCE_PATHS: u32 = 64;

/// The middle of the pane and of the smoke, as the camera sees them.
const MIDDLE: [u32; 4] = [47, 36, 53, 44];

/// Glass is drawn after the media, at its own depth: smoke in front of it hides
/// it, and it stands in front of smoke behind it.
#[test]
fn smoke_and_glass_hide_each_other_by_distance() {
    let _session = crate::session::session();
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
    let _session = crate::session::session();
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
    let _session = crate::session::session();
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
    let _session = crate::session::session();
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

/// A box of even fog, 8 m wide, that glows green and scatters nothing.
fn glowing_fog(position: [f64; 3]) -> Object {
    let properties = json!({
        "mode": "Uniform",
        "size": [8.0, 8.0, 8.0],
        "extinction": 0.2,
        "albedo": [0.0, 0.0, 0.0],
        "emission": [0.0, 0.15, 0.0],
    });
    Object::new("LocalFogVolumeComponent", position, properties)
}

/// Smoke, 8 m wide, that glows red and scatters nothing.
fn glowing_smoke(position: [f64; 3]) -> Object {
    let properties = json!({
        "density": 1.0,
        "albedo": [0.0, 0.0, 0.0],
        "emission": [0.7, 0.0, 0.0],
        "preset": "Blobs",
        "size": [8.0, 8.0, 8.0],
    });
    Object::new("FluidVolumeComponent", position, properties)
}

/// What is drawn and what the reference path tracer finds, of a level of
/// `objects` seen from `camera`, as values of the scene's light.
fn drawn_and_reference(
    screen: &Screen,
    name: &str,
    objects: Vec<Object>,
    camera: EditorCameraState,
) -> [image::RgbaImage; 2] {
    let mut objects = objects;
    objects.push(scene_light());
    let level = level(&objects);
    let mut renderer = stage(&level, camera);
    let drawn = screen.frame(&level, &mut renderer, name);
    let name = format!("{name}_reference");
    let reference = screen.reference(&level, &mut renderer, &name, REFERENCE_PATHS);
    [drawn, reference]
}

/// How far two pictures of the same thing are apart over blocks of 5% of the
/// frame.
struct Apart {
    /// The mean of the blocks' differences by channel, of 255.
    bias: [f64; 3],
    /// The farthest block's difference, of 255.
    worst: f64,
    /// How many times as bright a block is in one picture as in the other, at
    /// most. Both count [`DIM`] brighter: next to nothing is no measure.
    times: f64,
}

/// Light, of 255, that a block's brightness is not judged below.
const DIM: f64 = 4.0;
/// How many times as bright as traced a block of sunlit media may be drawn, or
/// the other way round. Along a fog bank's edge, which the grid draws a cell
/// soft, the sky behind it is 1.18 times as bright.
const LIT_TIMES: f64 = 1.25;

fn apart([a, b]: &[image::RgbaImage; 2]) -> Apart {
    let (mut sum, mut worst, mut blocks) = ([0.0; 3], 0.0_f64, 0.0);
    let mut times = 1.0_f64;
    for part in (0..400).map(|i| [i % 20 * 5, i / 20 * 5, i % 20 * 5 + 5, i / 20 * 5 + 5]) {
        let [a, b] = [a, b].map(|image| mean(image, part));
        for c in 0..3 {
            sum[c] += a[c] - b[c];
            worst = worst.max((a[c] - b[c]).abs());
            times = times.max((a[c].max(b[c]) + DIM) / (a[c].min(b[c]) + DIM));
        }
        blocks += 1.0;
    }
    Apart {
        bias: sum.map(|sum| sum / blocks),
        worst,
        times,
    }
}

/// Every level's two pictures are of the same light. What is allowed is what
/// the frame's grid of the air costs: a bank of fog stands a cell off its edges
/// (single blocks), and a layer in it stands at one distance (all of them).
/// `times`: how many times as bright a block may be in one as in the other,
/// where a picture is dark enough for a wrong light to pass as a small
/// difference. Every level is measured before any fails the test.
fn agree(
    screen: &Screen,
    camera: EditorCameraState,
    levels: impl IntoIterator<Item = (&'static str, Vec<Object>)>,
    times: Option<f64>,
) {
    let mut failures = Vec::new();
    for (name, objects) in levels {
        let apart = apart(&drawn_and_reference(screen, name, objects, camera));
        let found = format!(
            "{name}: {:.2?}, the farthest block {:.1}, of 255; {:.2} times as bright at most",
            apart.bias, apart.worst, apart.times
        );
        println!("{found}");
        if apart.bias.iter().any(|bias| bias.abs() > 4.0)
            || apart.worst > 15.0
            || times.is_some_and(|times| apart.times > times)
        {
            failures.push(found);
        }
    }
    assert!(
        failures.is_empty(),
        "drawn and traced are too far apart:\n{}",
        failures.join("\n")
    );
}

/// Every two media, each before the other and both in one place, hide and
/// show each other as the reference path tracer finds: they glow, and nothing
/// else lights them, so a picture is only what comes through what.
#[test]
fn the_media_show_through_each_other_as_light_does() {
    let _session = crate::session::session();
    let Some(screen) = screen() else { return };
    let camera = EditorCameraState {
        position: [0.0, 3.0, 14.0],
        yaw: 0.0,
        pitch: 0.0,
    };
    let [near, far, half] = [0.0, -9.0, -4.0].map(|z| [0.0, 3.0, z]);
    let levels = [
        (
            "fog_then_smoke",
            vec![glowing_fog(near), glowing_smoke(far)],
        ),
        (
            "smoke_then_fog",
            vec![glowing_smoke(near), glowing_fog(far)],
        ),
        ("fog_in_smoke", vec![glowing_smoke(near), glowing_fog(near)]),
        (
            "fog_part_in_smoke",
            vec![glowing_smoke(near), glowing_fog(half)],
        ),
    ];
    agree(&screen, camera, levels, None);
}

/// The clouds as a bank some 40 m thick, 30 m up, and nothing that lights them.
fn low_clouds() -> Object {
    let bank = AtmosphereComponent {
        clouds_enabled: true,
        cloud_bottom_km: 0.03,
        cloud_top_km: 0.07,
        cloud_coverage: 1.0,
        cloud_extinction_per_km: 600.0,
        cloud_weather_km: 0.4,
        cloud_shape_km: 0.1,
        cloud_detail_km: 0.02,
        cloud_wind: [0.0; 3],
        cloud_circulation: 0.0,
        cloud_storminess: 0.0,
        cloud_cirrus: 0.0,
        night_sky_enabled: false,
        night_cloud_light: 0.0,
        shooting_stars_enabled: false,
        ..Default::default()
    };
    let bank = serde_json::to_value(bank).expect("a component's values");
    Object::new("AtmosphereComponent", [0.0; 3], bank)
}

/// Clouds take from the smoke and the fog behind them what light crossing them
/// loses, and nothing from those before them. They scatter nothing here: drawn
/// clouds do not take the glow of other media, which the traced ones would.
#[test]
fn the_clouds_hide_what_lies_behind_them_as_light_does() {
    let _session = crate::session::session();
    let Some(screen) = screen() else { return };
    // Looking up through the bank.
    let camera = EditorCameraState {
        position: [0.0, 3.0, 40.0],
        yaw: 0.0,
        pitch: 1.0,
    };
    let above = [0.0, 95.0, -20.0];
    let below = [0.0, 20.0, 29.0];
    let large = |object: Object, scale: f32| Object {
        scale: [scale; 3],
        ..object
    };
    let levels = [
        ("smoke_over_clouds", large(glowing_smoke(above), 6.0)),
        ("smoke_under_clouds", glowing_smoke(below)),
        ("fog_over_clouds", large(glowing_fog(above), 6.0)),
        ("fog_under_clouds", glowing_fog(below)),
    ]
    .map(|(name, object)| {
        let mut clouds = low_clouds();
        clouds.properties["cloud_albedo"] = json!([0.0, 0.0, 0.0]);
        (name, vec![clouds, object])
    });
    agree(&screen, camera, levels, None);
}

/// `object` with no glow of its own, that scatters `albedo` of the light it takes.
fn pale(mut object: Object, albedo: f32) -> Object {
    object.properties["albedo"] = json!([albedo, albedo, albedo]);
    object.properties["emission"] = json!([0.0, 0.0, 0.0]);
    object
}

/// The sun. No tone curve is drawn: what it lights must stay below 1, white.
fn sun(intensity: f64) -> Object {
    let sun = json!({
        "general": { "light_type": "Directional" },
        "intensity": { "intensity": intensity },
    });
    Object {
        rotation: [-40.0, 30.0, 0.0],
        ..Object::new("LightComponent", [0.0, 500.0, 0.0], sun)
    }
}

/// A sky without clouds.
fn clear_sky() -> Object {
    let clear = json!({ "clouds_enabled": false });
    Object::new("AtmosphereComponent", [0.0; 3], clear)
}

/// Where the lit media are looked at from.
const LIT_CAMERA: EditorCameraState = EditorCameraState {
    position: [0.0, 3.0, 14.0],
    yaw: 0.0,
    pitch: 0.0,
};

/// Fog and smoke in the light of the sun and the sky, alone and each before
/// the other, are about as bright as the reference path tracer finds.
#[test]
fn the_media_are_lit_as_light_does() {
    let _session = crate::session::session();
    let Some(screen) = screen() else { return };
    let [near, far] = [0.0, -9.0].map(|z| [0.0, 3.0, z]);
    let levels = [
        ("lit_fog", vec![glowing_fog(near)]),
        ("lit_smoke", vec![glowing_smoke(near)]),
        (
            "lit_fog_then_smoke",
            vec![glowing_fog(near), glowing_smoke(far)],
        ),
        (
            "lit_smoke_then_fog",
            vec![glowing_smoke(near), glowing_fog(far)],
        ),
    ]
    .map(|(name, media)| {
        let mut objects = vec![sun(4.0), clear_sky()];
        objects.extend(media.into_iter().map(|medium| pale(medium, 0.9)));
        (name, objects)
    });
    agree(&screen, LIT_CAMERA, levels, Some(LIT_TIMES));
}

/// How bright one medium is drawn, of what the reference path tracer finds, by
/// what lights it and how much it scatters: where a difference comes from.
#[test]
#[ignore = "diagnostic: prints ratios"]
fn what_lights_the_media() {
    let _session = crate::session::session();
    let Some(screen) = screen() else { return };
    // The middle and the lower left blob of the smoke, and fog.
    let parts = [[45, 40, 55, 50], [37, 58, 41, 64]];
    for (medium, make) in [
        ("fog", glowing_fog as fn([f64; 3]) -> Object),
        ("smoke", glowing_smoke),
    ] {
        for albedo in [0.9, 0.3] {
            let lit = [
                ("sun", vec![sun(12.0)]),
                ("sun_and_sky", vec![sun(4.0), clear_sky()]),
            ];
            for (lights, mut objects) in lit {
                let name = format!("{medium}_{albedo}_{lights}");
                objects.push(pale(make([0.0, 3.0, 0.0]), albedo));
                let [drawn, reference] = drawn_and_reference(&screen, &name, objects, LIT_CAMERA);
                for part in parts {
                    let [drawn, reference] = [&drawn, &reference].map(|image| mean(image, part));
                    println!("{name} {part:?}: drawn {drawn:.1?}, traced {reference:.1?}");
                }
            }
        }
    }
}

/// What the media cost at 1920x1080, one more of them at a time.
#[test]
#[ignore = "diagnostic: prints GPU timings"]
fn what_the_media_cost() {
    let _session = crate::session::session();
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

/// Fog behind a low bank of clouds, as the media's debug views show it.
#[test]
#[ignore = "diagnostic: writes pictures"]
fn what_the_clouds_hide() {
    let _session = crate::session::session();
    let Some(screen) = screen() else { return };
    let camera = EditorCameraState {
        position: [0.0, 3.0, 40.0],
        yaw: 0.0,
        pitch: 1.0,
    };
    let far = || Object {
        scale: [6.0; 3],
        ..glowing_fog([0.0, 95.0, -20.0])
    };
    for (scene, lights) in [("dark", vec![]), ("sunlit", vec![sun(4.0)])] {
        let mut objects = vec![low_clouds(), far(), scene_light()];
        objects.extend(lights);
        let level = level(&objects);
        let mut renderer = stage(&level, camera);
        for (view, mode) in [
            ("picture", 0),
            ("light", 430),
            ("transmittance", 431),
            ("distances", 432),
            ("picture_later", 0),
        ] {
            renderer.editor_mailbox().set_viewport_debug_mode(mode);
            let image = screen.frame(&level, &mut renderer, &format!("clouds_{scene}_{view}"));
            println!(
                "{scene} {view}: low {:.1?}, high {:.1?}",
                mean(&image, [45, 70, 55, 80]),
                mean(&image, [45, 25, 55, 35]),
            );
        }
    }
}
