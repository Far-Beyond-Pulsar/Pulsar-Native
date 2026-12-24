//! Sounds in a packaged game, end to end with every installed plugin: a
//! Blueprint plays one with the `Play Sound` node and stops it by its
//! handle, a level's audio source plays with it, both out of the pak, and a
//! paused game holds them. A wall of the level's colliders is heard.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use installed_plugins as _;
use installed_plugins::audio_plugin::audio_component::{live, system};
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::World;
use pulsar_world_registry::pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::{ComponentPayload, ComponentRuntimeState, SessionKind, ViewPose};
use serde_json::{json, Value};

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{component, level, object, package_loose, write, write_class, Graph};

/// The open project and the installed content are the process's: one test at a
/// time.
static PROJECT: Mutex<()> = Mutex::new(());

fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    PROJECT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Plays a long loop at once and stops it on tick 40.
fn player_graph() -> Value {
    let mut g = Graph::default();
    g.event("begin", "begin_play", &[]);
    g.native(
        "play",
        "audio::play_sound",
        json!({ "sound": "assets/hum.wav", "looping": true }),
        &[("sound", "String"), ("looping", "bool")],
    );
    g.then("begin", "Body", "play");

    g.event("tick", "on_tick", &[("delta_time", "f64")]);
    g.increment("counted", "ticks");
    g.then("tick", "Body", "counted");
    g.when_equals("at_forty", "ticks", 40);
    g.native(
        "stop",
        "audio::stop_sound",
        // The session's first sound.
        json!({ "handle": 1, "fade": 0.0 }),
        &[("handle", "i64"), ("fade", "f64")],
    );
    g.then("counted", "exec_out", "at_forty");
    g.then("at_forty", "True", "stop");
    g.blueprint(&[("ticks", "i64", "0")], &[])
}

/// Half a minute as a 16-bit mono WAV: longer than a sound decoded whole.
fn hum() -> Vec<u8> {
    let bytes = 30 * 48_000 * 2u32;
    let mut file = b"RIFF".to_vec();
    file.extend((36 + bytes).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16u32.to_le_bytes());
    file.extend([1, 0, 1, 0]);
    file.extend(48_000u32.to_le_bytes());
    file.extend(96_000u32.to_le_bytes());
    file.extend([2, 0, 16, 0]);
    file.extend(b"data");
    file.extend(bytes.to_le_bytes());
    file.extend((0..bytes / 2).flat_map(|i| ((i % 200) as i16 * 50).to_le_bytes()));
    file
}

#[test]
fn a_packaged_games_sounds_play_from_a_blueprint_and_its_level_and_hold_while_it_is_paused() {
    let _project = one_at_a_time();
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Sounds\"\nengine_version = \"nightly\"\n",
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/a.level", "levels": [] }"#,
    );
    std::fs::create_dir_all(root.join("assets")).unwrap();
    std::fs::write(root.join("assets/hum.wav"), hum()).unwrap();
    write_class(
        root,
        "Player",
        "9c000000-0000-4000-8000-000000000001",
        &player_graph(),
        json!([]),
    );
    write(
        &root.join("scene/a.level"),
        &level(
            vec![object("radio", 0.0), object("player", 0.0)],
            json!({
                "radio": [component("AudioSourceComponent", json!({ "sound_asset": "assets/hum.wav" }))],
                "player": [component("ClassInstance", json!({ "class": "", "class_name": "Player" }))],
            }),
            json!({}),
        ),
    );
    let out = tempfile::tempdir().unwrap();
    package_loose(root, out.path());
    let content = ContentRoot::open(out.path().join("Content")).unwrap();
    content.install();

    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.enable_project_scripting().expect("scripting starts");
    // How many sounds play after each tick, and whether they are held.
    let seen: Arc<Mutex<Vec<(usize, bool)>>> = Arc::default();
    let sink = Arc::clone(&seen);
    let report = standalone::run_headless_with(
        &mut game,
        &content,
        60,
        HeadlessHooks {
            after_load: None,
            after_tick: Some(Box::new(move |game: &mut TickLoop, _| {
                let stats = |game: &TickLoop| {
                    system::stats(game.session().scope())
                        .map_or((0, false), |stats| (stats.playing, stats.held))
                };
                // The mixer runs on the clock, the test's ticks do not.
                std::thread::sleep(Duration::from_millis(10));
                let mut seen = sink.lock().unwrap();
                seen.push(stats(game));
                if seen.len() == 30 {
                    game.set_paused(true);
                    seen.push(stats(game));
                    game.set_paused(false);
                }
            })),
        },
    )
    .expect("the headless run completes");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen[29], (2, false), "both play: {seen:?}");
    assert_eq!(seen[30], (2, true), "held as it is paused: {seen:?}");
    assert_eq!(seen[31].1, false, "the next tick lets them go on: {seen:?}");
    assert_eq!(seen.last(), Some(&(1, false)), "one was stopped: {seen:?}");
}

/// An object with one component, its `properties` set.
fn put(world: &mut World, id: &str, position: [f64; 3], class: &str, properties: Value) {
    let object = world
        .spawn_object(SpawnObject::new(id).with_id(id))
        .unwrap();
    world
        .get_mut::<Transform>(object)
        .unwrap()
        .get_mut()
        .position = position;
    let new = NewInstance::new(class);
    pulsar_world_registry::place_component(world, object, new, ComponentPayload::Default).unwrap();
    for (name, value) in properties.as_object().unwrap() {
        pulsar_world_registry::set_component_property(world, object, class, 0, name, value.clone())
            .unwrap();
    }
}

/// A session with a view, since a headless game's sounds are for nobody.
#[test]
fn a_wall_of_the_levels_colliders_is_heard_between_a_sound_and_the_view() {
    let _project = one_at_a_time();
    pulsar_plugins::deactivate();
    let folder = tempfile::tempdir().unwrap();
    let asset = folder.path().join("hum.wav");
    std::fs::write(&asset, hum()).unwrap();

    let mut world = World::new();
    let solid = |half: [f64; 3]| json!({ "half_extents": half });
    let radio = |ignores_walls: bool| {
        json!({
            "sound_asset": asset.to_str().unwrap(), "looping": true, "max_distance": 40.0,
            "ignores_walls": ignores_walls,
        })
    };
    // A wall 12 m long and 4 m high, 3 m in front of the view.
    let (wall, sound) = ("ColliderComponent", "AudioSourceComponent");
    for (id, position, class, properties) in [
        ("ground", [0.0, -0.5, 0.0], wall, solid([50.0, 0.5, 50.0])),
        ("wall", [0.0, 2.0, 3.0], wall, solid([6.0, 2.0, 0.2])),
        ("behind", [0.0, 1.5, 6.0], sound, radio(false)),
        ("through", [0.0, 1.5, 6.0], sound, radio(true)),
        ("beside", [6.0, 1.5, 0.0], sound, radio(false)),
    ] {
        put(&mut world, id, position, class, properties);
    }

    let hub = pulsar_events::EventHub::new();
    let mut state = ComponentRuntimeState::new(SessionKind::Standalone);
    state.scope_mut().insert_resource(ViewPose {
        position: [0.0, 1.6, 0.0],
        forward: [0.0, 0.0, 1.0],
        up: [0.0, 1.0, 0.0],
    });
    let mut seen = Vec::new();
    let behind = |seen: &[live::PlayingSound], object: &str| {
        seen.iter()
            .find(|sound| sound.object.as_deref() == Some(object))
            .map(|sound| sound.behind)
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        pulsar_world_registry::tick_live_components(&mut world, &hub, 1.0 / 60.0, 1, &mut state);
        hub.flush(pulsar_events::FlushPoint::AfterSystems);
        if let Some(session) = live::sessions().last() {
            seen.clone_from(&session.watch().sounds);
        }
        // Around the wall, not only what comes through it.
        if behind(&seen, "behind").is_some_and(|loss| (3.0..25.0).contains(&loss)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let wall = behind(&seen, "behind").expect("it plays");
    assert!((3.0..25.0).contains(&wall), "around the wall: {seen:?}");
    assert_eq!(behind(&seen, "through"), Some(0.0), "{seen:?}");
    let beside = behind(&seen, "beside").expect("it plays");
    assert!(beside < 0.5, "nothing in between: {seen:?}");
}
