//! Things that float ride the waves, and the players of a game have the server's.

use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::{SceneWorldExt as _, SpawnObject, Transform};
use glam::DVec3;
use installed_plugins::character_plugin::CHARACTER_CLASS_NAME;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_liquids::Liquids;
use pulsar_scene_model::attachments::NewInstance;
use pulsar_scene_model::hierarchy_transform;
use pulsar_scenedb::World;
use pulsar_world_registry::{place_component, ComponentPayload};
use serde_json::json;
use water_plugin::water_component::sea::Raised;

use crate::common::blueprint_game::{component, level, object, write};
use crate::common::session::session;

/// An ocean with a crate and a wide raft on it, and weather over it or not.
fn write_level(folder: &std::path::Path, has_weather: bool) {
    let floats = |half: [f64; 3], mass: f64| {
        json!([
            component("RigidBodyComponent", json!({ "mass": mass })),
            component("ColliderComponent", json!({ "half_extents": half })),
            component(
                "ReplicationComponent",
                json!({ "replicated": true, "seen_by": "Everyone" })
            ),
        ])
    };
    let mut components = json!({
        "sea": [component("WaterVolumeComponent", json!({
            "bounded": false, "wave_amplitude": 0.1, "follows_weather": has_weather,
        }))],
        "crate": floats([0.5, 0.5, 0.5], 500.0),
        "raft": floats([3.0, 0.25, 3.0], 9000.0),
    });
    if has_weather {
        components["sky"] = json!([
            component(
                "AtmosphereComponent",
                json!({
                    "clouds_enabled": true, "cloud_coverage": 0.5, "weather_speed": 600.0,
                })
            ),
            component("ClimateComponent", json!({ "kind": "Earth" })),
        ]);
        components["wind"] = json!([component(
            "WindComponent",
            json!({ "direction": [1.0, 0.0, 0.0], "speed": 9.0, "follows_weather": true })
        )]);
    }
    let mut objects = Vec::new();
    for id in components.as_object().expect("objects").keys() {
        let mut object = object(id, 0.0);
        if id == "raft" {
            object["transform"]["position"] = json!([40.0, 0.0, 25.0]);
        }
        objects.push(object);
    }
    let level = level(objects, components, json!({}));
    write(&folder.join("a.level"), &level);
}

fn game() -> TickLoop {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.set_blocking_level_loads(true);
    game
}

fn surface(world: &World, at: DVec3) -> Option<f64> {
    Some(at.y + Liquids::with_waves(world).at(at)?.depth)
}

fn place(world: &World, id: &str) -> Option<DVec3> {
    let object = world.entity_for(id)?;
    let at = hierarchy_transform::world_matrix_of(world, object)?;
    Some(at.w_axis.truncate())
}

/// All stay as deep in the water, and its surface goes up and down.
#[test]
fn what_floats_goes_up_and_down_with_the_waves() {
    let _session = session();
    let folder = tempfile::tempdir().expect("a folder");
    write_level(folder.path(), false);
    pulsar_content::set_current(Some(ContentRoot::project(folder.path())));
    let mut game = game();
    game.request_level("a.level");
    game.tick_once();
    {
        let mut store = game.scene_store.write_traced();
        let world = &mut store.world;
        let swimmer = world.spawn_object(SpawnObject::new("swimmer").with_id("swimmer"));
        let swimmer = swimmer.expect("an object");
        let mut at = world.get_mut::<Transform>(swimmer).expect("a place");
        at.get_mut().position = [-30.0, 0.0, 10.0];
        drop(at);
        let class = NewInstance::new(CHARACTER_CLASS_NAME);
        place_component(world, swimmer, class, ComponentPayload::Default).expect("a character");
    }
    let steps = |seconds: f64| (seconds / HEADLESS_STEP.as_secs_f64()) as u32;
    let mut seen = ["crate", "raft", "swimmer"].map(|id| (id, Vec::new()));
    for step in 0..steps(40.0) {
        game.tick_once();
        // The simulation has a thread of its own.
        std::thread::sleep(Duration::from_millis(2));
        if step < steps(8.0) {
            continue;
        }
        let store = game.scene_store.read_traced();
        for (id, seen) in &mut seen {
            let at = place(&store.world, id).expect("it is there");
            let surface = surface(&store.world, at).expect("the sea");
            seen.push((at.y, surface));
        }
    }
    for (id, seen) in seen {
        let of = |which: fn(&(f64, f64)) -> f64| seen.iter().map(which);
        let count = seen.len() as f64;
        let range = |which: fn(&(f64, f64)) -> f64| {
            of(which).fold(f64::MIN, f64::max) - of(which).fold(f64::MAX, f64::min)
        };
        let (rose, waves) = (range(|at| at.0), range(|at| at.1));
        let deep = seen.iter().map(|at| at.1 - at.0).sum::<f64>() / count;
        let off = seen.iter().map(|at| (at.1 - at.0 - deep).powi(2));
        let off = (off.sum::<f64>() / count).sqrt();
        println!("{id}: {rose:.2} m up and down on waves of {waves:.2} m, {deep:.2} m under, off by {off:.2} m");
        assert!(waves > 1.0, "{id}: a sea of {waves} m");
        assert!(
            (0.7..1.3).contains(&(rose / waves)),
            "{id}: {rose} of {waves}"
        );
        // Of the swimmer's 1.8 m, 1.53 m are under.
        let floats = if id == "swimmer" { 0.63 } else { 0.0 };
        assert!((deep - floats).abs() < 0.15, "{id}: {deep} m under");
        assert!(off < 0.15 * waves, "{id}: off by {off} m of {waves} m");
    }
}

/// Every machine makes the same surface by itself, whoever joins and whenever, and
/// under any weather of its own.
#[test]
fn players_have_the_waves_of_the_server() {
    let _session = session();
    for has_weather in [false, true] {
        let folder = tempfile::tempdir().expect("a folder");
        write_level(folder.path(), has_weather);
        pulsar_content::set_current(Some(ContentRoot::project(folder.path())));
        let mut server = game();
        server.request_level("a.level");
        // It has gone on for a while when somebody joins.
        for _ in 0..200 {
            server.tick_once();
        }
        let address = server.host(([127, 0, 0, 1], 0).into(), None);
        let mut player = game();
        let address = address.expect("listens").to_string();
        player.connect(&address, None).expect("connects");
        let mut games = [server, player];
        let tick = |games: &mut [TickLoop; 2]| {
            let next = Instant::now() + HEADLESS_STEP;
            for game in games.iter_mut() {
                game.tick_once();
            }
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        };
        let is_ready = |game: &TickLoop| {
            let store = game.scene_store.read_traced();
            place(&store.world, "crate").is_some()
                && (!has_weather || store.world.query::<&Raised>().next().is_some())
        };
        let deadline = Instant::now() + Duration::from_secs(90);
        while !games.iter().all(is_ready) {
            assert!(
                Instant::now() < deadline,
                "weather {has_weather}: not there"
            );
            tick(&mut games);
        }
        for _ in 0..90 {
            tick(&mut games);
        }
        let places = [[0.0, 0.0], [40.0, 25.0], [-300.0, 170.0]];
        let (mut most, mut waves) = (0.0f64, 0.0f64);
        for _ in 0..240 {
            tick(&mut games);
            let heights = games.each_ref().map(|game| {
                let store = game.scene_store.read_traced();
                places.map(|[x, z]| surface(&store.world, DVec3::new(x, 0.0, z)).expect("sea"))
            });
            for (of_server, of_player) in heights[0].iter().zip(heights[1]) {
                most = most.max((of_server - of_player).abs());
                waves = waves.max(of_server.abs());
            }
        }
        println!("weather {has_weather}: at most {most:.3} m apart in waves up to {waves:.2} m");
        assert!(waves > 0.05, "a sea");
        assert!(most < 0.15 * waves, "{most} m apart");
    }
}
