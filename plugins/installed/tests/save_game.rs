//! Saved games in a packaged game, end to end with every installed plugin
//! (`.agents/SAVE_GAMES.md`): a Blueprint saves with the `Save Game` node
//! while a physics body falls, plays on, and loads with the `Load Game` node.

use std::sync::{Arc, Mutex};

use installed_plugins as _;

use engine_backend::scene::{SceneWorldExt, Transform};
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::save::SaveStore;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_script_vm::Value as Script;
use serde_json::{json, Value};

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{component, level, object, package_loose, write, write_class, Graph};

/// `begin_play` starts a new game with one coin. The second tick finds 41
/// more; tick 5 saves; tick 20 (tick 5 is restored, so it comes again) loads.
fn player_graph() -> Value {
    let mut g = Graph::default();
    g.event("begin", "begin_play", &[]);
    g.set("start", "coins", "i64", json!({ "value": 1 }));
    g.then("begin", "Body", "start");

    g.event("tick", "on_tick", &[("delta_time", "f64")]);
    g.increment("counted", "ticks");
    g.then("tick", "Body", "counted");
    g.when_equals("at_two", "ticks", 2);
    g.set("find", "coins", "i64", json!({ "value": 42 }));
    g.when_equals("at_five", "ticks", 5);
    g.native(
        "save",
        "save::save",
        json!({ "slot": "slot one" }),
        &[("slot", "String")],
    );
    g.when_equals("at_twenty", "ticks", 20);
    g.native(
        "load",
        "save::load",
        json!({ "slot": "slot one" }),
        &[("slot", "String")],
    );
    g.then("counted", "exec_out", "at_two");
    g.then("at_two", "True", "find");
    g.then("at_two", "False", "at_five");
    g.then("at_five", "True", "save");
    g.then("at_five", "False", "at_twenty");
    g.then("at_twenty", "True", "load");

    g.global_event(
        "saved",
        "event::on::GameSaved",
        &[("slot", "String"), ("error", "String")],
    );
    g.increment("heard_saved", "saves_heard");
    g.then("saved", "Body", "heard_saved");
    g.global_event(
        "loaded",
        "event::on::GameLoaded",
        &[("slot", "String"), ("error", "String")],
    );
    g.increment("heard_loaded", "loads_heard");
    g.then("loaded", "Body", "heard_loaded");
    g.blueprint(
        &[
            ("coins", "i64", "0"),
            ("ticks", "i64", "0"),
            ("saves_heard", "i64", "0"),
            ("loads_heard", "i64", "0"),
        ],
        &[],
    )
}

#[derive(Clone, Debug)]
struct Seen {
    y: f64,
    coins: i64,
    ticks: i64,
    saves_heard: i64,
    loads_heard: i64,
}

fn see(game: &TickLoop) -> Option<Seen> {
    installed_plugins::physics_plugin::wait_idle(game.session());
    let store = game.scene_store.read();
    let y = store
        .world
        .get::<Transform>(store.world.entity_for("body")?)?
        .load()
        .position[1];
    let player = store.world.entity_for("player")?;
    let driver = game.scripts.as_ref()?.lock().unwrap();
    let id = driver.instance_of(player)?.to_owned();
    let int = |name: &str| match driver.runtime().variable(&id, name) {
        Some(Script::Int(value)) => *value,
        other => panic!("{name}: {other:?}"),
    };
    Some(Seen {
        y,
        coins: int("coins"),
        ticks: int("ticks"),
        saves_heard: int("saves_heard"),
        loads_heard: int("loads_heard"),
    })
}

#[test]
fn a_packaged_game_saves_and_loads_from_its_blueprints() {
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Save Game\"\nengine_version = \"nightly\"\n",
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/a.level", "levels": [] }"#,
    );
    write_class(
        root,
        "Player",
        "9b000000-0000-4000-8000-000000000001",
        &player_graph(),
        json!([]),
    );
    write(
        &root.join("scene/a.level"),
        &level(
            vec![object("body", 100.0), object("player", 0.0)],
            json!({
                "body": [component("RigidBodyComponent", json!({})), component("ColliderComponent", json!({}))],
                "player": [component("ClassInstance", json!({ "class": "", "class_name": "Player" }))],
            }),
            json!({ "gravity": [0.0, -9.81, 0.0] }),
        ),
    );
    let out = tempfile::tempdir().unwrap();
    package_loose(root, out.path());
    let content = ContentRoot::open(out.path().join("Content")).unwrap();
    assert!(
        !SaveStore::of_content(&content)
            .dir()
            .starts_with(content.root()),
        "a packaged game writes nothing into its own files"
    );
    content.install();

    let saves = tempfile::tempdir().unwrap();
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.set_save_dir(saves.path());
    game.enable_project_scripting().expect("scripting starts");
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let sink = Arc::clone(&seen);
    let report = standalone::run_headless_with(
        &mut game,
        &content,
        30,
        HeadlessHooks {
            after_load: None,
            after_tick: Some(Box::new(move |game: &mut TickLoop, _| {
                sink.lock().unwrap().extend(see(game));
            })),
        },
    )
    .expect("the headless run completes");
    let seen = seen.lock().unwrap().clone();
    let timeline = seen
        .iter()
        .map(|s| format!("{s:?}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert_eq!(
        report.levels_loaded,
        ["scene/a.level", "scene/a.level"],
        "{timeline}"
    );

    let saved = seen.iter().position(|s| s.ticks == 5).unwrap();
    let last = seen.iter().position(|s| s.ticks == 20).unwrap();
    let back = &seen[last + 1];
    assert_eq!(seen[saved].coins, 42, "{timeline}");
    assert_eq!(back.ticks, 6, "the tick after the saved one\n{timeline}");
    assert_eq!(back.coins, 42, "not begin_play's\n{timeline}");
    assert_eq!(seen[last].saves_heard, 1, "{timeline}");
    assert_eq!(
        (seen[last].loads_heard, seen.last().unwrap().loads_heard),
        (0, 1),
        "{timeline}"
    );
    // The body is back where it was, and falls on as it did, with its speed.
    assert!(seen[last].y < seen[saved].y - 0.1, "{timeline}");
    for tick in 0..8 {
        let (first, again) = (&seen[saved + tick], &seen[last + 1 + tick]);
        assert!((first.y - again.y).abs() < 1e-3, "{tick}: {timeline}");
    }

    let slots = SaveStore::at(saves.path()).slots();
    assert_eq!(slots.len(), 1);
    assert_eq!(
        (slots[0].slot.as_str(), slots[0].level.as_str()),
        ("slot one", "scene/a.level")
    );
}
