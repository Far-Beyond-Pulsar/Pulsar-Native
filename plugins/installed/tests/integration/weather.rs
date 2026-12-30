//! The weather of a level, for what neither draws nor computes it: the sky's
//! plugin computes it, the foliage's wind and the fog follow it, and a game asks
//! `pulsar_air` for both.

use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::runtime_level::RuntimeLevel;
use engine_backend::scene::{EditorConstructPump, SharedScene};
use fog_plugin::fog_component::weather::publish_weather;
use fog_plugin::fog_component::{GlobalFogComponent, OfWeather};
use glam::{DMat4, DQuat, DVec3, Vec3};
use helio_pass_volumetric_fog::weather::{WeatherRound, SIDE as WEATHER_SIDE};
use helio_pass_water_sim::WaterWaves;
use installed_plugins as _;
use lights_plugin::lights_component::LightComponent;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_scene_model::{attachments, hierarchy_transform};
use serde_json::json;
use sky_plugin::sky_component::{AtmosphereComponent, ClimateComponent, ClimateKind};
use voxel_plugin::voxel_component::{VoxelAir, VoxelTerrainComponent, VoxelTerrainLayersComponent};
use water_plugin::water_component::sea::{publish_waves, Raised, Sea};
use water_plugin::water_component::WaterVolumeComponent;

use crate::common::blueprint_game::{component, level, object, write};
use crate::common::session::session;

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

fn blows(scene: &SharedScene) -> Vec3 {
    let store = scene.read_traced();
    pulsar_air::wind(&store.world).expect("a wind").velocity
}

/// The weather where the game is seen from.
fn weather(scene: &SharedScene) -> Option<pulsar_air::weather::Weather> {
    let store = scene.read_traced();
    pulsar_air::weather::at(&store.world, DVec3::ZERO)
}

/// The global fogs of the level: its own, and what is made of the weather.
fn fogs(game: &TickLoop) -> (GlobalFogComponent, Vec<GlobalFogComponent>) {
    let store = game.scene_store.read_traced();
    let all = store.world.query::<&GlobalFogComponent>();
    let (made, mut own): (Vec<_>, Vec<_>) = all
        .map(|(_, fog)| fog.clone())
        .partition(|fog| matches!(fog.of_weather, Some(OfWeather::Made(_))));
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
    // There and further on, where there is more or less of it.
    let store = game.scene_store.read_traced();
    let round = publish_weather(&store.world, &mut Vec::new()).expect("its maps");
    let round = round.downcast::<WeatherRound>().expect("them");
    let mut dust = Vec::new();
    for away in [0.0, 4.0e3, 1.5e4, 2.4e4] {
        let place = DVec3::new(-0.6, 0.0, 0.8) * away;
        let takes = round.takes_at(place);
        let over = |fog: &GlobalFogComponent| {
            let Some(OfWeather::Made(amount)) = fog.of_weather else {
                unreachable!("all of them are made");
            };
            let takes = takes[amount as usize];
            assert!(takes <= fog.medium.extinction, "{fog:?} takes {takes}");
            takes / fog.medium.height_falloff
        };
        let near = pulsar_air::weather::at(&store.world, place).expect("weather");
        let there: f32 = made.iter().map(over).sum();
        // Its points are a km apart, and the edge of a cloud may be between two.
        let off = (there - near.dims).abs();
        assert!(off <= 0.1 * near.dims + 0.02, "{there} of {near:?}");
        dust.push(there);
    }
    println!("dust takes {dust:?} of the light from above: {near:?}");
}

/// The weather stays as it is, and the fog has the time to become that.
fn stands_still(game: &mut TickLoop) {
    {
        let mut store = game.scene_store.write_traced();
        let world = &mut store.world;
        let sky = world
            .query::<&AtmosphereComponent>()
            .next()
            .expect("a sky")
            .0;
        world
            .get_mut::<AtmosphereComponent>(sky)
            .expect("it")
            .weather_speed = 1.0e-3;
    }
    for _ in 0..200 {
        game.tick_once();
    }
}

/// Plays until there is weather, and a second more.
fn play(game: &mut TickLoop) {
    let began = Instant::now();
    game.tick_once();
    assert_eq!(blows(&game.scene_store), OWN_WIND, "until there is weather");
    let mut left = 70;
    while left > 0 {
        assert!(
            began.elapsed() < Duration::from_secs(90),
            "no weather comes"
        );
        game.tick_once();
        left -= u32::from(weather(&game.scene_store).is_some());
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
    planet_at(folder, layers, (kind, sea), 0.0)
}

/// One whose middle is at this height in the world. It has a fog that follows the
/// weather.
fn planet_at(
    folder: &std::path::Path,
    layers: VoxelTerrainLayersComponent,
    (kind, sea): (&str, f64),
    middle: f64,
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
        "fog": [component("GlobalFogComponent", json!({
            "mode": "HeightBased", "extinction": OWN_HAZE, "follows_weather": true,
            "planet_center": [0.0, middle, 0.0], "planet_radius": RADIUS,
        }))],
    });
    let objects = vec![
        object("planet", middle),
        object("sun", 0.0),
        object("fog", 0.0),
    ];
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
    let _session = session();
    the_wind_and_the_fog_are_the_weathers_where_they_follow_it();
    no_dust_rises_from_a_sea();
    rain_wets_the_land_and_snow_lies_where_it_is_cold();
    mist_lies_on_a_planets_own_land();
    the_waves_are_those_that_the_wind_raises_on_each_water();
    a_level_that_is_edited_shows_the_weather_that_a_game_begins_with();
}

/// Nobody plays, and the wind, the fog and the sea are the weather's: once, and
/// then the level is at rest until something in it changes.
fn a_level_that_is_edited_shows_the_weather_that_a_game_begins_with() {
    let folder = tempfile::tempdir().expect("a folder");
    wet(folder.path());
    pulsar_content::set_current(Some(ContentRoot::project(folder.path())));
    let mut store = engine_backend::scene::new_scene();
    RuntimeLevel::load_into(&folder.path().join("a.level"), &mut store.world).expect("a level");
    let scene: SharedScene = Arc::new(parking_lot::RwLock::new(store));
    let pump = EditorConstructPump::new();
    let revision = || scene.read_traced().world.revision();
    // Frames until nothing is written for longer than anything waits.
    let settle = || {
        let began = Instant::now();
        let (mut last, mut since) = (revision(), Instant::now());
        while weather(&scene).is_none() || since.elapsed() < Duration::from_secs(3) {
            assert!(began.elapsed() < Duration::from_secs(90), "it never rests");
            pump.pump(&scene);
            if revision() != last {
                (last, since) = (revision(), Instant::now());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let is_the_weathers = || {
        let near = weather(&scene).expect("weather");
        let off = (blows(&scene) - near.wind).length();
        assert!(off < 1.0e-3, "{off} m/s off {near:?}");
        assert_ne!(blows(&scene), OWN_WIND);
        let all = seas(&scene);
        assert!(matches!(all[..], [(1.0, _), _]), "{all:?}");
        let store = scene.read_traced();
        let round = publish_weather(&store.world, &mut Vec::new()).expect("its fog");
        assert!(round.downcast::<WeatherRound>().is_ok());
        near
    };
    settle();
    let first = is_the_weathers();

    // Another climate is other weather, with all that follows it.
    {
        let mut store = scene.write_traced();
        let sky = store
            .world
            .query::<&ClimateComponent>()
            .next()
            .expect("a climate")
            .0;
        let mut climate = store.world.get_mut::<ClimateComponent>(sky).unwrap();
        climate.kind = ClimateKind::Desert;
    }
    settle();
    let then = is_the_weathers();
    assert!(
        then.warmth < first.warmth - 10.0,
        "{first:?}, then {then:?}"
    );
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
    // The mean of a day is the same at every hour, and that of its hours.
    for place in 0..places().len() {
        let day = hours[0][place].day_warmth;
        let of_hours = hours.iter().map(|hour| hour[place].warmth).sum::<f32>() / 8.0;
        assert!((of_hours - day).abs() < 1.0, "{of_hours} K and {day} K");
        assert!(hours
            .iter()
            .all(|hour| (hour[place].day_warmth - day).abs() < 0.5));
    }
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
    // It asks once a second, and the weather goes ten minutes on in that: it
    // is the weather's as it asks, and behind it until it asks again.
    let mut near = weather(&game.scene_store).expect("weather");
    let mut off = (blows(&game.scene_store) - near.wind).length();
    for _ in 0..90 {
        if off < 0.5 {
            break;
        }
        game.tick_once();
        near = weather(&game.scene_store).expect("weather");
        off = (blows(&game.scene_store) - near.wind).length();
    }
    assert!(off < 0.5, "{off} m/s off {near:?}");
    assert_ne!(blows(&game.scene_store), OWN_WIND);
    // A desert like Mars: cold, dry, and dust in the air.
    assert!((180.0..260.0).contains(&near.warmth), "{near:?}");
    assert_eq!((near.rain, near.snow), (0.0, 0.0));
    assert!(near.dust >= 0.0 && near.settles >= 0.0);
    assert_eq!(near.damp, 0.0);
    stands_still(&mut game);
    is_the_weathers(&game, &weather(&game.scene_store).expect("weather"));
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
    assert_eq!(blows(&game.scene_store), OWN_WIND);
    let (own, made) = fogs(&game);
    assert_eq!((own.of_weather, made.len()), (None, 0));
}

/// The sea of each water that follows the weather, by how high its waves are of
/// the level's highest.
fn seas(scene: &SharedScene) -> Vec<(f32, Sea)> {
    let store = scene.read_traced();
    let all = store.world.query::<(&WaterVolumeComponent, &Raised)>();
    let mut seas: Vec<_> = all
        .map(|(_, (water, raised))| (water.share.expect("a share"), raised.sea))
        .collect();
    seas.sort_by(|a, b| b.0.total_cmp(&a.0));
    seas
}

/// A level with weather over a sea, a pond, and a sea with waves of its own.
fn wet(folder: &std::path::Path) {
    let water = |of: serde_json::Value| component("WaterVolumeComponent", of);
    let components = json!({
        "sky": [
            component("AtmosphereComponent", json!({
                "clouds_enabled": true, "cloud_coverage": 0.5, "weather_speed": 600.0,
            })),
            component("ClimateComponent", json!({ "kind": "Earth" })),
        ],
        "wind": [component("WindComponent", json!({
            "direction": OWN_WIND.to_array(), "speed": OWN_WIND.length(),
            "follows_weather": true,
        }))],
        "fog": [component("GlobalFogComponent", json!({
            "mode": "HeightBased", "extinction": OWN_HAZE, "follows_weather": true,
        }))],
        "sea": [water(json!({ "bounded": false }))],
        "pond": [water(json!({ "bounded": true, "size": [100.0, 8.0, 100.0] }))],
        "own": [water(json!({ "bounded": false, "follows_weather": false }))],
    });
    let objects = ["sky", "wind", "fog", "sea", "pond", "own"].map(|name| object(name, 0.0));
    write(
        &folder.join("a.level"),
        &level(objects.to_vec(), components, json!({})),
    );
}

fn the_waves_are_those_that_the_wind_raises_on_each_water() {
    let folder = tempfile::tempdir().expect("a folder");
    wet(folder.path());
    let mut game = begin(folder.path());
    game.tick_once();
    assert!(seas(&game.scene_store).is_empty(), "until there is weather");
    let began = Instant::now();
    while weather(&game.scene_store).is_none() {
        assert!(began.elapsed() < Duration::from_secs(90), "no weather");
        game.tick_once();
        std::thread::sleep(Duration::from_millis(1));
    }
    // A day of the weather.
    for _ in 0..(24.0 * 3600.0 / 600.0 / HEADLESS_STEP.as_secs_f64()) as u32 {
        game.tick_once();
    }
    let wind = blows(&game.scene_store).as_dvec3();
    let all = seas(&game.scene_store);
    println!("{wind}: {all:?}");
    let [(1.0, sea), (share, pond)] = all[..] else {
        panic!("{all:?}");
    };
    // The pond has no more than its wind raises over its width, at once. The
    // sea has the last hours in it.
    let raised = Sea::raised(wind, 100.0);
    let off = (pond.height() / raised.height() - 1.0).abs();
    assert!(off < 0.5, "{raised:?}");
    assert!((f64::from(share) - pond.height() / sea.height()).abs() < 0.02);
    assert!(sea.height() > 5.0 * pond.height());
    assert!(sea.wind.toward.dot(wind.normalize()) > 0.7);

    // What the pass that draws them reads.
    let store = game.scene_store.read_traced();
    let waves = publish_waves(&store.world, &mut Vec::new()).expect("waves");
    let waves = waves.downcast::<WaterWaves>().expect("them");
    let [wind, swell] = waves.trains.expect("those of the weather");
    let height = f64::from(wind.height.hypot(swell.height));
    assert!((height / sea.height() - 1.0).abs() < 1.0e-3, "{waves:?}");
}

/// The fog knows the hills round who is seen from: its map of them is the
/// terrain's own ground, and the low land is under it but in the valleys.
fn mist_lies_on_a_planets_own_land() {
    let folder = tempfile::tempdir().expect("a folder");
    let green = VoxelTerrainLayersComponent::earth();
    // The world's middle is a km over the planet's radius.
    let middle = -RADIUS - 1000.0;
    let mut game = planet_at(folder.path(), green, ("Earth", -2.0e4), middle);
    let began = Instant::now();
    let round = loop {
        assert!(
            began.elapsed() < Duration::from_secs(240),
            "no weather comes"
        );
        game.tick_once();
        std::thread::sleep(Duration::from_millis(1));
        let mut store = game.scene_store.write_traced();
        pulsar_world_registry::install_scene_subsystems(&mut store);
        store.simulate();
        let round = publish_weather(&store.world, &mut Vec::new());
        let round = round.and_then(|round| round.downcast::<WeatherRound>().ok());
        // The ground is all one height until it is known.
        let hilly = |round: &Arc<WeatherRound>| round.ground.iter().any(|at| at.x != 0.0);
        if let Some(round) = round.filter(hilly) {
            break round;
        }
    };
    let store = game.scene_store.read_traced();
    let (_, terrain) = pulsar_solids::sources(&store.world)
        .into_iter()
        .find(|(_, placed)| placed.source.ball().is_some())
        .expect("the planet");
    let frame = terrain.source.frame().expect("where it is");
    let middle = DVec3::Y * middle;
    let (mut off, mut spread) = (0.0f64, 0.0f64);
    let mut under = 0;
    let points: Vec<usize> = (0..WEATHER_SIDE * WEATHER_SIDE).step_by(37).collect();
    for index in &points {
        let at = [index % WEATHER_SIDE, index / WEATHER_SIDE];
        // Back from the map to the world.
        let [a, b] = round.ground_at.ways;
        let by = [0, 1].map(|k| at[k] as f64 - round.ground_at.at[k]);
        let place = round.ground_at.anchor
            + a / a.length_squared() * by[0]
            + b / b.length_squared() * by[1];
        let up = (place - middle).normalize();
        let ray = pulsar_solids::Ray {
            from: middle + up * (RADIUS + 2.0e4),
            way: -up,
            reach: 4.0e4,
        };
        let met = terrain.source.raycast(&ray.seen_from(&frame));
        let height = 2.0e4 - met.expect("ground").distance;
        let [ground, low] = round.ground[*index].truncate().truncate().to_array();
        off += (height - f64::from(round.over + ground)).powi(2);
        spread += f64::from(ground).powi(2);
        under += usize::from(low < ground);
    }
    let count = points.len() as f64;
    let (off, spread) = ((off / count).sqrt(), (spread / count).sqrt());
    println!("ground {off} m off, hills of {spread} m, {under} of {count} over the low land");
    assert!(off < 0.1 * spread, "{off} m off, hills of {spread} m");
    assert!(under as f64 > 0.6 * count, "{under} of {count}");
}
