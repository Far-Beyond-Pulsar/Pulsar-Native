//! Sounds in a packaged game, end to end with every installed plugin: a
//! Blueprint plays one with the `Play Sound` node and stops it by its
//! handle, a level's audio sources play with it, one of them a sound graph, all
//! out of the pak, and a paused game holds them. Music tells a Blueprint its
//! bars, and a sound that the Blueprint plays waits for the beat. A wall of the level's colliders is heard, by what
//! its physics material says it is made of, and a portal lets it through. Ogg,
//! MP3 and FLAC files are decoded out of a pak, and a tunnel that is dug in
//! voxel ground is heard through.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use installed_plugins as _;
use installed_plugins::audio_plugin::audio_component::engine::{AudioEngine, Listening as Output};
use installed_plugins::audio_plugin::audio_component::{live, system};
use installed_plugins::npcs_plugin::npcs_component::senses::{self, Noise};
use installed_plugins::physics_plugin::assets::material::{PhysicsMaterial, SurfaceType};
use installed_plugins::physics_plugin::assets::Asset;
use installed_plugins::voxel_plugin::voxel_component::data::{
    VoxelBrushEdit, VoxelBrushOp, VoxelBrushShape,
};
use installed_plugins::voxel_plugin::voxel_component::runtime::wait_for_voxel_worlds;
use installed_plugins::voxel_plugin::voxel_component::world::{append_edits, material};
use installed_plugins::voxel_plugin::voxel_component::{
    VoxelTerrainComponent, VoxelTerrainLayersComponent,
};
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HeadlessReport, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::{ComponentPayload, ComponentRuntimeState, SessionKind, ViewPose};
use serde_json::{json, Value};

use crate::common::blueprint_game::{
    component, level, object, package_loose, write, write_class, Graph,
};
use crate::common::session::session;

fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    session()
}

/// Mixes for headphones, plays a long loop at once and stops it at a key.
fn player_graph() -> Value {
    let mut g = Graph::default();
    g.event("begin", "begin_play", &[]);
    g.native(
        "play",
        "audio::play_sound",
        json!({ "sound": "audio/bell.wav", "looping": true }),
        &[("sound", "String"), ("looping", "bool")],
    );
    g.native(
        "listen",
        "audio::set_listening_on",
        json!({ "with": "Headphones" }),
        &[("with", "String")],
    );
    g.then("begin", "Body", "listen");
    g.then("listen", "exec_out", "play");

    g.global_event("key", "event::on::KeyDown", &[("key", "i64")]);
    g.native(
        "stop",
        "audio::stop_sound",
        // The session's first sound.
        json!({ "handle": 1, "fade": 0.0 }),
        &[("handle", "i64"), ("fade", "f64")],
    );
    g.then("key", "Body", "stop");
    g.blueprint(&[], &[])
}

/// Runs the packaged game until `is_done` says so after a tick. Files are read
/// by threads and the mixer runs on the clock, so no tick of the game is the one
/// by which something is heard.
fn run_until(
    content: &ContentRoot,
    what: &str,
    mut is_done: impl FnMut(&mut TickLoop) -> bool,
) -> HeadlessReport {
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.enable_project_scripting().expect("scripting starts");
    let control = game.control();
    let deadline = Instant::now() + Duration::from_secs(30);
    let after_tick = move |game: &mut TickLoop, _: u64| {
        if is_done(game) {
            control.request_quit();
            return;
        }
        let stats = system::stats(game.session().scope()).map(|it| (it.playing, it.held));
        assert!(Instant::now() < deadline, "{what}: {stats:?}");
        std::thread::sleep(Duration::from_millis(5));
    };
    let hooks = HeadlessHooks {
        after_load: None,
        after_tick: Some(Box::new(after_tick)),
    };
    let report = standalone::run_headless_with(&mut game, content, u64::MAX, hooks)
        .expect("the headless run completes");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    report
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
    // Named by the Blueprint and by nothing else, where the editor makes new
    // sounds. A package has it under `assets/`.
    std::fs::create_dir_all(root.join("audio")).unwrap();
    std::fs::write(root.join("audio/bell.wav"), hum()).unwrap();
    // Named by the graph and by nothing else.
    std::fs::write(root.join("assets/wind.wav"), hum()).unwrap();
    let graph = json!({ "output": { "from": "wind" }, "nodes": {
        "wind": { "kind": "file", "file": "assets/wind.wav", "looping": true },
    }});
    write(&root.join("assets/wind.sound"), &graph.to_string());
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
            vec![
                object("radio", 0.0),
                object("hill", 0.0),
                object("player", 0.0),
            ],
            json!({
                "radio": [component("AudioSourceComponent", json!({ "sound_asset": "assets/hum.wav" }))],
                "hill": [component("AudioSourceComponent", json!({ "sound_asset": "assets/wind.sound" }))],
                "player": [component("ClassInstance", json!({ "class": "", "class_name": "Player" }))],
            }),
            json!({}),
        ),
    );
    let out = tempfile::tempdir().unwrap();
    package_loose(root, out.path());
    let content = out.path().join("Content");
    assert!(
        content.join("assets/wind.wav").is_file(),
        "what a graph plays"
    );
    assert!(
        content.join("assets/audio/bell.wav").is_file(),
        "what only the Blueprint names"
    );
    let content = ContentRoot::open(content).unwrap();
    content.install();

    // How many sounds play, and whether they are held.
    let stats = |game: &TickLoop| {
        system::stats(game.session().scope())
            .map_or((0, false), |stats| (stats.playing, stats.held))
    };
    let mut is_stopping = false;
    run_until(&content, "three sounds, then two", |game| {
        let now = stats(game);
        if is_stopping {
            // One was stopped, and the others go on.
            return now == (2, false);
        }
        // What a graph is made of plays once its file is found.
        if now == (3, false) {
            let stage = system::stage(game.session().scope()).unwrap();
            assert_eq!(format!("{stage:?}"), "Headphones", "as the script asked");
            game.set_paused(true);
            assert_eq!(stats(game), (3, true), "held as it is paused");
            game.set_paused(false);
            game.publish_input(pulsar_events::builtin::KeyDown { key: 1 });
            is_stopping = true;
        }
        false
    });
}

/// A second of a tone in each format that is decoded, compressed once more by
/// the pak it is packaged in.
#[test]
fn a_packaged_games_compressed_sounds_are_decoded_out_of_its_pak() {
    let _project = one_at_a_time();
    let files: [(&str, &[u8]); 3] = [
        ("tone.ogg", include_bytes!("../fixtures/sounds/tone.ogg")),
        ("tone.mp3", include_bytes!("../fixtures/sounds/tone.mp3")),
        ("tone.flac", include_bytes!("../fixtures/sounds/tone.flac")),
    ];
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Formats\"\nengine_version = \"nightly\"\n",
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/a.level", "levels": [] }"#,
    );
    std::fs::create_dir_all(root.join("assets")).unwrap();
    let mut objects = Vec::new();
    let mut components = serde_json::Map::new();
    for (name, bytes) in files {
        std::fs::write(root.join("assets").join(name), bytes).unwrap();
        let asset = format!("assets/{name}");
        let radio = component("AudioSourceComponent", json!({ "sound_asset": asset }));
        objects.push(object(name, 0.0));
        components.insert(name.to_owned(), json!([radio]));
    }
    write(
        &root.join("scene/a.level"),
        &level(objects, Value::Object(components), json!({})),
    );
    let out = tempfile::tempdir().unwrap();
    let options = pulsar_package::PackageOptions {
        skip_build: true,
        ..pulsar_package::PackageOptions::new(root, out.path())
    };
    pulsar_package::package(&options).expect("packaging");
    // The game's binary carries the project's key; here the test stands in for it.
    pulsar_content::install_content_key(pulsar_content::ContentKey::load_or_create(root).unwrap());
    let content = out.path().join("Content");
    assert!(content.join("game.toc").is_file(), "a pak");
    assert!(
        !content.join("assets/tone.ogg").exists(),
        "and nothing loose"
    );
    let content = ContentRoot::open(content).unwrap();
    content.install();

    run_until(&content, "the sounds are decoded", |_| {
        // The game's own session has no listener and only reads headers.
        let engine = AudioEngine::start(Output::Caller);
        for (name, _) in files {
            let asset = format!("assets/{name}").into();
            engine.preload(&asset);
            engine.wait_loaded(Duration::from_secs(20)).unwrap();
            let seconds = engine.seconds(&asset);
            assert!(
                seconds.is_some_and(|seconds| (0.9..1.1).contains(&seconds)),
                "{name}: {seconds:?}"
            );
            assert_eq!(engine.channels(&asset), Some(1), "{name}");
        }
        true
    });
}

/// Beats a minute of the music, and how long one is.
const TEMPO: f64 = 200.0;
const BEAT: f64 = 60.0 / TEMPO;

/// Plays a sound on the beat, once the music on its own object is in its
/// second bar.
fn drummer_graph() -> Value {
    let mut g = Graph::default();
    g.node(
        "bar",
        "event::on_component::MusicComponent.bar",
        json!({ "component_type": "MusicComponent" }),
        &[],
        &[("Body", "exec"), ("bar", "i64"), ("section", "String")],
    );
    g.set("now", "at", "i64", json!({}));
    g.wire("bar", "bar", "now", "value");
    g.then("bar", "Body", "now");
    g.when_equals("second", "at", 2);
    g.then("now", "exec_out", "second");
    g.native(
        "play",
        "audio::play_sound_in_time",
        json!({ "sound": "assets/hum.wav", "on": "Beat" }),
        &[("sound", "String"), ("on", "String")],
    );
    g.then("second", "True", "play");
    g.blueprint(&[("at", "i64", "0")], &[])
}

#[test]
fn a_packaged_games_music_tells_a_blueprint_its_bars_and_a_sound_waits_for_its_beat() {
    let _project = one_at_a_time();
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Music\"\nengine_version = \"nightly\"\n",
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/a.level", "levels": [] }"#,
    );
    std::fs::create_dir_all(root.join("assets")).unwrap();
    std::fs::write(root.join("assets/hum.wav"), hum()).unwrap();
    // Named by the piece and by nothing else.
    std::fs::write(root.join("assets/drums.wav"), hum()).unwrap();
    let piece = json!({ "tempo": TEMPO, "beats": 2, "sections": [
        { "name": "Fight", "bars": 40, "layers": [{ "files": ["assets/drums.wav"] }] },
    ]});
    write(&root.join("assets/fight.music"), &piece.to_string());
    write_class(
        root,
        "Drummer",
        "9c000000-0000-4000-8000-000000000002",
        &drummer_graph(),
        json!([]),
    );
    let on_stage = json!([
        component(
            "MusicComponent",
            json!({ "sound_asset": "assets/fight.music" })
        ),
        component(
            "ClassInstance",
            json!({ "class": "", "class_name": "Drummer" })
        ),
    ]);
    write(
        &root.join("scene/a.level"),
        &level(
            vec![object("band", 0.0)],
            json!({ "band": on_stage }),
            json!({}),
        ),
    );
    let out = tempfile::tempdir().unwrap();
    package_loose(root, out.path());
    let content = out.path().join("Content");
    assert!(
        content.join("assets/drums.wav").is_file(),
        "what a piece plays"
    );
    assert!(
        content.join("assets/hum.wav").is_file(),
        "what only the Blueprint names"
    );
    let content = ContentRoot::open(content).unwrap();
    content.install();

    let report = run_until(&content, "the music, and the sound with it", |_| {
        let Some(shown) = live::sessions().last().map(|session| session.watch()) else {
            return false;
        };
        let played = |asset: &str| {
            let sound = shown.sounds.iter().find(|sound| sound.asset == asset);
            sound.map_or(0.0, |sound| sound.seconds)
        };
        let sound = played("assets/hum.wav");
        // The script hears of the second bar on its first beat, the third of the
        // piece. The sound waits for the fourth, which is three beats in. The
        // mixer may go on between the two numbers, which makes the music seem
        // less far ahead of the sound, never more. On a machine that takes over
        // half a beat to tell the script, a sound that did not wait passes too.
        let ahead = played("assets/fight.music") - sound;
        sound > 0.0 && ahead > 2.5 * BEAT
    });
    let drummer = report.instance_of("Drummer").expect("one drummer");
    let bar = drummer.variables["at"].as_i64().unwrap();
    assert!(bar >= 2, "told of bar {bar}");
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
const PORTAL: &str = "PortalComponent";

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

    /// A box whose physics material names `surface`, `half` to each side.
    fn made_of(&mut self, id: &str, surface: SurfaceType, at: [f64; 3], half: [f64; 3]) -> Entity {
        let material = PhysicsMaterial {
            surface,
            ..PhysicsMaterial::default()
        };
        let path = self.folder.path().join(format!("{}.physmat", surface.id()));
        std::fs::write(&path, material.to_text()).unwrap();
        let properties = json!({ "half_extents": half, "physics_material": path });
        put(&mut self.world, id, at, WALL, properties)
    }

    /// Everything that plays, by its file without the number of the take,
    /// until all of `wanted` did.
    fn until_heard(&mut self, wanted: &[&str]) -> BTreeSet<String> {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut heard = BTreeSet::new();
        while !wanted.iter().all(|name| heard.contains(*name)) {
            assert!(Instant::now() < deadline, "{heard:?} and not {wanted:?}");
            self.step();
            if let Some(session) = live::sessions().last() {
                let shown = session.watch();
                let of = |asset: &str| {
                    let take = asset.rsplit_once('_');
                    take.map_or(asset, |(bank, _)| bank).to_owned()
                };
                for sound in &shown.sounds {
                    // A sound graph is heard as what it is made of.
                    match &sound.made_of[..] {
                        [] => heard.extend([of(&sound.asset)]),
                        parts => heard.extend(parts.iter().map(|part| of(part))),
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        heard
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

/// A crate that falls, and a character that walks: what is heard is chosen by
/// the physics materials of what they fall and walk on.
#[test]
fn a_falling_crate_and_a_walking_character_sound_of_what_they_meet() {
    let _project = one_at_a_time();
    let mut game = Listening::new();
    game.made_of(
        "plate",
        SurfaceType::Metal,
        [4.0, 0.05, 0.0],
        [1.0, 0.05, 1.0],
    );
    let falling = game.made_of("crate", SurfaceType::Wood, [4.0, 2.5, 0.0], [0.25; 3]);
    give(&mut game.world, falling, "RigidBodyComponent", json!({}));
    give(&mut game.world, falling, "ImpactSoundComponent", json!({}));
    let heard = game.until_heard(&["hit_wood", "hit_metal"]);
    assert_eq!(heard.len(), 2, "{heard:?}");

    let walk = "CharacterControllerComponent";
    for (surface, x) in [(SurfaceType::Grass, -3.0), (SurfaceType::Gravel, 0.0)] {
        game.made_of(surface.id(), surface, [x, 0.05, 6.0], [1.5, 0.05, 1.0]);
    }
    let speed = json!({ "desired_velocity": [2.0, 0.0, 0.0] });
    let walker = put(&mut game.world, "walker", [-4.4, 1.05, 6.0], walk, speed);
    give(&mut game.world, walker, "FootstepComponent", json!({}));
    let steps = ["step_grass", "step_gravel"];
    let mut heard = game.until_heard(&steps);
    heard.retain(|bank| bank.starts_with("step_"));
    assert_eq!(heard.len(), 2, "{heard:?}");
}

/// On voxel ground it is what the voxels there are: turf, what is painted and
/// what is built. The terrain knows no sound, and sound no terrain.
#[test]
fn a_falling_crate_and_a_walking_character_sound_of_the_voxels_they_meet() {
    let _project = one_at_a_time();
    let mut game = Listening::new();
    let ground = put(&mut game.world, "land", [0.0; 3], WALL, solid([0.01; 3]));
    let edit = |center: [f64; 3], radius, op, material| VoxelBrushEdit {
        center,
        radius,
        shape: VoxelBrushShape::Cube,
        op,
        material,
        height: 0.0,
    };
    let mut land = VoxelTerrainComponent::plane(512.0);
    for edit in [
        edit([3.0, 0.5, 6.0], 3.0, VoxelBrushOp::Paint, material::SNOW),
        edit([-6.0, 0.5, 0.0], 1.0, VoxelBrushOp::Add, material::PLANKS),
    ] {
        land.edits.push(0, edit);
    }
    pulsar_world_registry::attach_value(&mut game.world, ground, land).unwrap();
    let layers = VoxelTerrainLayersComponent::flat(0.5);
    pulsar_world_registry::attach_value(&mut game.world, ground, layers).unwrap();
    assert!(wait_for_voxel_worlds(
        &mut game.world,
        Duration::from_secs(120)
    ));

    let falling = game.made_of("crate", SurfaceType::Metal, [-6.0, 4.0, 0.0], [0.25; 3]);
    give(&mut game.world, falling, "RigidBodyComponent", json!({}));
    give(&mut game.world, falling, "ImpactSoundComponent", json!({}));
    let heard = game.until_heard(&["hit_metal", "hit_wood"]);
    assert_eq!(heard.len(), 2, "{heard:?}");

    let speed = json!({ "desired_velocity": [2.0, 0.0, 0.0] });
    let walk = "CharacterControllerComponent";
    let walker = put(&mut game.world, "walker", [-4.0, 1.6, 6.0], walk, speed);
    give(&mut game.world, walker, "FootstepComponent", json!({}));
    let mut heard = game.until_heard(&["step_grass", "step_snow"]);
    heard.retain(|bank| bank.starts_with("step_"));
    assert_eq!(heard.len(), 2, "{heard:?}");
}

/// The view and a radio each in a room of their own inside a block of voxels,
/// with 3 m of ground between them, and then a tunnel dug from one to the
/// other while the sound plays.
#[test]
fn a_sound_is_shut_in_by_voxel_ground_and_heard_once_a_tunnel_is_dug() {
    let _project = one_at_a_time();
    let mut game = Listening::new();
    let ground = put(&mut game.world, "land", [0.0; 3], WALL, solid([0.01; 3]));
    let cube = |center: [f64; 3], radius, op| VoxelBrushEdit {
        center,
        radius,
        shape: VoxelBrushShape::Cube,
        op,
        material: material::PLANKS,
        height: 0.0,
    };
    let mut land = VoxelTerrainComponent::plane(512.0);
    for edit in [
        cube([0.0, 1.0, 3.0], 8.0, VoxelBrushOp::Add),
        cube([0.0, 2.0, 0.0], 1.5, VoxelBrushOp::Remove),
        cube([0.0, 2.0, 6.0], 1.5, VoxelBrushOp::Remove),
    ] {
        land.edits.push(0, edit);
    }
    let terrain = pulsar_world_registry::attach_value(&mut game.world, ground, land).unwrap();
    let layers = VoxelTerrainLayersComponent::flat(0.5);
    pulsar_world_registry::attach_value(&mut game.world, ground, layers).unwrap();
    assert!(wait_for_voxel_worlds(
        &mut game.world,
        Duration::from_secs(120)
    ));
    game.radio("radio", [0.0, 1.5, 6.0], false);
    game.behind_as("radio", |loss| loss > 15.0);

    let tunnel = cube([0.0, 2.0, 3.0], 1.6, VoxelBrushOp::Remove);
    append_edits(&mut game.world, terrain, vec![tunnel]).unwrap();
    assert!(wait_for_voxel_worlds(
        &mut game.world,
        Duration::from_secs(120)
    ));
    game.behind("radio", 0.0..1.0);
}

/// Where a step is a sound graph, that says what is heard: it is told what the
/// ground is made of and how fast the character goes.
#[test]
fn a_character_steps_as_its_sound_graph_says() {
    let _project = one_at_a_time();
    let mut game = Listening::new();
    let graph = json!({
        "parameters": [{ "name": "Surface", "value": "default" }, { "name": "Speed", "value": 0.0 }],
        "output": { "from": "both" },
        "nodes": {
            "both": { "kind": "layers", "branches": [{ "from": "ground" }, { "from": "pace" }] },
            "ground": { "kind": "switch", "by": "Surface", "otherwise": "hall",
                "branches": [{ "from": "lawn", "is": "grass" }] },
            "lawn": { "kind": "recording", "recording": "step_snow" },
            "hall": { "kind": "recording", "recording": "step_glass" },
            "pace": { "kind": "blend", "by": "Speed", "branches": [
                { "from": "walk", "within": [0.5, 3.0] }, { "from": "run", "within": [4.0, 9.0] },
            ]},
            "walk": { "kind": "recording", "recording": "hit_cloth" },
            "run": { "kind": "recording", "recording": "hit_metal" },
        },
    });
    let steps = game.folder.path().join("steps.sound");
    std::fs::write(&steps, graph.to_string()).unwrap();
    for (surface, x) in [(SurfaceType::Grass, -3.0), (SurfaceType::Gravel, 0.0)] {
        game.made_of(surface.id(), surface, [x, 0.05, 6.0], [1.5, 0.05, 1.0]);
    }
    let walk = "CharacterControllerComponent";
    let speed = json!({ "desired_velocity": [2.0, 0.0, 0.0] });
    let walker = put(&mut game.world, "walker", [-4.4, 1.05, 6.0], walk, speed);
    let own = json!({ "sound_asset": steps });
    give(&mut game.world, walker, "FootstepComponent", own);
    let heard = game.until_heard(&["step_snow", "step_glass", "hit_cloth"]);
    assert!(
        !heard.contains("step_grass") && !heard.contains("step_gravel"),
        "{heard:?}"
    );
}

/// A wall as high as a house, with a doorway in front of the view. Its door,
/// on a kinematic body as a script moves one, and where that is open and shut.
fn doorway(world: &mut World) -> (Entity, [f64; 3], [f64; 3]) {
    let half = [15.0, 5.0, 0.15];
    for (id, x) in [("left", -15.6), ("right", 15.6)] {
        put(world, id, [x, 5.0, 3.0], WALL, solid(half));
    }
    let lintel = solid([0.6, 3.9, 0.15]);
    put(world, "lintel", [0.0, 6.1, 3.0], WALL, lintel);
    let (open, shut) = ([1.4, 1.1, 2.7], [0.0, 1.1, 2.8]);
    let door = put(world, "door", open, WALL, solid([0.6, 1.1, 0.03]));
    let body = json!({ "body_type": "Kinematic" });
    give(world, door, "RigidBodyComponent", body);
    (door, open, shut)
}

#[test]
fn a_physics_door_is_heard_to_shut_and_to_open() {
    let _project = one_at_a_time();
    let mut game = Listening::new();
    let (door, open, shut) = doorway(&mut game.world);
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

/// Two closed rooms, one around the view and one `far` from it. Each has a
/// portal on its wall at +z; gives the far one, which leads nowhere yet.
fn rooms(world: &mut World, far: f64) -> Entity {
    let ground = solid([50.0, 0.5, 50.0]);
    put(world, "far ground", [far, -0.5, 0.0], WALL, ground);
    for (room, x) in [("near", 0.0), ("far", far)] {
        let walls = [
            ([x - 5.2, 2.0, 0.0], [0.2, 2.0, 5.4]),
            ([x + 5.2, 2.0, 0.0], [0.2, 2.0, 5.4]),
            ([x, 2.0, -5.2], [5.4, 2.0, 0.2]),
            ([x, 2.0, 5.2], [5.4, 2.0, 0.2]),
            ([x, 4.2, 0.0], [5.4, 0.2, 5.4]),
        ];
        for (wall, (at, half)) in walls.into_iter().enumerate() {
            put(world, &format!("{room} {wall}"), at, WALL, solid(half));
        }
    }
    let portal = |link: i32| json!({ "link_id": link, "width": 2.0, "height": 2.6 });
    // Looked at from their -z.
    let at = |x: f64| [x, 1.4, 4.95];
    put(world, "here", at(0.0), PORTAL, portal(7));
    put(world, "there", at(far), PORTAL, portal(0))
}

/// Says where the portal leads: to the other one of its number.
fn link(world: &mut World, portal: Entity, link: i32) {
    let link = json!(link);
    pulsar_world_registry::set_component_property(world, portal, PORTAL, 0, "link_id", link)
        .unwrap();
}

/// Further apart than the sound reaches, and then the portal leads from the
/// one the view is in to the one the radio is in.
#[test]
fn a_sound_is_heard_through_a_portal() {
    let _project = one_at_a_time();
    let mut game = Listening::new();
    let far = 200.0;
    let there = rooms(&mut game.world, far);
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
    link(&mut game.world, there, 7);
    // 5 m to it and 3 m on from it.
    let loud = until(&mut game, "through the portal", &|level| level > -30.0);
    println!("{loud:?} through the portal");
    game.behind("radio", 0.0..0.5);
    link(&mut game.world, there, 0);
    until(&mut game, "silent again", &|level| level <= -80.0);
}

/// A guard who listens, and nothing in the level that plays a sound.
struct Guard {
    game: Listening,
    guard: Entity,
}

impl Guard {
    fn at(at: [f64; 3]) -> Self {
        let mut game = Listening::new();
        let senses = json!({ "hearing": 40.0, "forgets_after": 1.0 });
        let guard = put(&mut game.world, "guard", at, "SensesComponent", senses);
        Self { game, guard }
    }

    /// A frame: the systems, and then what the NPCs do where scripts run.
    fn step(&mut self) {
        self.game.step();
        senses::look(&self.game.world, 1.0 / 60.0);
        senses::notice(&mut self.game.world);
    }

    /// Where the guard hears a noise that carries `reach` metres: nowhere, when
    /// they have not within a second.
    fn hears(&mut self, at: [f64; 3], reach: f32) -> Option<[f64; 3]> {
        self.forget();
        let (at, by) = (at.into(), None);
        senses::noise(&mut self.game.world, Noise { at, reach, by });
        // Those who are near enough listen.
        for _ in 0..15 {
            self.step();
        }
        // Noises are followed by the clock, the steps are not. A build without
        // optimization takes long to read the walls.
        for _ in 0..40 {
            self.step();
            std::thread::sleep(Duration::from_millis(100));
            if let Some(heard) = self.heard() {
                return Some(heard);
            }
        }
        None
    }

    fn heard(&self) -> Option<[f64; 3]> {
        let known = senses::known(&self.game.world, self.guard);
        known.heard.map(|at| at.to_array())
    }

    /// What they hear next, of what happens in some seconds of the game.
    fn until_heard(&mut self, seconds: f32) -> Option<[f64; 3]> {
        (0..(seconds * 60.0) as u32).find_map(|_| {
            self.step();
            std::thread::sleep(Duration::from_millis(16));
            self.heard()
        })
    }

    /// Let them forget what they heard before.
    fn forget(&mut self) {
        for _ in 0..150 {
            self.step();
        }
    }
}

#[test]
fn a_character_hears_a_step_through_the_open_door_and_a_shot_through_the_shut_one() {
    let _project = one_at_a_time();
    // On the other side of the doorway than what they are to hear.
    let mut guard = Guard::at([0.0, 0.0, 6.0]);
    let (door, open, shut) = doorway(&mut guard.game.world);
    let (ahead, aside) = ([0.0; 3], [8.0, 0.0, 1.0]);
    assert_eq!(guard.hears(ahead, 10.0), Some(ahead), "6 m, clear");
    assert_eq!(guard.hears(aside, 11.0), None, "round the corner");
    assert_eq!(guard.hears(aside, 35.0), Some(aside), "louder");

    move_to(&mut guard.game.world, door, shut);
    assert_eq!(guard.hears(ahead, 10.0), None, "the door is shut");
    assert_eq!(guard.hears(ahead, 100.0), Some(ahead), "a shot");
    move_to(&mut guard.game.world, door, open);
    assert_eq!(guard.hears(ahead, 10.0), Some(ahead), "it is open again");
}

/// Nobody calls a function for it: a guard hears the player's steps behind
/// their back, a crate that falls, and an alarm until it is switched off. A
/// friend's steps are not minded.
#[test]
fn a_character_hears_steps_falls_and_alarms_by_themselves() {
    let _project = one_at_a_time();
    let mut guard = Guard::at([0.0, 0.0, 6.0]);
    let team = |team: &str| json!({ "team": team });
    give(
        &mut guard.game.world,
        guard.guard,
        "NoticeableComponent",
        team("guards"),
    );
    let mut walks = |name: &str, side: &str, z: f64| {
        let speed = json!({ "desired_velocity": [2.0, 0.0, 0.0] });
        let world = &mut guard.game.world;
        let walk = "CharacterControllerComponent";
        let walker = put(world, name, [-4.0, 1.05, z], walk, speed);
        give(world, walker, "FootstepComponent", json!({}));
        give(world, walker, "NoticeableComponent", team(side));
        let heard = guard.until_heard(3.0);
        guard.game.world.despawn_tree(walker);
        guard.forget();
        heard
    };
    // The guard looks along -z.
    assert_eq!(walks("friend", "guards", 9.0), None);
    let heard = walks("thief", "thieves", 9.0).expect("steps");
    assert!((heard[2] - 9.0).abs() < 0.2 && heard[1] < 0.2, "{heard:?}");

    let falls = [4.0, 2.5, 9.0];
    let half = json!({ "half_extents": [0.25, 0.25, 0.25] });
    let falling = put(&mut guard.game.world, "crate", falls, WALL, half);
    let world = &mut guard.game.world;
    give(world, falling, "RigidBodyComponent", json!({}));
    give(world, falling, "ImpactSoundComponent", json!({}));
    let heard = guard.until_heard(3.0).expect("the crate");
    assert!((heard[0] - 4.0).abs() < 0.5, "{heard:?}");
    guard.forget();

    let at = [-6.0, 1.0, 9.0];
    let alarm = json!({ "sound_asset": "alarm.wav", "looping": true, "noise_reach": 30.0 });
    let alarm = put(&mut guard.game.world, "alarm", at, SOUND, alarm);
    assert_eq!(guard.until_heard(3.0), Some(at));
    guard.forget();
    assert_eq!(guard.until_heard(3.0), Some(at), "it still rings");
    guard.game.world.despawn_tree(alarm);
    guard.forget();
    assert_eq!(guard.until_heard(1.5), None);
}

#[test]
fn a_character_goes_to_the_portal_a_noise_came_out_of() {
    let _project = one_at_a_time();
    let mut guard = Guard::at([0.0, 0.0, 0.0]);
    let there = rooms(&mut guard.game.world, 200.0);
    let noise = [200.0, 0.0, 2.0];
    assert_eq!(guard.hears(noise, 15.0), None);
    link(&mut guard.game.world, there, 7);
    // 5 m to it and 3 m on from it.
    let heard = guard.hears(noise, 15.0).expect("through the portal");
    let off = [0, 1, 2].map(|i| (heard[i] - [0.0, 1.4, 4.95][i]).abs());
    assert!(off.iter().all(|off| *off < 0.1), "{heard:?}");
    link(&mut guard.game.world, there, 0);
    assert_eq!(guard.hears(noise, 15.0), None);
}

/// A level that streams lets go of what loops where nobody hears it, however
/// its object is scaled, and keeps what would start anew.
#[test]
fn a_level_that_streams_lets_go_of_sounds_out_of_earshot() {
    let _one = one_at_a_time();
    let project = tempfile::tempdir().unwrap();
    let at = |id: &str, x: f64, scale: f64, class: &str, data: Value| {
        json!({
            "id": id, "name": id, "object_type": "Empty",
            "transform": {
                "position": [x, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [scale, scale, scale],
            },
            "visible": true, "locked": false, "props": {},
            "component_instances": [component(class, data)],
        })
    };
    const SOURCE: &str = "AudioSourceComponent";
    const ZONE: &str = "AmbientSoundComponent";
    let loops = json!({ "max_distance": 1000.0 });
    let level = json!({
        "version": "2.3", "components": {}, "metadata": {},
        "objects": [
            at("near", 10.0, 1.0, SOURCE, json!({})),
            at("far", 2000.0, 1.0, SOURCE, json!({})),
            at("loud", 1050.0, 0.1, SOURCE, loops),
            at("once", 2000.0, 1.0, SOURCE, json!({ "looping": false })),
            at("waits", 2000.0, 1.0, SOURCE, json!({ "play_on_start": false })),
            at("forest", 2000.0, 1.0, ZONE, json!({ "radius": 50.0 })),
            at("wind", 2000.0, 1.0, ZONE, json!({ "radius": 0.0 })),
            at("music", 2000.0, 1.0, "MusicComponent", json!({})),
            at("steps", 2000.0, 1.0, "FootstepComponent", json!({})),
        ],
        "world_settings": {
            "level_streaming": true, "streaming_cell_size": 32.0, "streaming_load_range": 100.0
        },
    });
    std::fs::write(project.path().join("a.level"), level.to_string()).unwrap();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 0);
    game.request_level("a.level");
    game.process_level_requests().expect("it loads");
    for _ in 0..30 {
        game.tick_once();
    }

    let store = game.scene_store.read();
    let here = |id: &&str| store.world.entity_for(id).is_some();
    let all = [
        "near", "far", "loud", "once", "waits", "forest", "wind", "music", "steps",
    ];
    let there: Vec<&str> = all.into_iter().filter(here).collect();
    assert_eq!(there, ["near", "loud", "once", "waits", "wind", "music"]);
}

/// The six channels of `surround.ogg`, decoded, each on its own.
fn surround_channels() -> Vec<Vec<f32>> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::io::MediaSourceStream;

    let file = std::io::Cursor::new(include_bytes!("../fixtures/sounds/surround.ogg").to_vec());
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut format = symphonia::default::get_probe()
        .format(
            &Default::default(),
            stream,
            &Default::default(),
            &Default::default(),
        )
        .unwrap()
        .format;
    let track = format.default_track().unwrap().codec_params.clone();
    let mut decoder = symphonia::default::get_codecs()
        .make(&track, &Default::default())
        .unwrap();
    let mut channels = vec![Vec::new(); 6];
    while let Ok(packet) = format.next_packet() {
        let decoded = decoder.decode(&packet).unwrap();
        let mut samples = SampleBuffer::<f32>::new(decoded.capacity() as u64, *decoded.spec());
        samples.copy_interleaved_ref(decoded);
        for frame in samples.samples().chunks_exact(6) {
            for (channel, &sample) in channels.iter_mut().zip(frame) {
                channel.push(sample);
            }
        }
    }
    channels
}

/// A surround Vorbis stream couples channels in steps, and a decoder that undoes
/// them in the wrong order leaks one channel into another.
#[test]
fn a_surround_ogg_keeps_each_channel_to_itself() {
    // Front left and right, centre, low frequencies, back left and right: a
    // tone of its own in each, at 48 kHz.
    let tones = [300.0, 500.0, 700.0, 60.0, 1100.0, 1300.0f32];
    for (channel, (wave, hertz)) in surround_channels().iter().zip(tones).enumerate() {
        // The middle half, where the tone is steady.
        let wave = &wave[wave.len() / 4..wave.len() * 3 / 4];
        let (mut sine, mut cosine, mut power) = (0.0f64, 0.0f64, 0.0f64);
        for (at, &sample) in wave.iter().enumerate() {
            let turn = at as f64 * f64::from(hertz) / 48_000.0 * std::f64::consts::TAU;
            sine += f64::from(sample) * turn.sin();
            cosine += f64::from(sample) * turn.cos();
            power += f64::from(sample * sample);
        }
        // How much of the channel is its own tone.
        let own = 2.0 * (sine * sine + cosine * cosine) / (wave.len() as f64 * power);
        assert!(
            own > 0.98,
            "channel {channel}: {own:.3} of it is {hertz} Hz"
        );
    }
}
