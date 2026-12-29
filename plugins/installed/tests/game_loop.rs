//! A whole game loop from Blueprints alone, packaged and run headless
//! (`docs/public/docs/engine-dev/gameplay/gameplay-framework.md`): the game mode damages the player,
//! their `HealthComponent` reports it, they die, the mode scores it and
//! respawns them at a checkpoint, they die again, the match is lost and the
//! level restarts with the score and the health back to where they began.

#![expect(clippy::disallowed_methods)]

use std::sync::{Arc, Mutex};

use installed_plugins as _;

use engine_backend::scene::{attachments, SceneWorldExt, Transform};
use installed_plugins::gameplay_plugin::health::HealthComponent;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_script_vm::Value as Script;
use pulsar_traits::builtin::{GAME_MODE_ROLE, PLAYER_CHARACTER_ROLE};
use serde_json::{json, Value};

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{level, package_loose, write, write_class, Graph};

/// The installed content and the engine's project are the process's.
static ONE_GAME: Mutex<()> = Mutex::new(());

/// The rules: hurt the player at set ticks, score their deaths, respawn them
/// after the first and lose at the second, then restart.
fn rules_graph() -> Value {
    let mut g = Graph::default();
    g.event("start", "event::on::Rules.on_game_start", &[]);
    g.native(
        "checkpoint",
        "game::set_spawn_point",
        json!({ "x": 5.0, "y": 0.0, "z": 0.0 }),
        &[("x", "f64"), ("y", "f64"), ("z", "f64")],
    );
    g.then("start", "Body", "checkpoint");
    g.event(
        "joined",
        "event::on::Rules.on_player_joined",
        &[("player_id", "u32")],
    );
    g.event("over", "event::on::Rules.on_game_end", &[]);

    g.event("tick", "on_tick", &[("delta_time", "f64")]);
    g.increment("counted", "ticks");
    g.then("tick", "Body", "counted");
    g.node(
        "player",
        "native::game::player",
        json!({}),
        &[],
        &[("result", "entity")],
    );
    let mut from = ("counted".to_owned(), "exec_out".to_owned());
    for (index, (at, amount)) in [(3, 40.0), (8, 100.0), (16, 100.0)].into_iter().enumerate() {
        let branch = format!("at{index}");
        g.when_equals(&branch, "ticks", at);
        g.then(&from.0, &from.1, &branch);
        let hurt = format!("hurt{index}");
        g.native(
            &hurt,
            "game::apply_damage",
            json!({ "amount": amount }),
            &[("target", "entity"), ("amount", "f64")],
        );
        g.wire("player", "result", &hurt, "target");
        g.then(&branch, "True", &hurt);
        from = (branch, "False".to_owned());
    }

    // Any death: ten points, then respawn or lose.
    g.global_event("died", "event::on::Died", &[]);
    g.increment("counted_death", "deaths");
    g.get("score_get", "score", "i64");
    g.node(
        "score_add",
        "add",
        json!({ "b": 10 }),
        &[("a", "i64"), ("b", "i64")],
        &[("result", "i64")],
    );
    g.set("scored", "score", "i64", json!({}));
    g.wire("score_get", "value", "score_add", "a");
    g.wire("score_add", "result", "scored", "value");
    g.when_equals("first", "deaths", 1);
    g.native("respawn", "game::respawn_player", json!({}), &[]);
    g.when_equals("second", "deaths", 2);
    g.native(
        "lose",
        "game::end_match",
        json!({ "won": false }),
        &[("won", "bool")],
    );
    g.then("died", "Body", "counted_death");
    g.then("counted_death", "exec_out", "scored");
    g.then("scored", "exec_out", "first");
    g.then("first", "True", "respawn");
    g.then("first", "False", "second");
    g.then("second", "True", "lose");

    g.global_event("ended", "event::on::MatchEnded", &[("won", "bool")]);
    g.native("again", "game::restart_level", json!({}), &[]);
    g.then("ended", "Body", "again");

    g.blueprint(
        &[
            ("ticks", "i64", "0"),
            ("deaths", "i64", "0"),
            ("score", "i64", "0"),
        ],
        &["pulsar.GameMode"],
    )
}

/// The character: remembers the health it last heard of.
fn hero_graph() -> Value {
    let mut g = Graph::default();
    g.event("spawned", "event::on::Hero.on_spawned", &[]);
    g.event(
        "possessed",
        "event::on::Hero.on_possessed",
        &[("controller_id", "u64")],
    );
    g.event("unpossessed", "event::on::Hero.on_unpossessed", &[]);
    g.event("changed", "event::on::HealthChanged", &[("health", "f64")]);
    g.set("note", "heard", "f64", json!({}));
    g.wire("changed", "health", "note", "value");
    g.then("changed", "Body", "note");
    g.blueprint(&[("heard", "f64", "-1.0")], &["pulsar.PlayerCharacter"])
}

/// What one tick left.
#[derive(Clone, Debug)]
struct Seen {
    pawn: Option<u64>,
    possessed: bool,
    x: f64,
    health: Option<f32>,
    heard: Option<f64>,
    deaths: Option<i64>,
    score: Option<i64>,
    result: Option<bool>,
}

fn see(game: &TickLoop) -> Seen {
    let driver = game.scripts.as_ref().expect("scripting").lock().unwrap();
    let variable = |entity, name: &str| {
        let id = driver.instance_of(entity)?;
        driver.runtime().variable(id, name).cloned()
    };
    let int = |value| match value {
        Some(Script::Int(value)) => Some(value),
        _ => None,
    };
    let mode = driver.role_entity(GAME_MODE_ROLE);
    let pawn = driver.role_entity(PLAYER_CHARACTER_ROLE);
    let store = game.scene_store.read();
    let world = &store.world;
    let health = pawn.and_then(|pawn| {
        attachments::instances(world, pawn)
            .into_iter()
            .find_map(|c| world.get::<HealthComponent>(c).map(|h| h.health))
    });
    Seen {
        pawn: pawn.map(|p| p.bits()),
        possessed: pawn.is_some() && driver.possessed_pawn() == pawn,
        x: pawn
            .and_then(|p| Some(world.get::<Transform>(p)?.load().position[0]))
            .unwrap_or(0.0),
        health,
        heard: pawn.and_then(|p| match variable(p, "heard") {
            Some(Script::Float(value)) => Some(value),
            _ => None,
        }),
        deaths: mode.and_then(|m| int(variable(m, "deaths"))),
        score: mode.and_then(|m| int(variable(m, "score"))),
        result: driver.match_result(),
    }
}

#[test]
fn a_blueprint_game_loop_without_polling_or_rust() {
    let _one = ONE_GAME.lock().unwrap_or_else(|p| p.into_inner());
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Loop Game\"\nengine_version = \"nightly\"\n",
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/a.level", "levels": [] }"#,
    );
    write_class(
        root,
        "Rules",
        "9c000000-0000-4000-8000-000000000001",
        &rules_graph(),
        json!([]),
    );
    write_class(
        root,
        "Hero",
        "9c000000-0000-4000-8000-000000000002",
        &hero_graph(),
        json!([{
            "slot_id": "9c000000-0000-4000-8000-0000000000b1",
            "class_name": "HealthComponent", "enabled": true, "data": {}
        }]),
    );
    write(
        &root.join("scene/a.level"),
        &level(
            vec![],
            json!({}),
            json!({
                "game_mode_blueprint": "classes/Rules.class/graph_save.json",
                "player_character_blueprint": "classes/Hero.class/graph_save.json"
            }),
        ),
    );
    let out = tempfile::tempdir().unwrap();
    package_loose(root, out.path());
    let content = ContentRoot::open(out.path().join("Content")).unwrap();
    content.install();

    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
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
                sink.lock().unwrap().push(see(game));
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
        "lost, then restarted\n{timeline}"
    );

    // Damage: health drops and the character hears it.
    let hurt = seen
        .iter()
        .find(|s| s.health == Some(60.0) && s.heard == Some(60.0))
        .unwrap_or_else(|| panic!("never damaged\n{timeline}"));
    assert!(hurt.possessed, "{timeline}");
    // Death and respawn: a new pawn, full health, at the checkpoint, possessed.
    let back = seen
        .iter()
        .find(|s| s.pawn.is_some() && s.pawn != hurt.pawn && s.possessed && s.deaths == Some(1))
        .unwrap_or_else(|| panic!("never respawned\n{timeline}"));
    assert_eq!(
        (back.health, back.score, back.x),
        (Some(100.0), Some(10), 5.0),
        "{timeline}"
    );
    // The second death loses the match.
    let lost = seen
        .iter()
        .position(|s| s.result == Some(false))
        .unwrap_or_else(|| panic!("never lost\n{timeline}"));
    assert_eq!(seen[lost].score, Some(20), "{timeline}");
    // Restart: the score, the result and the health begin again.
    assert!(
        seen[lost..].iter().any(|s| s.result.is_none()
            && s.score == Some(0)
            && s.health == Some(100.0)
            && s.possessed),
        "{timeline}"
    );
}
