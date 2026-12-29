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

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{component, level, object, write};

const OWN_WIND: Vec3 = Vec3::new(2.0, 0.0, 0.0);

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

/// One test: the installed content is the process's.
#[test]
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
