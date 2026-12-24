//! Sounds in a packaged game, end to end with every installed plugin: a
//! Blueprint plays one with the `Play Sound` node and stops it by its
//! handle, a level's audio source plays with it, both out of the pak, and a
//! paused game holds them. A wall of the level's colliders is heard, by what
//! its physics material says it is made of, and a portal lets it through.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use installed_plugins as _;
use installed_plugins::audio_plugin::audio_component::{live, system};
use installed_plugins::physics_plugin::assets::material::{PhysicsMaterial, SurfaceType};
use installed_plugins::physics_plugin::assets::Asset;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::{Entity, World};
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

/// Adds a component to an object and sets its `properties`.
fn give(world: &mut World, object: Entity, class: &str, properties: Value) {
    let new = NewInstance::new(class);
    pulsar_world_registry::place_component(world, object, new, ComponentPayload::Default).unwrap();
    for (name, value) in properties.as_object().unwrap() {
        pulsar_world_registry::set_component_property(world, object, class, 0, name, value.clone())
            .unwrap();
    }
}

/// An object with one component.
fn put(world: &mut World, id: &str, at: [f64; 3], class: &str, properties: Value) -> Entity {
    let object = world
        .spawn_object(SpawnObject::new(id).with_id(id))
        .unwrap();
    move_to(world, object, at);
    give(world, object, class, properties);
    object
}

fn move_to(world: &mut World, object: Entity, at: [f64; 3]) {
    world
        .get_mut::<Transform>(object)
        .unwrap()
        .get_mut()
        .position = at;
}

const WALL: &str = "ColliderComponent";
const SOUND: &str = "AudioSourceComponent";

fn solid(half: [f64; 3]) -> Value {
    json!({ "half_extents": half })
}

/// A session with a view at the origin that looks along +z, since a headless
/// game's sounds are for nobody. Its sounds play from `folder`.
struct Listening {
    world: World,
    hub: pulsar_events::EventHub,
    state: ComponentRuntimeState,
    folder: tempfile::TempDir,
}

impl Listening {
    fn new() -> Self {
        pulsar_plugins::deactivate();
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("hum.wav"), hum()).unwrap();
        let mut world = World::new();
        put(
            &mut world,
            "ground",
            [0.0, -0.5, 0.0],
            WALL,
            solid([50.0, 0.5, 50.0]),
        );
        let mut state = ComponentRuntimeState::new(SessionKind::Standalone);
        state.scope_mut().insert_resource(ViewPose {
            position: [0.0, 1.6, 0.0],
            forward: [0.0, 0.0, 1.0],
            up: [0.0, 1.0, 0.0],
        });
        let hub = pulsar_events::EventHub::new();
        Self {
            world,
            hub,
            state,
            folder,
        }
    }

    fn radio(&mut self, id: &str, at: [f64; 3], ignores_walls: bool) {
        let asset = self.folder.path().join("hum.wav");
        let properties = json!({
            "sound_asset": asset.to_str().unwrap(), "looping": true, "max_distance": 40.0,
            "ignores_walls": ignores_walls,
        });
        put(&mut self.world, id, at, SOUND, properties);
    }

    fn step(&mut self) {
        let (world, state) = (&mut self.world, &mut self.state);
        pulsar_world_registry::tick_live_components(world, &self.hub, 1.0 / 60.0, 1, state);
        self.hub.flush(pulsar_events::FlushPoint::AfterSystems);
    }

    /// The decibels taken from `object`'s sound, once they are in `wanted`.
    fn behind(&mut self, object: &str, wanted: std::ops::Range<f32>) -> f32 {
        self.behind_as(object, |loss| wanted.contains(&loss))
    }

    /// The same, once they are as `is_wanted` says.
    fn behind_as(&mut self, object: &str, is_wanted: impl Fn(f32) -> bool) -> f32 {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut seen = None;
        while Instant::now() < deadline {
            self.step();
            seen = live::sessions().last().and_then(|session| {
                let shown = session.watch();
                let mut sounds = shown.sounds.iter();
                sounds
                    .find(|sound| sound.object.as_deref() == Some(object))
                    .map(|sound| sound.behind)
            });
            if let Some(loss) = seen.filter(|loss| is_wanted(*loss)) {
                return loss;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("{object}: {seen:?} dB is not what is wanted")
    }
}

#[test]
fn a_wall_of_the_levels_colliders_is_heard_between_a_sound_and_the_view() {
    let _project = one_at_a_time();
    let mut game = Listening::new();
    // A wall 12 m long and 4 m high, 3 m in front of the view.
    put(
        &mut game.world,
        "wall",
        [0.0, 2.0, 3.0],
        WALL,
        solid([6.0, 2.0, 0.2]),
    );
    game.radio("behind", [0.0, 1.5, 6.0], false);
    game.radio("through", [0.0, 1.5, 6.0], true);
    game.radio("beside", [6.0, 1.5, 0.0], false);
    // Around the wall, not only what comes through it.
    game.behind("behind", 3.0..25.0);
    game.behind("through", 0.0..0.01);
    game.behind("beside", 0.0..0.5);
}

/// A door on a kinematic body, as a script moves one.
#[test]
fn a_physics_door_is_heard_to_shut_and_to_open() {
    let _project = one_at_a_time();
    let mut game = Listening::new();
    // A wall as high as a house, with a doorway in front of the view.
    let half = [15.0, 5.0, 0.15];
    for (id, x) in [("left", -15.6), ("right", 15.6)] {
        put(&mut game.world, id, [x, 5.0, 3.0], WALL, solid(half));
    }
    put(
        &mut game.world,
        "lintel",
        [0.0, 6.1, 3.0],
        WALL,
        solid([0.6, 3.9, 0.15]),
    );
    let (open, shut) = ([1.4, 1.1, 2.7], [0.0, 1.1, 2.8]);
    let door = put(&mut game.world, "door", open, WALL, solid([0.6, 1.1, 0.03]));
    give(
        &mut game.world,
        door,
        "RigidBodyComponent",
        json!({ "body_type": "Kinematic" }),
    );
    game.radio("radio", [0.0, 1.5, 6.0], false);

    let clear = game.behind("radio", 0.0..2.0);
    // It slides in front of the doorway, and away again.
    move_to(&mut game.world, door, shut);
    let behind = game.behind("radio", 12.0..40.0);
    move_to(&mut game.world, door, open);
    game.behind("radio", 0.0..2.0);
    println!("open {clear} dB, shut {behind} dB");
}

/// Physics names what a collider is made of and sound knows what each name
/// lets through; neither knows the other. A radio in a closed room with walls
/// of 6 cm, made of one after the other.
#[test]
fn every_surface_type_of_a_physics_material_is_heard_as_its_own_kind_of_wall() {
    let _project = one_at_a_time();
    let mut game = Listening::new();
    let file = |surface: SurfaceType| format!("{}.physmat", surface.id());
    for surface in SurfaceType::ALL {
        let material = PhysicsMaterial {
            surface,
            ..PhysicsMaterial::default()
        };
        let path = game.folder.path().join(file(surface));
        std::fs::write(path, material.to_text()).unwrap();
    }
    let walls = [
        ([-1.5, 1.5, 6.0], [0.03, 1.5, 1.5]),
        ([1.5, 1.5, 6.0], [0.03, 1.5, 1.5]),
        ([0.0, 1.5, 4.5], [1.5, 1.5, 0.03]),
        ([0.0, 1.5, 7.5], [1.5, 1.5, 0.03]),
        ([0.0, 3.1, 6.0], [1.6, 0.1, 1.6]),
    ];
    let walls = walls.map(|(at, half)| {
        let id = format!("wall {at:?}");
        put(&mut game.world, &id, at, WALL, solid(half))
    });
    game.radio("radio", [0.0, 1.5, 6.0], false);
    let made_of = |game: &mut Listening, surface: SurfaceType| {
        let path = game.folder.path().join(file(surface));
        for wall in walls {
            let (name, value) = ("physics_material", json!(path));
            pulsar_world_registry::set_component_property(
                &mut game.world,
                wall,
                WALL,
                0,
                name,
                value,
            )
            .unwrap();
        }
    };
    let unnamed = game.behind("radio", 34.0..38.0);
    for surface in SurfaceType::ALL.into_iter().skip(1) {
        made_of(&mut game, surface);
        let named = game.behind_as("radio", |loss| (loss - unnamed).abs() > 1.0);
        println!("{}: {named} dB, unnamed {unnamed}", surface.id());
        made_of(&mut game, SurfaceType::Default);
        game.behind_as("radio", |loss| (loss - unnamed).abs() < 0.1);
    }
}

/// Two closed rooms 200 m apart, further than the sound reaches, and a portal
/// from the one the view is in to the one the radio is in.
#[test]
fn a_sound_is_heard_through_a_portal() {
    let _project = one_at_a_time();
    let mut game = Listening::new();
    let far = 200.0;
    put(
        &mut game.world,
        "far ground",
        [far, -0.5, 0.0],
        WALL,
        solid([50.0, 0.5, 50.0]),
    );
    for (room, x) in [("near", 0.0), ("far", far)] {
        let walls = [
            ([x - 5.2, 2.0, 0.0], [0.2, 2.0, 5.4]),
            ([x + 5.2, 2.0, 0.0], [0.2, 2.0, 5.4]),
            ([x, 2.0, -5.2], [5.4, 2.0, 0.2]),
            ([x, 2.0, 5.2], [5.4, 2.0, 0.2]),
            ([x, 4.2, 0.0], [5.4, 0.2, 5.4]),
        ];
        for (wall, (at, half)) in walls.into_iter().enumerate() {
            put(
                &mut game.world,
                &format!("{room} {wall}"),
                at,
                WALL,
                solid(half),
            );
        }
    }
    let portal = |link: i32| json!({ "link_id": link, "width": 2.0, "height": 2.6 });
    // Both on the wall at +z, looked at from their -z.
    let at = |x: f64| [x, 1.4, 4.95];
    put(
        &mut game.world,
        "here",
        at(0.0),
        "PortalComponent",
        portal(7),
    );
    let there = put(
        &mut game.world,
        "there",
        at(far),
        "PortalComponent",
        portal(0),
    );
    game.radio("radio", [far, 1.5, 2.0], false);
    let level = || {
        let shown = live::sessions().last().unwrap().watch();
        let radio = shown
            .sounds
            .iter()
            .find(|s| s.object.as_deref() == Some("radio"));
        radio.map(|sound| sound.level)
    };
    let until = |game: &mut Listening, what: &str, done: &dyn Fn(f32) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            game.step();
            let now = level();
            if now.is_some_and(done) {
                return now;
            }
            assert!(Instant::now() < deadline, "{what}: {now:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    until(&mut game, "nothing yet", &|level| level <= -80.0);
    let link = |game: &mut Listening, link: i32| {
        let (class, value) = ("PortalComponent", json!(link));
        pulsar_world_registry::set_component_property(
            &mut game.world,
            there,
            class,
            0,
            "link_id",
            value,
        )
        .unwrap();
    };
    link(&mut game, 7);
    // 5 m to it and 3 m on from it.
    let loud = until(&mut game, "through the portal", &|level| level > -30.0);
    println!("{loud:?} through the portal");
    game.behind("radio", 0.0..0.5);
    link(&mut game, 0);
    until(&mut game, "silent again", &|level| level <= -80.0);
}
