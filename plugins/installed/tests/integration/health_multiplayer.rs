//! Health, damage and destruction with two players: the server damages an
//! object and destroys it when it dies, and each player's machine has its
//! health and then loses it. A player's machine that tries to damage it
//! changes nothing.

use std::time::{Duration, Instant};

use installed_plugins as _;
use installed_plugins::gameplay_plugin::health::HealthComponent;

use engine_backend::scene::attachments;
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_script_vm::Value as Script;
use pulsar_world_registry::SessionKind;
use serde_json::{json, Value};

use crate::common::blueprint_game::{
    component, level, object, package_loose, write, write_class, Graph,
};
use crate::common::session::session;

/// An object with health. `blow` 1 damages it by 40, 2 by 100; where the game
/// is decided, it destroys itself when it dies.
fn dummy() -> Value {
    let mut g = Graph::default();
    g.node(
        "me",
        "native::world::find_by_name",
        json!({ "name": "dummy" }),
        &[("name", "String")],
        &[("result", "entity")],
    );
    g.event("tick", "on_tick", &[("delta_time", "f64")]);
    let mut from = ("tick", "Body");
    for (blow, value, amount) in [("light", 1, 40.0), ("heavy", 2, 100.0)] {
        let (hurt, spent) = (format!("{blow}_hurt"), format!("{blow}_spent"));
        g.when_equals(blow, "blow", value);
        g.then(from.0, from.1, blow);
        g.native(
            &hurt,
            "game::apply_damage",
            json!({ "amount": amount }),
            &[("target", "entity"), ("amount", "f64")],
        );
        g.wire("me", "result", &hurt, "target");
        g.set(&spent, "blow", "i64", json!({ "value": 0 }));
        g.then(blow, "True", &hurt);
        g.then(&hurt, "exec_out", &spent);
        from = (blow, "False");
    }

    g.event("died", "event::on::Died", &[]);
    g.node(
        "decides",
        "native::game::has_authority",
        json!({}),
        &[],
        &[("result", "bool")],
    );
    g.node(
        "here",
        "branch",
        json!({}),
        &[("exec", "exec"), ("condition", "bool")],
        &[("True", "exec"), ("False", "exec")],
    );
    g.wire("decides", "result", "here", "condition");
    g.then("died", "Body", "here");
    g.native("gone", "world::destroy", json!({}), &[("entity", "entity")]);
    g.wire("me", "result", "gone", "entity");
    g.then("here", "True", "gone");

    g.blueprint(&[("blow", "i64", "0")], &[])
}

/// The game, packaged and installed as this process's content.
fn content(out: &std::path::Path) -> ContentRoot {
    let source = tempfile::tempdir().expect("a folder");
    let root = source.path();
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Targets\"\nengine_version = \"nightly\"\n",
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/a.level", "levels": [] }"#,
    );
    write_class(
        root,
        "Dummy",
        "9d000000-0000-4000-8000-000000000001",
        &dummy(),
        json!([{
            "slot_id": "9d000000-0000-4000-8000-0000000000b1",
            "class_name": "HealthComponent", "enabled": true, "data": {}
        }]),
    );
    let ground = json!([component(
        "ColliderComponent",
        json!({ "half_extents": [20.0, 0.5, 20.0] })
    )]);
    let parts = json!([
        component(
            "ClassInstance",
            json!({ "class": "", "class_name": "Dummy" })
        ),
        component("ReplicationComponent", json!({})),
    ]);
    write(
        &root.join("scene/a.level"),
        &level(
            vec![object("ground", -0.5), object("dummy", 0.5)],
            json!({ "ground": ground, "dummy": parts }),
            json!({ "player_start": [3.0, 1.5, 0.0] }),
        ),
    );
    package_loose(root, out);
    ContentRoot::open(out.join("Content")).expect("it was packaged")
}

fn new_game(kind: SessionKind) -> TickLoop {
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.enable_project_scripting().expect("scripting starts");
    game.set_session_kind(kind);
    game.set_blocking_level_loads(true);
    game.collect_script_problems(true);
    game
}

/// The server, then the two players' machines, in real time: the network is.
fn tick_until(games: &mut [TickLoop], what: &str, done: impl Fn(&[TickLoop]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done(games) {
        assert!(Instant::now() < deadline, "timed out: {what}");
        games.iter_mut().for_each(|game| {
            game.tick_once();
        });
        std::thread::sleep(HEADLESS_STEP);
    }
}

/// The dummy's health on a machine; `None` once it is not there.
fn health(game: &TickLoop) -> Option<f32> {
    let store = game.scene_store.read_traced();
    let world = &store.world;
    let dummy = world.entity_for("dummy")?;
    attachments::instances(world, dummy)
        .into_iter()
        .find_map(|c| world.get::<HealthComponent>(c).map(|h| h.health))
}

fn blow(game: &TickLoop) -> Option<i64> {
    let entity = game.scene_store.read_traced().world.entity_for("dummy")?;
    let driver = game.scripts.as_ref()?.lock().ok()?;
    let instance = driver.instance_of(entity)?;
    driver.runtime().variable(instance, "blow")?.as_int()
}

fn strike(game: &TickLoop, value: i64) {
    let entity = game.scene_store.read_traced().world.entity_for("dummy");
    let scripts = game.scripts.as_ref().expect("scripts");
    let mut driver = scripts.lock().expect("no panic");
    let instance = driver
        .instance_of(entity.expect("it is there"))
        .expect("it runs")
        .to_owned();
    let set = driver
        .runtime_mut()
        .set_variable(&instance, "blow", Script::Int(value));
    set.expect("it has the variable");
}

#[test]
fn two_players_see_the_server_damage_and_destroy_an_object() {
    let _session = session();
    let out = tempfile::tempdir().expect("a folder");
    let content = content(out.path());
    content.install();
    standalone::prepare_engine(&content).expect("the engine starts");

    let mut server = new_game(SessionKind::Headless);
    let address = server
        .serve(([127, 0, 0, 1], 0).into(), None, Some(2))
        .expect("listens")
        .to_string();
    let mut games = vec![server];
    for player in 0..2 {
        let mut game = new_game(SessionKind::Standalone);
        game.set_save_dir(content.root().join(format!("../player {player}")));
        game.connect(&address, None).expect("connects");
        games.push(game);
    }
    for game in &mut games {
        standalone::start_game(game, &content);
        game.process_level_requests().expect("the level loads");
    }
    tick_until(&mut games, "everyone is in", |games| {
        games[0].net_status().peers == 2
            && games
                .iter()
                .all(|game| health(game) == Some(100.0) && blow(game) == Some(0))
    });

    // A player's machine does not decide: it spends its blow and nothing changes.
    strike(&games[1], 1);
    tick_until(&mut games, "the player's blow is spent", |games| {
        blow(&games[1]) == Some(0)
    });
    for game in &games {
        assert_eq!(health(game), Some(100.0));
    }

    strike(&games[0], 1);
    tick_until(&mut games, "everyone has the damage", |games| {
        games.iter().all(|game| health(game) == Some(60.0))
    });

    strike(&games[0], 2);
    tick_until(&mut games, "it is gone everywhere", |games| {
        games.iter().all(|game| {
            game.scene_store
                .read_traced()
                .world
                .entity_for("dummy")
                .is_none()
        })
    });
    for game in &mut games {
        let problems = game.take_script_problems();
        assert!(problems.is_empty(), "{problems:?}");
    }
}
