//! Lightning at night, in a frame of the whole engine: it lights the clouds and
//! what stands under them, and one sees its bolt.
//!
//! `SCREEN_DUMP_DIR` writes each frame it looks at as a PNG.

use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use glam::DVec3;
use installed_plugins::post_plugin::post_component::PostProcessVolumeComponent;
use pulsar_air::lightning::Flash;
use serde_json::{json, Value};
use sky_plugin::sky_component::{lightning, AtmosphereComponent, CloudStateSource, FlashSource};
use ui_level_editor::LevelEditorState;

mod common;

use common::screen::{compared, level, mean, screen_of_dry_land, stage, Object, Screen};

/// Enough for the frame's history to forget the time before.
const FRAMES: u32 = 60;
/// Parts of the picture, in hundredths: the clouds over where it strikes, and the
/// ground before the camera.
const CLOUDS: [u32; 4] = [35, 2, 65, 20];
const GROUND: [u32; 4] = [5, 75, 95, 98];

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

/// A plain with some towers on it, under a moon behind clouds.
fn plain() -> (LevelEditorState, HelioRenderer) {
    let stone = || matt([0.25, 0.24, 0.22]);
    // An eye that is used to the dark: 16 times as much as by day.
    let mut dark_eye = PostProcessVolumeComponent::default();
    dark_eye.unbound = true;
    dark_eye.overrides.override_exposure = true;
    dark_eye.settings.exposure_compensation = 4.0;
    let mut objects = vec![
        Object {
            rotation: [-50.0, 30.0, 0.0],
            ..Object::new(
                "LightComponent",
                [0.0, 500.0, 0.0],
                json!({
                    "general": { "light_type": "Directional" },
                    "intensity": { "intensity": 0.025 },
                }),
            )
        },
        Object::new(
            "AtmosphereComponent",
            [0.0; 3],
            json!({ "clouds_enabled": true, "cloud_coverage": 0.8 }),
        ),
        Object::new("PostProcessVolumeComponent", [0.0; 3], json!(dark_eye)),
        Object::block(
            [0.0, -0.5, 0.0],
            [4000.0, 1.0, 4000.0],
            matt([0.1, 0.12, 0.07]),
        ),
    ];
    for (x, z, height) in [
        (-14.0, -40.0, 18.0),
        (6.0, -60.0, 26.0),
        (22.0, -35.0, 12.0),
    ] {
        let size = [7.0, height as f32, 7.0];
        objects.push(Object::block([x, 0.5 * height, z], size, stone()));
    }
    let level = level(&objects);
    let camera = EditorCameraState {
        position: [0.0, 1.7, 0.0],
        yaw: 0.0,
        pitch: 0.15,
    };
    let renderer = stage(&level, camera);
    (level, renderer)
}

/// The level's sky, and its planet's radius in m.
fn sky_of(world: &pulsar_scenedb::World) -> (pulsar_scenedb::Entity, f64) {
    let mut skies = world.query::<&AtmosphereComponent>();
    let (sky, of) = skies.next().expect("a sky");
    (sky, f64::from(of.planet_radius_km) * 1000.0)
}

/// As many towers of storms as a sky can have, side by side over the plain.
fn storms(level: &LevelEditorState) {
    let mut world = level.scene.world_mut();
    let (sky, radius) = sky_of(&world);
    // `CloudStateRow`s: the sky's word, then a tower each.
    let mut rows = [[0u32; 8]; 48];
    let owner = sky.index() + 1;
    rows[0][5..7].copy_from_slice(&[owner, 1]);
    for (i, row) in rows[1..].iter_mut().enumerate() {
        let along = |cell: usize| (cell as f32 - 3.0) * 24.0;
        let height = (radius * 0.001) as f32 + 3.0;
        let tower = [along(i % 7), height, along(i / 7), 12.0, 0.0];
        row[..5].copy_from_slice(&tower.map(f32::to_bits));
        (row[5], row[7]) = (owner, 0.8f32.to_bits());
    }
    let mut words = [[0; 48]; 8];
    let flat = words.as_flattened_mut();
    flat.copy_from_slice(rows.as_flattened());
    world.insert(sky, CloudStateSource { words });
}

/// Shows the level's sky with `flashes`, as a game does in each of its frames.
fn strike(level: &LevelEditorState, flashes: &[Flash]) {
    let mut world = level.scene.world_mut();
    let (sky, radius) = sky_of(&world);
    // As water's lightning is.
    let colours = vec![[0.75, 0.84, 1.0]; flashes.len()];
    let rows = lightning::rows_of(flashes, &colours, DVec3::NEG_Y * radius);
    world.insert(sky, FlashSource::of(&rows));
    lightning::shine(&mut world, flashes, &colours);
}

fn flash() -> Flash {
    Flash {
        seed: 0x3a5d_9c41_77e2_1b06,
        age: 0.0,
        at: DVec3::new(300.0, 3_500.0, -3_300.0),
        ground: Some(DVec3::new(0.0, 0.0, -3_000.0)),
        strength: 1.0,
    }
}

#[test]
fn lightning_lights_the_clouds_and_the_ground() {
    let Some(screen) = screen_of_dry_land() else {
        return;
    };
    let draw = |screen: &Screen, name: &str, flashes: &[Flash]| {
        let (level, mut renderer) = plain();
        strike(&level, flashes);
        screen.frame_after(&level, &mut renderer, name, FRAMES)
    };
    let dark = draw(&screen, "night", &[]);
    let lit = draw(&screen, "lightning", &[flash()]);
    for (name, part) in [("clouds", CLOUDS), ("ground", GROUND)] {
        let [before, now] = [&dark, &lit].map(|image| mean(image, part).iter().sum::<f64>() / 3.0);
        eprintln!("the {name}: {before:.3} in the dark, {now:.3} by the flash");
        assert!(now > 1.2 * before, "the {name}: {now} after {before}");
    }
}

#[test]
#[ignore = "a measurement: run it on the graphics card it is for"]
fn what_a_storm_costs() {
    let Some(screen) = screen_of_dry_land() else {
        return;
    };
    let other = Flash {
        at: DVec3::new(-2_300.0, 3_500.0, -5_000.0),
        ground: None,
        ..flash()
    };
    let mut first = None;
    // The first again at the end: what it differs by then is noise.
    for (name, towers, flashes) in [
        ("no storm", false, vec![]),
        ("47 towers", true, vec![]),
        ("47 towers and a flash", true, vec![flash()]),
        ("47 towers and two flashes", true, vec![flash(), other]),
        ("no storm again", false, vec![]),
    ] {
        let (level, mut renderer) = plain();
        if towers {
            storms(&level);
        }
        strike(&level, &flashes);
        screen.frame_after(&level, &mut renderer, name, FRAMES);
        let costs = screen.costs(&level, &mut renderer, [1920, 1080]);
        let first = first.get_or_insert_with(|| costs.clone());
        eprintln!("{name}: {}", compared(&costs, first));
    }
}
