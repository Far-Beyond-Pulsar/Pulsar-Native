//! The weather of a level, for what neither draws nor computes it: the sky's
//! plugin computes it, the foliage's wind follows it, and a game asks
//! `pulsar_air` for both.

use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use glam::{DVec3, Vec3};
use installed_plugins as _;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use serde_json::json;
use voxel_plugin::voxel_component::{VoxelAir, VoxelTerrainComponent, VoxelTerrainLayersComponent};

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{component, level, object, write};

const OWN_WIND: Vec3 = Vec3::new(2.0, 0.0, 0.0);
/// The radius of the dry planet, m.
const SANDY: f64 = 3.0e6;

/// A level with a sky whose weather goes 600 times as fast as Earth's, and a
/// wind, that `follows` it or not.
fn windy(folder: &std::path::Path, follows: bool) -> TickLoop {
    let components = json!({
        "sky": [
            component("AtmosphereComponent", json!({
                "clouds_enabled": true, "cloud_coverage": 0.5, "weather_speed": 600.0,
            })),
            component("ClimateComponent", json!({ "kind": "Desert" })),
        ],
        "wind": [component("WindComponent", json!({
            "direction": OWN_WIND.to_array(), "speed": OWN_WIND.length(),
            "follows_weather": follows,
        }))],
    });
    let objects = vec![object("sky", 0.0), object("wind", 0.0)];
    write(
        &folder.join("a.level"),
        &level(objects, components, json!({})),
    );
    begin(folder)
}

/// The level in `folder`, about to be played.
fn begin(folder: &std::path::Path) -> TickLoop {
    pulsar_content::set_current(Some(ContentRoot::project(folder)));
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.set_blocking_level_loads(true);
    game.request_level("a.level");
    game
}

fn blows(game: &TickLoop) -> Vec3 {
    let store = game.scene_store.read_traced();
    pulsar_air::wind(&store.world).expect("a wind").velocity
}

/// The weather where the game is seen from.
fn weather(game: &TickLoop) -> Option<pulsar_air::weather::Weather> {
    let store = game.scene_store.read_traced();
    pulsar_air::weather::at(&store.world, DVec3::ZERO)
}

/// Plays until there is weather, and a second more.
fn play(game: &mut TickLoop) {
    let began = Instant::now();
    game.tick_once();
    assert_eq!(blows(game), OWN_WIND, "until there is weather");
    let mut left = 70;
    while left > 0 {
        assert!(
            began.elapsed() < Duration::from_secs(90),
            "no weather comes"
        );
        game.tick_once();
        left -= u32::from(weather(game).is_some());
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A dry planet with a thin air whose wind lifts its sand, and a sea on it that
/// is `sea` metres high.
fn sandy(folder: &std::path::Path, sea: f64) -> TickLoop {
    let sky = json!({
        "placement": "PlanetAtOwner", "planet_radius_km": SANDY / 1000.0,
        "clouds_enabled": true, "cloud_coverage": 0.5, "weather_speed": 600.0,
    });
    let mut ground = VoxelTerrainComponent::planet(SANDY);
    ground.gravity = 3.7;
    // The sky is this test's own.
    ground.air = VoxelAir::Custom;
    let components = json!({
        "planet": [
            component("VoxelTerrainComponent", json!(ground)),
            component("VoxelTerrainLayersComponent", json!(VoxelTerrainLayersComponent::desert())),
            component("AtmosphereComponent", sky),
            component("ClimateComponent", json!({ "kind": "Desert" })),
            component("WaterVolumeComponent", json!({
                "bounded": false, "surface_height_offset": sea,
            })),
        ],
    });
    write(
        &folder.join("a.level"),
        &level(vec![object("planet", 0.0)], components, json!({})),
    );
    begin(folder)
}

/// kg/m² of dust over places all round the planet, once its weather is there.
fn dust(game: &mut TickLoop) -> f32 {
    let began = Instant::now();
    let places: Vec<DVec3> = (0..400)
        .map(|i| {
            let (y, a) = ((f64::from(i) + 0.5) / 200.0 - 1.0, f64::from(i) * 2.399_963);
            let across = (1.0 - y * y).sqrt();
            DVec3::new(across * a.cos(), y, across * a.sin()) * SANDY
        })
        .collect();
    let mut near = Vec::new();
    while near.iter().all(Option::is_none) {
        assert!(
            began.elapsed() < Duration::from_secs(240),
            "no weather comes"
        );
        game.tick_once();
        std::thread::sleep(Duration::from_millis(1));
        near.clear();
        // As a game that draws and a dedicated server do: it builds the terrain.
        let mut store = game.scene_store.write_traced();
        pulsar_world_registry::install_scene_subsystems(&mut store);
        store.simulate();
        pulsar_air::weather::at_all(&store.world, &places, &mut near);
    }
    let all = near.iter().map(|near| near.expect("weather all over").dust);
    let dust = all.sum::<f32>() / places.len() as f32;
    println!("{dust} kg/m2 after {:?}", began.elapsed());
    dust
}

/// One test: the installed content is the process's.
#[test]
fn a_level_has_the_weather_of_its_wind_and_of_its_ground() {
    the_wind_of_a_level_is_the_weathers_where_it_follows_it();
    no_dust_rises_from_a_sea();
}

/// The weather asks the terrain for its ground and the water for its sea, and
/// neither knows of it.
fn no_dust_rises_from_a_sea() {
    let folder = tempfile::tempdir().expect("a folder");
    let dry = dust(&mut sandy(folder.path(), -2.0e4));
    let wet = dust(&mut sandy(folder.path(), 2.0e4));
    assert!(dry > 1e-4, "{dry} kg/m² of dust over sand");
    assert!(
        wet < 0.01 * dry,
        "{wet} kg/m² of dust over a sea, {dry} over sand"
    );
}

fn the_wind_of_a_level_is_the_weathers_where_it_follows_it() {
    let folder = tempfile::tempdir().expect("a folder");
    let mut game = windy(folder.path(), true);
    play(&mut game);
    let near = weather(&game).expect("weather");
    // It asks once a second, and the weather goes ten minutes on in that.
    let off = (blows(&game) - near.wind).length();
    assert!(off < 0.5, "{off} m/s off {near:?}");
    assert_ne!(blows(&game), OWN_WIND);
    // A desert like Mars: cold, dry, and dust in the air.
    assert!((180.0..260.0).contains(&near.warmth), "{near:?}");
    assert_eq!((near.rain, near.snow), (0.0, 0.0));
    assert!(near.dust >= 0.0 && near.settles >= 0.0);
    // Its gusts go as much faster as it blows harder.
    {
        let store = game.scene_store.read_traced();
        let wind = pulsar_air::wind(&store.world).unwrap();
        let faster = wind.velocity.length() / OWN_WIND.length();
        assert!(
            (wind.gust_frequency / 0.25 - faster).abs() < 1e-3,
            "{wind:?}"
        );
    }
    drop(game);

    let folder = tempfile::tempdir().expect("a folder");
    let mut game = windy(folder.path(), false);
    play(&mut game);
    assert_eq!(blows(&game), OWN_WIND);
}
