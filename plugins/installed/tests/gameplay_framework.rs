//! The script nodes of the gameplay framework (`.agents/GAMEPLAY_FRAMEWORK_PLAN.md`),
//! each compiled from a Blueprint, packaged and run headless.

use std::collections::HashMap;
use std::sync::Mutex;

use installed_plugins as _;

use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_script_vm::Value as Script;
use pulsar_traits::builtin::{GAME_MODE_ROLE, GAME_STATE_ROLE};
use serde_json::{json, Value};

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{component, level, object, package_loose, write, write_class, Graph};

/// The installed content and the engine's project are the process's.
static ONE_GAME: Mutex<()> = Mutex::new(());

/// What the roles' variables hold after a run, by `(role, variable)`.
type Variables = HashMap<(&'static str, String), Script>;

/// A class of the test project: its name, graph and prefab components.
struct Class {
    name: &'static str,
    graph: Value,
    components: Value,
}

fn slot(n: u32, class: &str) -> Value {
    json!({
        "slot_id": format!("9d000000-0000-4000-8000-0000000000{n:02x}"),
        "class_name": class, "enabled": true, "data": {}
    })
}

/// Package the classes into one level and run it for `ticks`; what the roles'
/// `watch`ed variables hold at the end.
fn run(
    classes: Vec<Class>,
    objects: Vec<Value>,
    object_components: Value,
    settings: Value,
    ticks: u64,
    watch: &[(&'static str, &str)],
) -> Variables {
    let _one = ONE_GAME.lock().unwrap_or_else(|p| p.into_inner());
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Framework Game\"\nengine_version = \"nightly\"\n",
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/a.level", "levels": [] }"#,
    );
    for (index, class) in classes.into_iter().enumerate() {
        write_class(
            root,
            class.name,
            &format!("9d000000-0000-4000-8000-{:012}", index + 1),
            &class.graph,
            class.components,
        );
    }
    write(
        &root.join("scene/a.level"),
        &level(objects, object_components, settings),
    );
    let out = tempfile::tempdir().unwrap();
    package_loose(root, out.path());
    let content = ContentRoot::open(out.path().join("Content")).unwrap();
    content.install();

    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.enable_project_scripting().expect("scripting starts");
    let report = standalone::run_headless_with(
        &mut game,
        &content,
        ticks,
        HeadlessHooks {
            after_load: None,
            after_tick: None,
        },
    )
    .expect("the headless run completes");
    assert!(report.problems.is_empty(), "{:?}", report.problems);

    let driver = game.scripts.as_ref().expect("scripting").lock().unwrap();
    let mut seen = Variables::new();
    for &(role, name) in watch {
        let value = driver
            .role_entity(role)
            .and_then(|entity| driver.instance_of(entity))
            .and_then(|id| driver.runtime().variable(id, name).cloned());
        if let Some(value) = value {
            seen.insert((role, name.to_owned()), value);
        }
    }
    seen
}

/// The methods a game mode must implement, then `ticks` counted on every tick.
fn mode_graph() -> Graph {
    let mut g = Graph::default();
    g.event("start", "event::on::Rules.on_game_start", &[]);
    g.event(
        "joined",
        "event::on::Rules.on_player_joined",
        &[("player_id", "u32")],
    );
    g.event("over", "event::on::Rules.on_game_end", &[]);
    g.event("tick", "on_tick", &[("delta_time", "f64")]);
    g.increment("counted", "ticks");
    g.then("tick", "Body", "counted");
    g
}

/// The methods a game state must implement.
fn state_graph() -> Graph {
    let mut g = Graph::default();
    g.event("init", "event::on::Board.on_init", &[]);
    g.event(
        "added",
        "event::on::Board.on_player_added",
        &[("player_id", "u32")],
    );
    g.event(
        "removed",
        "event::on::Board.on_player_removed",
        &[("player_id", "u32")],
    );
    g
}

/// A pure native's node.
fn value_node(g: &mut Graph, id: &str, native: &str, inputs: &[(&str, &str)], ty: &str) {
    g.node(
        id,
        &format!("native::{native}"),
        json!({}),
        inputs,
        &[("result", ty)],
    );
}

/// The `class` component of the object `entity_node` names, as `<id>`.
fn component_of(g: &mut Graph, id: &str, class: &str, entity_node: &str) {
    g.node(
        id,
        &format!("get_component_ref::{class}"),
        json!({}),
        &[("entity", "entity")],
        &[("component_ref", "component")],
    );
    g.wire(entity_node, "result", id, "entity");
}

const SETTINGS_MODE: &str = "classes/Rules.class/graph_save.json";
const SETTINGS_STATE: &str = "classes/Board.class/graph_save.json";

#[test]
fn a_score_is_changed_and_read_from_another_object() {
    // The game mode scores on the game state's component and reads it back.
    let mut mode = mode_graph();
    value_node(&mut mode, "board", "game::state", &[], "entity");
    component_of(&mut mode, "points", "ScoreComponent", "board");
    mode.when_equals("third", "ticks", 3);
    mode.then("counted", "exec_out", "third");
    mode.native(
        "scored",
        "ScoreComponent::add_points",
        json!({ "points": 5 }),
        &[("self", "component"), ("points", "i64")],
    );
    mode.wire("points", "component_ref", "scored", "self");
    mode.then("third", "True", "scored");
    mode.when_equals("sixth", "ticks", 6);
    mode.then("third", "False", "sixth");
    mode.node(
        "read",
        "comp_get_prop::ScoreComponent::score",
        json!({}),
        &[("component_ref", "component")],
        &[("value", "i64")],
    );
    mode.wire("points", "component_ref", "read", "component_ref");
    mode.set("kept", "read_back", "i64", json!({}));
    mode.wire("read", "value", "kept", "value");
    mode.then("sixth", "True", "kept");
    mode.global_event("anywhere", "event::on::ScoreChanged", &[("score", "i64")]);
    mode.set("noted", "heard", "i64", json!({}));
    mode.wire("anywhere", "score", "noted", "value");
    mode.then("anywhere", "Body", "noted");

    // The game state hears its own.
    let mut state = state_graph();
    state.event("own", "event::on::ScoreChanged", &[("delta", "i64")]);
    state.set("noted", "gained", "i64", json!({}));
    state.wire("own", "delta", "noted", "value");
    state.then("own", "Body", "noted");

    let seen = run(
        vec![
            Class {
                name: "Rules",
                graph: mode.blueprint(
                    &[
                        ("ticks", "i64", "0"),
                        ("read_back", "i64", "0"),
                        ("heard", "i64", "0"),
                    ],
                    &["pulsar.GameMode"],
                ),
                components: json!([]),
            },
            Class {
                name: "Board",
                graph: state.blueprint(&[("gained", "i64", "0")], &["pulsar.GameState"]),
                components: json!([slot(0xb1, "ScoreComponent")]),
            },
        ],
        vec![],
        json!({}),
        json!({ "game_mode_blueprint": SETTINGS_MODE, "game_state_blueprint": SETTINGS_STATE }),
        12,
        &[
            (GAME_MODE_ROLE, "read_back"),
            (GAME_MODE_ROLE, "heard"),
            (GAME_STATE_ROLE, "gained"),
        ],
    );
    for (role, name) in [
        (GAME_MODE_ROLE, "read_back"),
        (GAME_MODE_ROLE, "heard"),
        (GAME_STATE_ROLE, "gained"),
    ] {
        assert_eq!(
            seen.get(&(role, name.to_owned())),
            Some(&Script::Int(5)),
            "{name}: {seen:?}"
        );
    }
}
