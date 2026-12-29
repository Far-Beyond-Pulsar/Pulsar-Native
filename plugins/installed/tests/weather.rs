//! The weather of a level, for what neither draws nor computes it: the sky's
//! plugin computes it, the foliage's wind and the fog follow it, and a game asks
//! `pulsar_air` for both.

use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use fog_plugin::fog_component::{GlobalFogComponent, OfWeather};
use glam::{DMat4, DQuat, DVec3, Vec3};
use installed_plugins as _;
use lights_plugin::lights_component::LightComponent;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_scene_model::{attachments, hierarchy_transform};
use serde_json::json;
use voxel_plugin::voxel_component::{VoxelAir, VoxelTerrainComponent, VoxelTerrainLayersComponent};

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{component, level, object, write};

const OWN_WIND: Vec3 = Vec3::new(2.0, 0.0, 0.0);
/// How much of the light the level's own haze takes in a metre.
const OWN_HAZE: f32 = 1.0e-4;
/// The radius of the planets with ground, m.
const RADIUS: f64 = 3.0e6;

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
        "fog": [component("GlobalFogComponent", json!({
            "mode": "HeightBased", "extinction": OWN_HAZE, "follows_weather": follows,
        }))],
    });
    let objects = vec![object("sky", 0.0), object("wind", 0.0), object("fog", 0.0)];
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

/// The global fogs of the level: its own, and what is made of the weather.
fn fogs(game: &TickLoop) -> (GlobalFogComponent, Vec<GlobalFogComponent>) {
    let store = game.scene_store.read_traced();
    let all = store.world.query::<&GlobalFogComponent>();
    let (made, mut own): (Vec<_>, Vec<_>) = all
        .map(|(_, fog)| fog.clone())
        .partition(|fog| fog.of_weather == Some(OfWeather::Made));
    assert_eq!(own.len(), 1);
    (own.remove(0), made)
}

/// The fog is as thick as the air is damp, and all the dust that is over the
/// place is in it.
fn is_the_weathers(game: &TickLoop, near: &pulsar_air::weather::Weather) {
    let (own, made) = fogs(game);
    assert_eq!(own.medium.extinction, OWN_HAZE, "what is saved");
    let Some(OfWeather::Grown(by)) = own.of_weather else {
        panic!("{own:?} does not follow the weather");
    };
    assert!((0.5..0.7).contains(&by), "{by} times the haze in dry air");
    let over = |fog: &GlobalFogComponent| fog.medium.extinction / fog.medium.height_falloff;
    let dust: f32 = made.iter().map(over).sum();
    println!("dust takes {dust} of the light over the place: {near:?}");
    // It asks twice a second.
    let off = (dust - near.dims).abs();
    assert!(off <= 0.1 * near.dims + 1.0e-3, "{dust} of {near:?}");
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

/// A planet with the ground of `layers` under a climate of a `kind`, and a sea
/// on it that is `sea` metres high.
fn planet(
    folder: &std::path::Path,
    layers: VoxelTerrainLayersComponent,
    kind: &str,
    sea: f64,
) -> TickLoop {
    let sky = json!({
        "placement": "PlanetAtOwner", "planet_radius_km": RADIUS / 1000.0,
        "clouds_enabled": true, "cloud_coverage": 0.5, "weather_speed": 600.0,
        "cloud_pole": [0.0, 1.0, 0.0],
    });
    let mut ground = VoxelTerrainComponent::planet(RADIUS);
    ground.gravity = 3.7;
    // The sky is this test's own.
    ground.air = VoxelAir::Custom;
    let components = json!({
        "planet": [
            component("VoxelTerrainComponent", json!(ground)),
            component("VoxelTerrainLayersComponent", json!(layers)),
            component("AtmosphereComponent", sky),
            component("ClimateComponent", json!({ "kind": kind })),
            component("WaterVolumeComponent", json!({
                "bounded": false, "surface_height_offset": sea,
            })),
        ],
        "sun": [component("LightComponent", json!({
            "general": { "light_type": "Directional" },
        }))],
    });
    let objects = vec![object("planet", 0.0), object("sun", 0.0)];
    write(
        &folder.join("a.level"),
        &level(objects, components, json!({})),
    );
    begin(folder)
}

/// Places all round the planet from its south to its north.
fn places() -> Vec<DVec3> {
    (0..400)
        .map(|i| {
            let (y, a) = ((f64::from(i) + 0.5) / 200.0 - 1.0, f64::from(i) * 2.399_963);
            let across = (1.0 - y * y).sqrt();
            DVec3::new(across * a.cos(), y, across * a.sin()) * RADIUS
        })
        .collect()
}

/// The weather of those, once it is there.
fn all_round(game: &mut TickLoop) -> Vec<pulsar_air::weather::Weather> {
    let began = Instant::now();
    let places = places();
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
    println!("weather after {:?}", began.elapsed());
    near.into_iter()
        .map(|near| near.expect("weather all over"))
        .collect()
}

/// The mean of a value over some of them.
fn mean(
    all: &[pulsar_air::weather::Weather],
    of: impl Fn(&pulsar_air::weather::Weather) -> f32,
) -> f32 {
    all.iter().map(of).sum::<f32>() / all.len() as f32
}

/// One test: the installed content is the process's.
#[test]
fn a_level_has_the_weather_of_its_wind_and_of_its_ground() {
    the_wind_and_the_fog_are_the_weathers_where_they_follow_it();
    no_dust_rises_from_a_sea();
    rain_wets_the_land_and_snow_lies_where_it_is_cold();
}

/// The weather asks the terrain for its ground and the water for its sea, and
/// neither knows of it.
fn no_dust_rises_from_a_sea() {
    let folder = tempfile::tempdir().expect("a folder");
    let dust = |sea| {
        let sand = VoxelTerrainLayersComponent::desert();
        let all = all_round(&mut planet(folder.path(), sand, "Desert", sea));
        // There is no water in it to wet the sand.
        assert!(all
            .iter()
            .all(|near| near.soaked == 0.0 && near.lies == 0.0));
        mean(&all, |near| near.dust)
    };
    let (dry, wet) = (dust(-2.0e4), dust(2.0e4));
    assert!(dry > 1e-4, "{dry} kg/m² of dust over sand");
    assert!(
        wet < 0.01 * dry,
        "{wet} kg/m² of dust over a sea, {dry} over sand"
    );
}

/// What the weather left on the ground before the game began.
fn rain_wets_the_land_and_snow_lies_where_it_is_cold() {
    let folder = tempfile::tempdir().expect("a folder");
    let green = VoxelTerrainLayersComponent::earth();
    let mut game = planet(folder.path(), green, "Earth", 0.0);
    let all = all_round(&mut game);
    the_light_that_is_the_sun_tells_the_hour(&mut game);
    assert!(all.iter().all(|near| (0.0..=1.0).contains(&near.soaked)));
    let damp = mean(&all, |near| near.damp);
    assert!((0.4..0.95).contains(&damp), "{damp}: Earth's air is damp");
    let wettest = all.iter().map(|near| near.soaked).fold(0.0, f32::max);
    assert!(wettest > 0.3, "{wettest}");
    let tenth = all.len() / 10;
    let poles = [&all[..tenth], &all[all.len() - tenth..]].concat();
    let tropics = &all[4 * tenth..6 * tenth];
    let (cold, warm) = (mean(&poles, |n| n.lies), mean(tropics, |n| n.lies));
    println!("{wettest} of the top is wet, snow: {cold} and {warm} kg/m²");
    assert!(cold > 1.0 && warm < 0.1 * cold, "{cold} and {warm} kg/m²");
}

/// The light of the level is turned, and with it goes the day: the land is warm
/// after noon and has mist at dawn. The sea stays as it is.
fn the_light_that_is_the_sun_tells_the_hour(game: &mut TickLoop) {
    // Eight places of the sun round the equator, from +x to +z.
    let sun = |i: u32| {
        let (sine, cosine) = (f64::from(i) * std::f64::consts::FRAC_PI_4).sin_cos();
        DVec3::new(cosine, 0.0, sine)
    };
    let east = |at: DVec3| at.x.atan2(at.z).to_degrees();
    let mut with_sun = |toward: DVec3| {
        {
            let store = game.scene_store.write_traced();
            let (light, _) = store
                .world
                .query::<&LightComponent>()
                .next()
                .expect("a light");
            let object = attachments::owner_of(&store.world, light).expect("its object");
            let mut pose = hierarchy_transform::world_transform_of(&store.world, object).unwrap();
            // It shines down its object.
            let turned = DQuat::from_rotation_arc(DVec3::Y, toward);
            pose.rotation = hierarchy_transform::from_matrix(DMat4::from_quat(turned)).rotation;
            hierarchy_transform::set_world_transform(&store.world, object, pose);
            let sun = pulsar_air::sun::toward(&store.world)
                .expect("a sun")
                .as_dvec3();
            assert!(sun.distance(toward) < 1.0e-3, "{sun} is not {toward}");
        }
        game.tick_once();
        let store = game.scene_store.read_traced();
        let mut near = Vec::new();
        pulsar_air::weather::at_all(&store.world, &places(), &mut near);
        near.into_iter()
            .map(|near| near.expect("weather"))
            .collect::<Vec<_>>()
    };
    let hours: Vec<_> = (0..8).map(|i| with_sun(sun(i))).collect();
    let range = |place: usize| {
        let warmth = hours.iter().map(|all| all[place].warmth);
        warmth.clone().fold(0.0, f32::max) - warmth.fold(1.0e3, f32::min)
    };
    let ranges: Vec<f32> = (0..400).map(range).collect();
    let most = ranges.iter().copied().fold(0.0, f32::max);
    let still = ranges.iter().filter(|range| **range < 0.5).count();
    println!("{most} K from night to day on land, {still} of 400 places have none");
    assert!((8.0..20.0).contains(&most), "{most} K");
    // Where that is most, it is warmest some way past noon.
    let place = (0..400)
        .max_by(|a, b| ranges[*a].total_cmp(&ranges[*b]))
        .unwrap();
    let hour = |i: u32| {
        let past_noon = east(places()[place]) - east(sun(i));
        (12.0 + past_noon / 15.0).rem_euclid(24.0)
    };
    let at = |better: fn(f32, f32) -> bool| {
        let warmth = |i: u32| hours[i as usize][place].warmth;
        (0..8)
            .reduce(|a, b| if better(warmth(b), warmth(a)) { b } else { a })
            .map(hour)
            .unwrap()
    };
    let (warmest, coldest) = (at(|b, a| b > a), at(|b, a| b < a));
    assert!((12.0..17.0).contains(&warmest), "warmest at {warmest}");
    assert!((2.0..8.0).contains(&coldest), "coldest at {coldest}");
    // Mist that one sees is there in the dark or at dawn, if anywhere.
    for (i, all) in (0..).zip(&hours) {
        for (near, at) in all.iter().zip(places()) {
            assert!(
                near.mist < 2.0e-5 || at.normalize().dot(sun(i)) < 0.3,
                "{near:?}"
            );
        }
    }
    let misty = |all: &Vec<pulsar_air::weather::Weather>| {
        all.iter().filter(|near| near.mist > 2.0e-5).count()
    };
    println!(
        "places with mist: {:?}",
        hours.iter().map(misty).collect::<Vec<_>>()
    );
    assert!(hours.iter().map(misty).sum::<usize>() > 0);
}

fn the_wind_and_the_fog_are_the_weathers_where_they_follow_it() {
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
    assert_eq!(near.damp, 0.0);
    is_the_weathers(&game, &near);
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
    let (own, made) = fogs(&game);
    assert_eq!((own.of_weather, made.len()), (None, 0));
}
