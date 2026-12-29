use super::*;
use engine_backend::scene::level_streaming::StreamingClassRegistration;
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
    // Nothing of the first level comes back.
    engine_backend::scene::set_asset_focus(&game.scene_store, [0.0; 3]);
    game.tick_once();
    let ghost = in_world(&game, "a0");
    pulsar_content::set_current(before);

    assert_eq!(loaded.as_deref(), Some("a.level"));
    assert_eq!(start, (true, false), "around the start");
    assert_eq!(out, Some((false, true)), "absent because its cell is out");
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
