use super::*;
use engine_backend::scene::frames::{FramePose, FrameTime, KeptFrames, KeptPose};
use engine_backend::scene::hierarchy_transform::set_world_transform;
use engine_backend::scene::level_streaming::StreamingClassRegistration;
use engine_backend::scene::TransformValue;
use engine_class_derive::{engine_class, register_world_component};

#[test]
fn level_names_are_relative_to_the_content() {
    let root = Path::new("C:/Games/My Game");
    for given in [
        "scene/a.level",
        "./scene/a.level",
        "scene\\a.level",
        "C:\\Games\\My Game\\scene\\a.level",
    ] {
        assert_eq!(
            level_name(root, given).as_deref(),
            Ok("scene/a.level"),
            "{given}"
        );
    }
    assert!(level_name(root, "").is_err());
    assert!(level_name(root, "../other/a.level").is_err());
    assert!(level_name(root, "D:/elsewhere/a.level").is_err());
}

/// Streams, `radius` around its object.
#[engine_class(
    category = "Test",
    default,
    clone,
    debug,
    serialize,
    deserialize,
    no_register
)]
pub struct LevelFlowStreamed {
    #[property]
    pub radius: f32,
}

#[register_world_component]
impl LevelFlowStreamed {}

pulsar_plugins::inventory::submit! {
    StreamingClassRegistration {
        origin: "engine:level_flow_test",
        class_name: "LevelFlowStreamed",
        reach: |value| Some(value.downcast_ref::<LevelFlowStreamed>()?.radius),
        in_metres: false,
        reach_assets: None,
        scenery: false,
        as_loaded: None,
    }
}

fn in_world(game: &TickLoop, id: &str) -> bool {
    let store = game.scene_store.read();
    engine_backend::scene::script_ref_bridge::entity_with_stable_id(&store.world, id).is_some()
}

/// A level of 100 objects 10 m apart, `{name}0` to `{name}99`.
fn row_of_blocks(name: &str, streams: bool) -> String {
    let objects: Vec<_> = (0..100)
        .map(|n| {
            serde_json::json!({
                "id": format!("{name}{n}"), "name": "Block", "object_type": "Empty",
                "transform": {
                    "position": [f64::from(n) * 10.0, 0.0, 0.0],
                    "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]
                },
                "visible": true, "locked": false, "props": {},
                "component_instances":
                    [{"class_name": "LevelFlowStreamed", "data": {"radius": 1.0}}],
            })
        })
        .collect();
    serde_json::json!({
        "version": "2.3", "objects": objects, "components": {}, "metadata": {},
        "world_settings": {
            "level_streaming": streams,
            "streaming_cell_size": 10.0,
            "streaming_load_range": 100.0
        },
    })
    .to_string()
}

/// Play-in-Editor plays the open level from its snapshot when it streams, a
/// cell at a time from the first tick on, and adopts the editor's world when
/// it does not.
#[test]
fn play_in_editor_streams_the_open_level() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let before = pulsar_content::current();
    for (streams, named) in [(true, true), (true, false), (false, true)] {
        let project = tempfile::tempdir().unwrap();
        pulsar_content::set_current(Some(ContentRoot::project(project.path())));
        // The level's own file is older than what the editor has open.
        std::fs::write(
            project.path().join("open.level"),
            row_of_blocks("old", streams),
        )
        .unwrap();
        let play = project.path().join("target/pie/play.level");
        std::fs::create_dir_all(play.parent().unwrap()).unwrap();
        std::fs::write(&play, row_of_blocks("a", streams)).unwrap();
        let editor = RuntimeLevel::load(&play).unwrap().scene();
        let entity = |id: &str| editor.read().world.entity_for(id);
        let first = entity("a0").unwrap();

        let mut game =
            TickLoop::with_scene_store(Arc::clone(&editor), crate::TickMode::default(), 0);
        game.load_world_roles(&play, project.path());
        // A level that was never saved has only its snapshot.
        let level = if named {
            game.set_level_source("open.level", play.clone());
            "open.level".to_owned()
        } else {
            play.display().to_string()
        };
        let mut session = crate::embed::PieSession::new(game, Some(level));
        assert_eq!(
            entity("a0"),
            (!streams).then_some(first),
            "a level that streams leaves the world before anything ticks"
        );
        session.tick();
        let started = std::time::Instant::now();
        while session.tick_loop.level_load_pending() {
            assert!(started.elapsed().as_secs() < 30, "the level never loaded");
            assert!(entity("a90").is_none(), "never whole on the way");
            std::thread::sleep(Duration::from_millis(1));
            session.tick();
        }

        let name = if named {
            "open.level"
        } else {
            "target/pie/play.level"
        };
        assert_eq!(session.tick_loop.current_level(), Some(name));
        assert_eq!(session.tick_loop.level_streaming().is_some(), streams);
        assert!(entity("a0").is_some(), "from the snapshot, not the file");
        assert_eq!(entity("a90").is_none(), streams);
        if streams {
            session.tick_loop.set_blocking_level_loads(true);
            engine_backend::scene::set_asset_focus(&editor, [900.0, 0.0, 0.0]);
            session.tick();
            assert!(entity("a0").is_none() && entity("a90").is_some());
        }
        session.shutdown();
    }
    pulsar_content::set_current(before);
}

/// A level that has layers and does not stream by distance plays from its
/// snapshot too, with its layers as its settings say. Nothing of it is away for
/// being far, so nobody is told that ground is absent.
#[test]
fn play_in_editor_has_the_layers_of_a_level_that_does_not_stream() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().unwrap();
    let play = project.path().join("target/pie/play.level");
    std::fs::create_dir_all(play.parent().unwrap()).unwrap();
    let mut level: serde_json::Value = serde_json::from_str(&row_of_blocks("a", false)).unwrap();
    level["objects"][1]["props"] = serde_json::json!({ "layer": "quest" });
    level["world_settings"]["layers_off_at_start"] = "quest".into();
    std::fs::write(&play, level.to_string()).unwrap();
    let before = pulsar_content::current();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));
    let editor = RuntimeLevel::load(&play).unwrap().scene();
    let here = |ids: [&str; 3]| {
        let store = editor.read();
        ids.map(|id| store.world.entity_for(id).is_some())
    };
    let opened = here(["a0", "a1", "a90"]);

    let mut game = TickLoop::with_scene_store(Arc::clone(&editor), crate::TickMode::default(), 0);
    game.set_blocking_level_loads(true);
    game.load_world_roles(&play, project.path());
    let mut session = crate::embed::PieSession::new(game, Some(play.display().to_string()));
    session.tick();
    let started = here(["a0", "a1", "a90"]);
    let has_absent = !absent::areas(&editor.read().world).is_empty();
    let has_layer = layers::set_on(&editor.read().world, "quest", true);
    session.tick();
    let on = here(["a0", "a1", "a90"]);
    session.shutdown();
    pulsar_content::set_current(before);

    assert_eq!(opened, [true; 3], "the editor shows every layer");
    assert_eq!(started, [true, false, true]);
    assert!(has_layer);
    assert_eq!(on, [true; 3]);
    assert!(!has_absent);
}

/// A requested level streams around the camera while the game ticks, and
/// the next level takes over whole.
#[test]
fn a_requested_level_streams_around_the_viewer() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().unwrap();
    let level = |name: &str, streams: bool| {
        let file = project.path().join(format!("{name}.level"));
        std::fs::write(file, row_of_blocks(name, streams)).unwrap();
    };
    level("a", true);
    level("b", false);

    let before = pulsar_content::current();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));
    let mut game = TickLoop::new(crate::TickMode::default(), 0);
    game.set_blocking_level_loads(true);
    game.request_level("a.level");
    game.tick_once();
    let loaded = game.current_level().map(str::to_owned);
    let start = (in_world(&game, "a0"), in_world(&game, "a90"));
    let shown = game.debug_snapshot().tables;
    let out = game.level_streaming().map(|streaming| {
        (
            streaming.is_streamed_out("a0"),
            streaming.is_streamed_out("a90"),
        )
    });

    engine_backend::scene::set_asset_focus(&game.scene_store, [900.0, 0.0, 0.0]);
    game.tick_once();
    let there = (in_world(&game, "a0"), in_world(&game, "a90"));

    game.request_level("b.level");
    game.tick_once();
    let next = (
        in_world(&game, "a90"),
        in_world(&game, "b0"),
        in_world(&game, "b90"),
        game.level_streaming().is_some(),
    );
    let shown_whole = game.debug_snapshot().tables;
    // Nothing of the first level comes back.
    engine_backend::scene::set_asset_focus(&game.scene_store, [0.0; 3]);
    game.tick_once();
    let ghost = in_world(&game, "a0");
    pulsar_content::set_current(before);

    assert_eq!(loaded.as_deref(), Some("a.level"));
    assert_eq!(start, (true, false), "around the start");
    assert_eq!(out, Some((false, true)), "absent because its cell is out");
    assert_eq!(shown.len(), 1, "its cells, and no frame");
    let row = shown[0].rows.first().unwrap();
    assert_eq!(row.len(), shown[0].columns.len());
    assert_eq!(row[1..3], ["Loaded", "The viewer"]);
    assert!(shown_whole.is_empty(), "nothing of a whole level streams");
    assert_eq!(there, (false, true), "around the camera");
    assert_eq!(next, (false, true, true, false), "the next level is whole");
    assert!(!ghost);
}

/// The log of a test.
#[derive(Clone, Default)]
struct Log(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A script looks for an object whose cell is out: it finds nothing, as for one
/// that does not exist, and the log names the object, once.
#[test]
fn a_script_that_misses_what_is_out_is_told_so() {
    use pulsar_script_vm::{Host, Value};
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("a.level"), row_of_blocks("a", true)).unwrap();
    let before = pulsar_content::current();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));
    let mut game = TickLoop::new(crate::TickMode::default(), 0);
    game.set_blocking_level_loads(true);
    game.request_level("a.level");
    game.tick_once();

    let runtime = crate::scripting::new_runtime();
    let find = runtime.natives().get("world::find_by_stable_id").unwrap();
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let mut found = Vec::new();
    {
        let _logged = tracing::subscriber::set_default(subscriber);
        for _ in 0..2 {
            for id in ["a0", "a90", "nowhere"] {
                let mut store = game.scene_store.write();
                let mut host = Host::new(&mut store.world, Entity::DANGLING);
                found.push(find.call(&mut host, &mut [Value::from(id)]).unwrap());
            }
            game.tick_once();
        }
    }
    pulsar_content::set_current(before);

    let nothing = Value::Entity(Entity::DANGLING);
    assert_ne!(found[0], nothing, "it is there");
    assert_eq!((&found[1], &found[2]), (&nothing, &nothing));
    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert_eq!(log.matches("\"a90\"").count(), 1, "{log}");
    assert!(!log.contains("\"a0\"") && !log.contains("nowhere"), "{log}");
}

/// A plugin's listener: the cells it was told are in, by the level's first
/// object of the test that plays it.
mod heard {
    use engine_backend::scene::level_streaming::events::{CellEventsRegistration, CellId};
    use std::collections::HashSet;

    #[derive(Default)]
    pub struct Heard(pub HashSet<CellId>);

    pulsar_plugins::inventory::submit! {
        CellEventsRegistration {
            origin: "engine:level_flow_test",
            name: "test.heard",
            changed: |world, _, changes| {
                let heard = world.extension::<std::sync::Mutex<Heard>>();
                let mut heard = heard.lock().unwrap();
                for cell in &changes.loaded {
                    assert!(heard.0.insert(cell.id));
                }
                for cell in &changes.unloaded {
                    assert!(heard.0.remove(&cell.id));
                }
            },
        }
    }
}

/// What lies ahead of a viewer on the move comes in before one that stands
/// where they are would have it.
#[test]
fn what_lies_ahead_of_a_fast_viewer_comes_in_early() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("a.level"), row_of_blocks("a", true)).unwrap();
    let before = pulsar_content::current();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));
    let dt = Duration::from_millis(20);
    let mut game = TickLoop::new(crate::TickMode::Fixed { dt }, 0);
    game.set_blocking_level_loads(true);
    game.request_level("a.level");
    game.tick_once();
    let mut go = |x: f64| {
        engine_backend::scene::set_asset_focus(&game.scene_store, [x, 0.0, 0.0]);
        game.tick_once();
        (in_world(&game, "a48"), in_world(&game, "a55"))
    };
    // To 300 m at 100 m/s. The way ahead is as long as the load range at most:
    // 480 m is within the range of its end, 550 m is not.
    let moving = (0..=150).map(|tick| go(f64::from(tick) * 2.0)).last();
    let standing = (0..50).map(|_| go(300.0)).last();
    pulsar_content::set_current(before);

    assert_eq!(moving, Some((true, false)));
    assert_eq!(standing, Some((false, false)));
}

/// A place far from the viewer is asked for, gets ready and is left again; a
/// listener is told of every cell, and the level's end ends both.
#[test]
fn a_far_place_is_ready_before_anyone_goes_there() {
    use engine_backend::scene::level_streaming::{sources, AreaState, StreamingSource};
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().unwrap();
    for (name, streams) in [("a", true), ("b", false)] {
        let file = project.path().join(format!("{name}.level"));
        std::fs::write(file, row_of_blocks(name, streams)).unwrap();
    }
    let before = pulsar_content::current();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));
    let mut game = TickLoop::new(crate::TickMode::default(), 0);
    game.set_blocking_level_loads(true);
    let store = Arc::clone(&game.scene_store);
    let add = || sources::add(&store.read().world, StreamingSource::at([900.0, 0.0, 0.0]));
    let state = |id| sources::area_state(&store.read().world, id);
    let heard = || {
        let heard = store
            .read()
            .world
            .extension::<std::sync::Mutex<heard::Heard>>();
        let cells = heard.lock().unwrap().0.len();
        cells
    };

    game.request_level("a.level");
    game.tick_once();
    game.tick_once();
    let near = heard();
    let id = add();
    game.tick_once();
    let asked = (in_world(&game, "a0"), in_world(&game, "a90"), state(id));
    let both = heard();
    sources::remove(&store.read().world, id);
    game.tick_once();
    let left = (in_world(&game, "a90"), heard());
    let id = add();

    game.request_level("b.level");
    game.tick_once();
    let ended = (state(id), heard());
    let id = add();
    game.tick_once();
    let whole = state(id);
    pulsar_content::set_current(before);

    assert!(near > 0);
    assert_eq!(asked, (true, true, AreaState::Ready));
    assert!(both > near, "{both} {near}");
    assert_eq!(left, (false, near));
    assert_eq!(ended, (AreaState::Unknown, 0));
    assert_eq!(whole, AreaState::Ready, "a level that does not stream");
}

/// Where the player's character is, in a streaming level that is a row of
/// blocks. The camera stays at its start.
struct Travels {
    game: TickLoop,
}

impl Travels {
    fn pawn(&self) -> Option<pulsar_scenedb::Entity> {
        let driver = self.game.scripts.as_ref()?;
        driver.lock().ok()?.possessed_pawn()
    }

    fn put(&self, x: f64) {
        let store = self.game.scene_store.read();
        let mut place = TransformValue::default();
        place.position = [x, 0.0, 0.0];
        set_world_transform(&store.world, self.pawn().expect("she plays"), place);
    }

    /// The blocks in the world, by their numbers; no two have one id.
    fn blocks(&self) -> Vec<u32> {
        let store = self.game.scene_store.read();
        let ids = store.world.query::<&engine_backend::scene::StableId>();
        let numbers = ids.filter_map(|(_, id)| id.0.strip_prefix('a')?.parse().ok());
        let mut numbers: Vec<u32> = numbers.collect();
        numbers.sort_unstable();
        assert!(numbers.windows(2).all(|two| two[0] != two[1]));
        numbers
    }

    /// After a tick, all within the range of the start and of `x` is there.
    #[track_caller]
    fn assert_near(&mut self, x: f64) {
        self.game.tick_once();
        let blocks = self.blocks();
        let near = |place: f64| (place - x).abs().min(place) <= 100.0;
        for number in (0..100).filter(|n| near(f64::from(*n) * 10.0)) {
            assert!(blocks.contains(&number), "a{number} is not there, near {x}");
        }
    }

    /// [`Self::assert_near`], and nothing that is well beyond the range.
    #[track_caller]
    fn assert_around(&mut self, x: f64) {
        self.assert_near(x);
        for number in self.blocks() {
            let place = f64::from(number) * 10.0;
            let far = (place - x).abs().min(place);
            assert!(far < 130.0, "a{number} is there, far from {x}");
        }
    }
}

/// Pausing, jumping while it is paused, turning back at every tick and a new
/// character: the level is there around where the player is after each, whole and
/// once, and no game time passes in a pause.
#[test]
fn a_level_streams_through_pauses_jumps_and_a_new_character() {
    use crate::scripting::test_fixtures as fixtures;
    use crate::scripting::WorldCommand;
    use pulsar_scene_model::presentation;

    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = fixtures::role_project();
    let mut level: serde_json::Value = serde_json::from_str(&row_of_blocks("a", true)).unwrap();
    for (role, name) in [
        ("game_mode_blueprint", "Mode"),
        ("game_state_blueprint", "State"),
        ("player_controller_blueprint", "Pad"),
        ("player_character_blueprint", "Hero"),
    ] {
        level["world_settings"][role] = format!("src/classes/{name}/graph_save.json").into();
    }
    std::fs::write(project.path().join("a.level"), level.to_string()).unwrap();
    let _installed = Installed::new(project.path());
    let dt = Duration::from_millis(20);
    let mut game = TickLoop::new(crate::TickMode::Fixed { dt }, 0);
    fixtures::install_log(&mut game.enable_scripting(project.path()).lock().unwrap());
    game.set_blocking_level_loads(true);
    game.request_level("a.level");
    let mut travels = Travels { game };
    for _ in 0..20 {
        travels.game.tick_once();
    }
    let first = travels.pawn().expect("she plays");
    travels.assert_around(0.0);

    travels.put(400.0);
    travels.assert_around(400.0);

    // A menu pauses the game, and its map sends her elsewhere.
    let pause = |travels: &Travels, paused| {
        let mut store = travels.game.scene_store.write();
        presentation::of(&mut store.world).set_game_paused(paused);
    };
    pause(&travels, true);
    let before = travels.game.tick_once().elapsed;
    travels.assert_around(400.0);
    travels.put(800.0);
    travels.assert_around(800.0);
    assert_eq!(travels.game.tick_once().elapsed, before);
    pause(&travels, false);
    travels.assert_around(800.0);

    // The editor's pause: nothing goes on until the game does.
    travels.game.set_paused(true);
    let there = travels.blocks();
    travels.put(400.0);
    for _ in 0..5 {
        travels.game.tick_once();
    }
    assert_eq!(travels.blocks(), there);
    travels.game.set_paused(false);
    travels.assert_around(400.0);

    // To and fro over the edge of the range.
    for turn in 0..40 {
        let x = if turn % 2 == 0 { 700.0 } else { 400.0 };
        travels.put(x);
        // (What lies ahead of that speed may be there too.)
        travels.assert_near(x);
    }
    for _ in 0..40 {
        travels.game.tick_once();
    }
    travels.assert_around(400.0);

    // She dies far from where she comes to again, twice in a row.
    travels.put(400.0);
    travels.game.tick_once();
    for _ in 0..2 {
        let driver = travels.game.scripts.clone().expect("scripts");
        let mut driver = driver.lock().unwrap();
        let mut store = travels.game.scene_store.write_traced();
        let command = WorldCommand::SetPlayerSpawnPoint {
            player: 0,
            position: [850.0, 0.0, 0.0],
        };
        driver.apply_commands(&mut store.world, vec![command], &mut Default::default());
        driver.respawn_now(&mut store.world, 0);
    }
    for _ in 0..20 {
        travels.game.tick_once();
        travels.blocks();
    }
    assert_ne!(travels.pawn().expect("she plays again"), first);
    travels.assert_around(850.0);
}

const PLANET: &str = "ffffffff-0000-4000-8000-000000000000";

fn on_planet(n: u32) -> String {
    format!("{n:08x}-0000-4000-8000-000000000000")
}

/// The level `name`, split into regions: a planet in the middle with 100 blocks
/// on it, 10 m apart, and a block of its own far away.
fn write_planet_level(root: &Path, name: &str) {
    let object = |id: &str, parent: Option<&str>, x: f64, props: serde_json::Value| {
        serde_json::json!({
            "id": id, "name": id, "object_type": "Empty", "parent": parent,
            "transform": {
                "position": [x, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]
            },
            "visible": true, "locked": false, "props": props,
        })
    };
    let none = || serde_json::json!({});
    let marked = serde_json::json!({ "rigid_frame": true });
    let mut objects = vec![object(PLANET, None, 0.0, marked)];
    objects
        .extend((0..100).map(|n| object(&on_planet(n), Some(PLANET), f64::from(n) * 10.0, none())));
    objects.push(object(&on_planet(100), None, 1.0e5, none()));
    let streamed = serde_json::json!(
        [{ "class_name": "LevelFlowStreamed", "enabled": true, "data": { "radius": 1.0 } }]
    );
    let components: serde_json::Map<_, _> = (0..=100)
        .map(|n| (on_planet(n), streamed.clone()))
        .collect();
    let level = serde_json::json!({
        "version": "2.3", "objects": objects, "components": components, "metadata": {},
        "world_settings": { "streaming_cell_size": 10.0, "streaming_load_range": 100.0 },
    });
    let file = root.join(name);
    std::fs::write(&file, level.to_string()).unwrap();
    level_files::split_into_regions(&file, name, |_| Default::default()).unwrap();
}

fn seconds(seconds: i64) -> FrameTime {
    FrameTime(seconds * 1_000_000_000)
}

/// The planet, which goes 1.5 m a second: it is at -900 m at 600 s.
fn kept_at_500() -> KeptFrames {
    KeptFrames {
        time: seconds(500),
        poses: vec![KeptPose {
            key: frames::frame_key(PLANET),
            id: PLANET.into(),
            above: frames::LEVEL_FRAME,
            pose: FramePose {
                position: [-750.0, 0.0, 0.0].into(),
                velocity: [-1.5, 0.0, 0.0].into(),
                ..FramePose::still_at(seconds(500))
            },
        }],
    }
}

fn now(game: &TickLoop) -> FrameTime {
    frames::frame_time(&game.scene_store.read().world)
}

fn planet_x(game: &TickLoop) -> Option<f64> {
    let world = &game.scene_store.read().world;
    let planet = world.entity_for(PLANET)?;
    Some(frames::pose_of(world, planet)?.position.x)
}

/// Load `level` across ticks, until a part of it is in the world.
fn hydrate_first_step(game: &mut TickLoop, level: &str) {
    game.levels.is_slow = true;
    game.request_level(level);
    let started = std::time::Instant::now();
    while !matches!(game.levels.stage, Stage::Hydrating { .. }) {
        assert!(started.elapsed().as_secs() < 30, "the level never came");
        std::thread::sleep(Duration::from_millis(1));
        game.tick_once();
    }
    game.levels.is_slow = false;
}

/// Kept poses are there before the surroundings are chosen, whether they are
/// given before the level is asked for, while it is on its way, or while
/// another one is still played.
#[test]
fn a_level_opens_around_where_its_frames_are_now() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().unwrap();
    write_planet_level(project.path(), "planet.level");
    let first = project.path().join("first.level");
    std::fs::write(first, row_of_blocks("a", false)).unwrap();

    let before = pulsar_content::current();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));
    let mut found = Vec::new();
    for case in ["before", "on its way", "another is played"] {
        let mut game = TickLoop::new(crate::TickMode::default(), 0);
        if case == "another is played" {
            game.request_level("first.level");
            game.process_level_requests().unwrap();
        }
        if case == "another is played" {
            game.request_level("planet.level");
        }
        if case == "on its way" {
            hydrate_first_step(&mut game, "planet.level");
        }
        game.start_frame_time(seconds(500), Some(kept_at_500()));
        let time_of_the_last = now(&game);
        if case == "before" {
            game.request_level("planet.level");
        }
        // The shared clock went on while the level was read.
        game.set_frame_time(seconds(600));
        let loaded = game.process_level_requests();
        let is_here = |n| in_world(&game, &on_planet(n));
        let blocks = (is_here(90), is_here(0));
        let x = planet_x(&game);
        found.push((case, loaded, blocks, x, now(&game), time_of_the_last));
    }
    pulsar_content::set_current(before);

    for (case, loaded, blocks, x, now, time_of_the_last) in found {
        assert_eq!(loaded, Ok(()), "{case}");
        assert_eq!(x, Some(-900.0), "{case}");
        assert_eq!(blocks, (true, false), "{case}: what is there by now");
        assert_eq!(now, seconds(600), "{case}");
        let last = if case == "another is played" { 0 } else { 500 };
        assert_eq!(time_of_the_last, seconds(last), "{case}");
    }
}

/// The content folder `root` for as long as this lives.
struct Installed(Option<ContentRoot>);

impl Installed {
    fn new(root: &Path) -> Self {
        let before = pulsar_content::current();
        pulsar_content::set_current(Some(ContentRoot::project(root)));
        Self(before)
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        pulsar_content::set_current(self.0.take());
    }
}

/// Every level starts a new shot, whatever camera the view has: one that
/// gameplay pushes stays the same camera from level to level.
#[test]
fn a_level_that_begins_is_a_camera_cut() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().expect("a folder for the levels");
    for name in ["first.level", "second.level"] {
        std::fs::write(project.path().join(name), row_of_blocks("a", false))
            .expect("the level is written");
    }
    let _installed = Installed::new(project.path());
    let mut game = TickLoop::new(crate::TickMode::default(), 0);
    let cuts =
        |game: &TickLoop| pulsar_scene_model::camera_cuts::count(&game.scene_store.read().world);
    for level in ["first.level", "second.level", "first.level"] {
        let before = cuts(&game);
        game.request_level(level);
        game.process_level_requests().expect("the level loads");
        assert_eq!(game.current_level(), Some(level));
        let begun = cuts(&game);
        assert_ne!(begun, before, "{level}");
        game.tick_once();
        assert_eq!(cuts(&game), begun, "{level}: once");
    }
}

/// A host whose clock belongs to the next level already does not make the one
/// that is still played leap there.
#[test]
fn a_level_keeps_its_time_while_the_next_one_is_prepared() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().unwrap();
    write_planet_level(project.path(), "first.level");
    write_planet_level(project.path(), "planet.level");
    let _installed = Installed::new(project.path());
    let mut game = TickLoop::new(crate::TickMode::default(), 0);
    game.request_level("first.level");
    game.process_level_requests().unwrap();

    // The worker has not answered yet.
    let (answer, result) = std::sync::mpsc::channel();
    let request = Request::Level("planet.level".into());
    game.levels.stage = Stage::Preparing { request, result };
    game.start_frame_time(seconds(500), Some(kept_at_500()));
    for _ in 0..2 {
        game.set_frame_time(seconds(600));
        let before = now(&game);
        game.tick_once();
        let went = now(&game).seconds_since(before);
        assert!(went > 0.0 && went < 1.0, "{went} s in a tick");
        assert_eq!(planet_x(&game), Some(0.0));
    }
    drop(answer);

    // The time still counts for the next one.
    game.request_level("planet.level");
    game.process_level_requests().unwrap();
    assert_eq!((planet_x(&game), now(&game)), (Some(-900.0), seconds(600)));
}

/// The same while the level before it is only on its way in.
#[test]
fn kept_poses_are_for_the_level_that_was_asked_for_last() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().unwrap();
    write_planet_level(project.path(), "first.level");
    write_planet_level(project.path(), "planet.level");
    let _installed = Installed::new(project.path());
    let mut game = TickLoop::new(crate::TickMode::default(), 0);
    hydrate_first_step(&mut game, "first.level");
    game.request_level("planet.level");
    game.start_frame_time(seconds(500), Some(kept_at_500()));
    let started = std::time::Instant::now();
    while game.current_level() != Some("first.level") {
        assert!(started.elapsed().as_secs() < 30, "the level never came");
        game.set_frame_time(seconds(600));
        game.tick_once();
    }
    // It went on by the time the load took.
    assert!(now(&game) < seconds(60), "{:?}", now(&game));
    assert_eq!(planet_x(&game), Some(0.0));

    game.process_level_requests().unwrap();
    assert_eq!(game.current_level(), Some("planet.level"));
    assert_eq!((planet_x(&game), now(&game)), (Some(-900.0), seconds(600)));
}

#[test]
fn a_load_that_fails_leaves_no_time_and_no_poses() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().unwrap();
    write_planet_level(project.path(), "planet.level");
    let _installed = Installed::new(project.path());
    let mut game = TickLoop::new(crate::TickMode::default(), 0);
    game.start_frame_time(seconds(500), Some(kept_at_500()));
    game.set_frame_time(seconds(600));
    game.request_level("missing.level");
    assert!(game.process_level_requests().is_err());
    assert_eq!(now(&game), seconds(0));
    game.request_level("planet.level");
    game.process_level_requests().unwrap();
    assert_eq!((planet_x(&game), now(&game)), (Some(0.0), seconds(0)));

    // And with a level that goes on.
    game.request_level("missing.level");
    game.start_frame_time(seconds(500), Some(kept_at_500()));
    game.set_frame_time(seconds(600));
    assert!(game.process_level_requests().is_err());
    game.tick_once();
    assert!(now(&game) < seconds(1), "{:?}", now(&game));
    assert_eq!(planet_x(&game), Some(0.0));
}

/// What a save has of the frames, against what the host says.
#[test]
fn the_host_goes_before_the_save() {
    let host_kept = KeptFrames {
        time: seconds(650),
        poses: Vec::new(),
    };
    // What the host starts with, the time then, and how many poses there are.
    let cases = [
        (None, 500, 1),
        (Some((seconds(700), None)), 700, 1),
        (Some((seconds(700), Some(host_kept))), 700, 0),
    ];
    for (start, time, poses) in cases {
        let mut game = TickLoop::new(crate::TickMode::default(), 0);
        if let Some((time, kept)) = start {
            game.start_frame_time(time, kept);
        }
        game.set_frame_time(seconds(800));
        game.expect_frames(Some(kept_at_500()));
        assert_eq!(now(&game), seconds(time));
        let kept = frames::keep_frames(&game.scene_store.read().world);
        assert_eq!(kept.poses.len(), poses);
        // The time for this tick is not lost.
        game.settle_frames();
        assert_eq!(now(&game), seconds(800));
    }
}

/// A headless game that is quit while a level is on its way ends at once (RT-002): the request is
/// dropped, nothing of the load goes on, and the loop can be thrown away while the worker that
/// prepares the level may still run.
#[test]
fn a_game_quits_in_the_middle_of_a_level_load() {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().unwrap();
    for name in ["a", "b"] {
        let file = project.path().join(format!("{name}.level"));
        std::fs::write(file, row_of_blocks(name, false)).unwrap();
    }
    let before = pulsar_content::current();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));
    let headless = || {
        let mut game = TickLoop::new(crate::TickMode::default(), 0);
        game.set_session_kind(pulsar_world_registry::SessionKind::Headless);
        game
    };

    // Just asked for (the worker may still be preparing it), partly in the world, and partly in
    // the world in place of a level that was played.
    for case in ["just asked for", "partly in the world", "switching levels"] {
        let mut game = headless();
        if case == "switching levels" {
            game.request_level("a.level");
            game.process_level_requests().unwrap();
        }
        if case == "just asked for" {
            game.levels.is_slow = true;
            game.request_level("b.level");
            game.tick_once();
        } else {
            hydrate_first_step(&mut game, "b.level");
            assert!(!in_world(&game, "b99"), "{case}: not whole yet");
        }
        assert!(game.level_load_pending(), "{case}: still loading");

        game.end_session();

        assert!(!game.level_load_pending(), "{case}");
        assert!(!game.control().is_loading(), "{case}");
        assert_eq!(game.current_level(), None, "{case}");
        assert!(!in_world(&game, "a0"), "{case}: the level before ended");
        // A tick that still comes takes the load no further.
        game.tick_once();
        assert!(!game.level_load_pending(), "{case}");
        assert!(!in_world(&game, "b99"), "{case}");
        // Ending twice (a host that quits, then drops the loop) is harmless.
        game.end_session();
        drop(game);
    }
    pulsar_content::set_current(before);
}
