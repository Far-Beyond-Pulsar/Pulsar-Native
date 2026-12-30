//! The script nodes of the gameplay framework (`docs/public/docs/engine-dev/gameplay/gameplay-framework.md`),
//! each compiled from a Blueprint, packaged and run headless.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use installed_plugins as _;

use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_script_vm::Value as Script;
use pulsar_traits::builtin::{GAME_MODE_ROLE, GAME_STATE_ROLE};
use serde_json::{json, Value};

use crate::common::blueprint_game::{
    component, level, object, package_loose, write, write_class, Graph,
};
use crate::common::session::session;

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
    let nothing_more = |_: &TickLoop| {};
    run_seeing(
        classes,
        objects,
        object_components,
        settings,
        ticks,
        watch,
        nothing_more,
    )
}

/// [`run`], showing the game to `see` after every tick.
fn run_seeing(
    classes: Vec<Class>,
    objects: Vec<Value>,
    object_components: Value,
    settings: Value,
    ticks: u64,
    watch: &[(&'static str, &str)],
    mut see: impl FnMut(&TickLoop) + 'static,
) -> Variables {
    let _one = session();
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
    // The run ends its session before it returns, so the roles are read after
    // every tick; what the last one left is what the run ended with.
    let seen: Arc<Mutex<Variables>> = Arc::default();
    let sink = Arc::clone(&seen);
    let watched: Vec<(&'static str, String)> = watch
        .iter()
        .map(|&(role, name)| (role, name.to_owned()))
        .collect();
    let report = standalone::run_headless_with(
        &mut game,
        &content,
        ticks,
        HeadlessHooks {
            after_load: None,
            after_tick: Some(Box::new(move |game: &mut TickLoop, _| {
                see(game);
                let driver = game.scripts.as_ref().expect("scripting").lock().unwrap();
                let mut seen = sink.lock().unwrap();
                seen.clear();
                for (role, name) in &watched {
                    let value = driver
                        .role_entity(role)
                        .and_then(|entity| driver.instance_of(entity))
                        .and_then(|id| driver.runtime().variable(id, name).cloned());
                    if let Some(value) = value {
                        seen.insert((*role, name.clone()), value);
                    }
                }
            })),
        },
    )
    .expect("the headless run completes");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    let seen = seen.lock().unwrap().clone();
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

#[test]
fn objects_are_found_by_class_and_destroyed_ones_are_not_counted() {
    // Three coins, the nearest to the mode's marker destroyed.
    let mut mode = mode_graph();
    mode.when_equals("third", "ticks", 3);
    mode.then("counted", "exec_out", "third");
    mode.node(
        "marker",
        "find_object_by_name",
        json!({}),
        &[("name", "String")],
        &[("result", "entity")],
    );
    mode.node(
        "marker_name",
        "string_concat",
        json!({ "a": "mar", "b": "ker" }),
        &[("a", "String"), ("b", "String")],
        &[("result", "String")],
    );
    mode.wire("marker_name", "result", "marker", "name");
    value_node(
        &mut mode,
        "coins",
        "world::count_of_class",
        &[("class", "String")],
        "i64",
    );
    mode.property("coins", "class", json!("Coin"));
    mode.set("before", "before", "i64", json!({}));
    mode.wire("coins", "result", "before", "value");
    mode.then("third", "True", "before");
    value_node(
        &mut mode,
        "closest",
        "world::nearest_of_class",
        &[("class", "String"), ("from", "entity")],
        "entity",
    );
    mode.property("closest", "class", json!("Coin"));
    mode.wire("marker", "result", "closest", "from");
    mode.native("take", "world::destroy", json!({}), &[("entity", "entity")]);
    mode.wire("closest", "result", "take", "entity");
    mode.then("before", "exec_out", "take");
    value_node(
        &mut mode,
        "left",
        "world::count_of_class",
        &[("class", "String")],
        "i64",
    );
    mode.property("left", "class", json!("Coin"));
    mode.set("after", "after", "i64", json!({}));
    mode.wire("left", "result", "after", "value");
    mode.then("take", "exec_out", "after");

    let coin = |id: &str, x: f64| {
        let mut coin = object(id, 0.0);
        coin["transform"]["position"] = json!([x, 0.0, 0.0]);
        coin
    };
    let is_coin = || {
        json!([component(
            "ClassInstance",
            json!({ "class": "", "class_name": "Coin" })
        )])
    };
    let seen = run(
        vec![
            Class {
                name: "Rules",
                graph: mode.blueprint(
                    &[
                        ("ticks", "i64", "0"),
                        ("before", "i64", "0"),
                        ("after", "i64", "0"),
                    ],
                    &["pulsar.GameMode"],
                ),
                components: json!([]),
            },
            Class {
                name: "Coin",
                graph: Graph::default().blueprint(&[], &[]),
                components: json!([]),
            },
        ],
        vec![
            object("marker", 0.0),
            coin("near", 1.0),
            coin("middle", 5.0),
            coin("far", 9.0),
        ],
        json!({ "near": is_coin(), "middle": is_coin(), "far": is_coin() }),
        json!({ "game_mode_blueprint": SETTINGS_MODE }),
        8,
        &[(GAME_MODE_ROLE, "before"), (GAME_MODE_ROLE, "after")],
    );
    assert_eq!(
        seen.get(&(GAME_MODE_ROLE, "before".to_owned())),
        Some(&Script::Int(3)),
        "{seen:?}"
    );
    assert_eq!(
        seen.get(&(GAME_MODE_ROLE, "after".to_owned())),
        Some(&Script::Int(2)),
        "{seen:?}"
    );
}

#[test]
fn interact_reaches_what_is_in_front_and_only_that() {
    // The game mode stands at the origin facing -Z: a door ahead, a nearer
    // chest behind. Each destroys itself when used.
    let mut mode = mode_graph();
    mode.when_equals("third", "ticks", 3);
    mode.then("counted", "exec_out", "third");
    mode.native(
        "use",
        "InteractorComponent::interact",
        json!({}),
        &[("self", "component")],
    );
    mode.then("third", "True", "use");
    mode.when_equals("eighth", "ticks", 8);
    mode.then("third", "False", "eighth");
    for (id, class, variable) in [("doors", "Door", "doors"), ("chests", "Chest", "chests")] {
        value_node(
            &mut mode,
            id,
            "world::count_of_class",
            &[("class", "String")],
            "i64",
        );
        mode.property(id, "class", json!(class));
        let kept = format!("{id}_kept");
        mode.set(&kept, variable, "i64", json!({}));
        mode.wire(id, "result", &kept, "value");
    }
    mode.then("eighth", "True", "doors_kept");
    mode.then("doors_kept", "exec_out", "chests_kept");
    mode.global_event(
        "focus",
        "event::on::InteractionFocusChanged",
        &[("prompt", "String")],
    );
    mode.set("shown", "prompt", "String", json!({}));
    mode.wire("focus", "prompt", "shown", "value");
    mode.then("focus", "Body", "shown");

    let usable = || {
        let mut g = Graph::default();
        g.event("used", "event::on::Interacted", &[("entity", "entity")]);
        g.native("gone", "world::destroy", json!({}), &[("entity", "entity")]);
        g.wire("used", "entity", "gone", "entity");
        g.then("used", "Body", "gone");
        g.blueprint(&[], &[])
    };
    let thing = |id: &str, z: f64| {
        let mut thing = object(id, 0.0);
        thing["transform"]["position"] = json!([0.0, 0.0, z]);
        thing
    };
    let parts = |class: &str, prompt: &str| {
        json!([
            component("ClassInstance", json!({ "class": "", "class_name": class })),
            component("InteractableComponent", json!({ "prompt": prompt })),
        ])
    };
    let seen = run(
        vec![
            Class {
                name: "Rules",
                graph: mode.blueprint(
                    &[
                        ("ticks", "i64", "0"),
                        ("doors", "i64", "-1"),
                        ("chests", "i64", "-1"),
                        ("prompt", "String", ""),
                    ],
                    &["pulsar.GameMode"],
                ),
                components: json!([slot(0xc1, "InteractorComponent")]),
            },
            Class {
                name: "Door",
                graph: usable(),
                components: json!([]),
            },
            Class {
                name: "Chest",
                graph: usable(),
                components: json!([]),
            },
        ],
        vec![thing("door", -2.0), thing("chest", 1.0)],
        json!({ "door": parts("Door", "Open"), "chest": parts("Chest", "Loot") }),
        json!({ "game_mode_blueprint": SETTINGS_MODE }),
        12,
        &[
            (GAME_MODE_ROLE, "doors"),
            (GAME_MODE_ROLE, "chests"),
            (GAME_MODE_ROLE, "prompt"),
        ],
    );
    let get = |name: &str| seen.get(&(GAME_MODE_ROLE, name.to_owned())).cloned();
    assert_eq!(get("doors"), Some(Script::Int(0)), "used: {seen:?}");
    assert_eq!(get("chests"), Some(Script::Int(1)), "behind: {seen:?}");
    // The door is gone, so nothing is focused any more.
    assert_eq!(get("prompt"), Some(Script::Str("".into())), "{seen:?}");
}

#[test]
fn the_match_clock_stops_and_the_result_can_be_asked_for() {
    let mut mode = mode_graph();
    value_node(&mut mode, "now", "game::match_time", &[], "f64");
    mode.when_equals("sixth", "ticks", 6);
    mode.then("counted", "exec_out", "sixth");
    mode.set("first", "at_end", "f64", json!({}));
    mode.wire("now", "result", "first", "value");
    mode.then("sixth", "True", "first");
    mode.native(
        "win",
        "game::end_match",
        json!({ "won": true }),
        &[("won", "bool")],
    );
    mode.then("first", "exec_out", "win");
    mode.when_equals("twelfth", "ticks", 12);
    mode.then("sixth", "False", "twelfth");
    value_node(&mut mode, "again", "game::match_time", &[], "f64");
    value_node(&mut mode, "over", "game::match_over", &[], "bool");
    value_node(&mut mode, "won", "game::match_won", &[], "bool");
    mode.set("later", "later", "f64", json!({}));
    mode.wire("again", "result", "later", "value");
    mode.set("is_over", "is_over", "bool", json!({}));
    mode.wire("over", "result", "is_over", "value");
    mode.set("is_won", "is_won", "bool", json!({}));
    mode.wire("won", "result", "is_won", "value");
    mode.then("twelfth", "True", "later");
    mode.then("later", "exec_out", "is_over");
    mode.then("is_over", "exec_out", "is_won");

    let seen = run(
        vec![Class {
            name: "Rules",
            graph: mode.blueprint(
                &[
                    ("ticks", "i64", "0"),
                    ("at_end", "f64", "0.0"),
                    ("later", "f64", "0.0"),
                    ("is_over", "bool", "false"),
                    ("is_won", "bool", "false"),
                ],
                &["pulsar.GameMode"],
            ),
            components: json!([]),
        }],
        vec![],
        json!({}),
        json!({ "game_mode_blueprint": SETTINGS_MODE }),
        16,
        &[
            (GAME_MODE_ROLE, "at_end"),
            (GAME_MODE_ROLE, "later"),
            (GAME_MODE_ROLE, "is_over"),
            (GAME_MODE_ROLE, "is_won"),
        ],
    );
    let get = |name: &str| seen.get(&(GAME_MODE_ROLE, name.to_owned())).cloned();
    assert_eq!(get("is_over"), Some(Script::Bool(true)), "{seen:?}");
    assert_eq!(get("is_won"), Some(Script::Bool(true)), "{seen:?}");
    let (Some(Script::Float(at_end)), Some(Script::Float(later))) = (get("at_end"), get("later"))
    else {
        panic!("the times were not read: {seen:?}");
    };
    let step = HEADLESS_STEP.as_secs_f64();
    assert!(at_end > 2.0 * step, "it ran: {at_end}");
    // The match ended at the end of the frame that asked: six frames later
    // the clock still says so.
    assert!((later - at_end).abs() < 1.5 * step, "{at_end} then {later}");
}

/// A `trait::call` node: `target` (unwired: this object) and `player_id`.
fn call_player_added(g: &mut Graph, id: &str, player_id: i64) {
    g.node(
        id,
        "trait::call::pulsar.GameState::on_player_added",
        json!({ "player_id": player_id }),
        &[("exec", "exec"), ("target", "entity"), ("player_id", "u32")],
        &[("exec_out", "exec")],
    );
}

/// A node asking whether the object `entity_node` names implements `name`, then
/// the variable it is kept in.
fn keep_implements(g: &mut Graph, id: &str, name: &str, entity_node: &str, variable: &str) {
    value_node(
        g,
        &format!("{id}_is"),
        "trait::implements",
        &[("entity", "entity"), ("trait", "String")],
        "bool",
    );
    g.property(&format!("{id}_is"), "trait", json!(name));
    g.wire(entity_node, "result", &format!("{id}_is"), "entity");
    g.set(id, variable, "bool", json!({}));
    g.wire(&format!("{id}_is"), "result", id, "value");
}

#[test]
fn a_trait_method_is_called_on_another_object() {
    let mut mode = mode_graph();
    value_node(&mut mode, "board", "game::state", &[], "entity");
    mode.when_equals("third", "ticks", 3);
    mode.then("counted", "exec_out", "third");
    call_player_added(&mut mode, "on_board", 7);
    mode.wire("board", "result", "on_board", "target");
    mode.then("third", "True", "on_board");
    // This object does not implement the Game State trait: nothing happens.
    call_player_added(&mut mode, "on_self", 9);
    mode.then("on_board", "exec_out", "on_self");
    keep_implements(&mut mode, "yes", "pulsar.GameState", "board", "is_state");
    keep_implements(&mut mode, "no", "pulsar.GameMode", "board", "is_mode");
    mode.then("on_self", "exec_out", "yes");
    mode.then("yes", "exec_out", "no");

    let mut state = Graph::default();
    state.event("init", "event::on::Board.on_init", &[]);
    state.event(
        "added",
        "event::on::Board.on_player_added",
        &[("player_id", "u32")],
    );
    state.event(
        "removed",
        "event::on::Board.on_player_removed",
        &[("player_id", "u32")],
    );
    state.increment("counted", "calls");
    state.set("noted", "last", "i64", json!({}));
    state.wire("added", "player_id", "noted", "value");
    state.then("added", "Body", "counted");
    state.then("counted", "exec_out", "noted");

    let seen = run(
        vec![
            Class {
                name: "Rules",
                graph: mode.blueprint(
                    &[
                        ("ticks", "i64", "0"),
                        ("is_state", "bool", "false"),
                        ("is_mode", "bool", "true"),
                    ],
                    &["pulsar.GameMode"],
                ),
                components: json!([]),
            },
            Class {
                name: "Board",
                graph: state.blueprint(
                    &[("calls", "i64", "0"), ("last", "i64", "-1")],
                    &["pulsar.GameState"],
                ),
                components: json!([]),
            },
        ],
        vec![],
        json!({}),
        json!({ "game_mode_blueprint": SETTINGS_MODE, "game_state_blueprint": SETTINGS_STATE }),
        12,
        &[
            (GAME_MODE_ROLE, "is_state"),
            (GAME_MODE_ROLE, "is_mode"),
            (GAME_STATE_ROLE, "calls"),
            (GAME_STATE_ROLE, "last"),
        ],
    );
    assert_eq!(seen[&(GAME_STATE_ROLE, "last".into())], Script::Int(7));
    // The session's own `on_player_added(0)` and the call.
    assert_eq!(seen[&(GAME_STATE_ROLE, "calls".into())], Script::Int(2));
    assert_eq!(
        seen[&(GAME_MODE_ROLE, "is_state".into())],
        Script::Bool(true)
    );
    assert_eq!(
        seen[&(GAME_MODE_ROLE, "is_mode".into())],
        Script::Bool(false)
    );
}

#[test]
fn a_call_of_a_method_the_trait_does_not_have_is_refused() {
    let _one = session();
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Framework Game\"\nengine_version = \"nightly\"\n",
    );
    let mut g = Graph::default();
    g.event("start", "begin_play", &[]);
    g.node(
        "call",
        "trait::call::pulsar.GameState::no_such_method",
        json!({}),
        &[("exec", "exec"), ("target", "entity")],
        &[("exec_out", "exec")],
    );
    g.then("start", "Body", "call");
    write_class(
        root,
        "Caller",
        "9d000000-0000-4000-8000-000000000001",
        &g.blueprint(&[], &[]),
        json!([]),
    );
    let settings = pulsar_content::ProjectSettings::default();
    let output = pulsar_package::compile::compile_project(
        root,
        &settings,
        plugin_editor_api::CookOptimization::Fast,
        None,
    );
    let messages: Vec<_> = output.problems.iter().map(|p| p.message.clone()).collect();
    assert!(
        messages
            .join("\n")
            .contains("has no method `no_such_method`"),
        "{messages:?}"
    );
}

#[test]
fn the_score_and_the_clock_reach_a_widgets_parameters() {
    // Nothing binds a widget to a value by itself: the game sets the parameter
    // when the value changes, and every tick for the clock.
    let mut mode = mode_graph();
    value_node(&mut mode, "board", "game::state", &[], "entity");
    component_of(&mut mode, "points", "ScoreComponent", "board");
    component_of(&mut mode, "hud", "WidgetComponent", "board");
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

    value_node(&mut mode, "time", "game::match_time", &[], "f64");
    mode.native(
        "clock",
        "WidgetComponent::set_number",
        json!({ "name": "time" }),
        &[("self", "component"), ("name", "String"), ("value", "f64")],
    );
    mode.wire("hud", "component_ref", "clock", "self");
    mode.wire("time", "result", "clock", "value");
    mode.then("third", "False", "clock");

    mode.global_event("changed", "event::on::ScoreChanged", &[("score", "i64")]);
    mode.native(
        "shown",
        "WidgetComponent::set_integer",
        json!({ "name": "score" }),
        &[("self", "component"), ("name", "String"), ("value", "i64")],
    );
    mode.wire("hud", "component_ref", "shown", "self");
    mode.wire("changed", "score", "shown", "value");
    mode.then("changed", "Body", "shown");

    // Read both back from the widget.
    mode.when_equals("late", "ticks", 8);
    mode.then("clock", "exec_out", "late");
    value_node(
        &mut mode,
        "score_shown",
        "WidgetComponent::get_integer",
        &[("self", "component"), ("name", "String")],
        "i64",
    );
    mode.property("score_shown", "name", json!("score"));
    mode.wire("hud", "component_ref", "score_shown", "self");
    mode.set("kept_score", "on_screen", "i64", json!({}));
    mode.wire("score_shown", "result", "kept_score", "value");
    value_node(
        &mut mode,
        "time_shown",
        "WidgetComponent::get_number",
        &[("self", "component"), ("name", "String")],
        "f64",
    );
    mode.property("time_shown", "name", json!("time"));
    mode.wire("hud", "component_ref", "time_shown", "self");
    mode.set("kept_time", "clock_on_screen", "f64", json!({}));
    mode.wire("time_shown", "result", "kept_time", "value");
    mode.then("late", "True", "kept_score");
    mode.then("kept_score", "exec_out", "kept_time");

    let seen = run(
        vec![
            Class {
                name: "Rules",
                graph: mode.blueprint(
                    &[
                        ("ticks", "i64", "0"),
                        ("on_screen", "i64", "0"),
                        ("clock_on_screen", "f64", "0.0"),
                    ],
                    &["pulsar.GameMode"],
                ),
                components: json!([]),
            },
            Class {
                name: "Board",
                graph: state_graph().blueprint(&[], &["pulsar.GameState"]),
                components: json!([slot(0xc1, "ScoreComponent"), slot(0xc2, "WidgetComponent")]),
            },
        ],
        vec![],
        json!({}),
        json!({ "game_mode_blueprint": SETTINGS_MODE, "game_state_blueprint": SETTINGS_STATE }),
        12,
        &[
            (GAME_MODE_ROLE, "on_screen"),
            (GAME_MODE_ROLE, "clock_on_screen"),
        ],
    );
    assert_eq!(seen[&(GAME_MODE_ROLE, "on_screen".into())], Script::Int(5));
    let Script::Float(time) = seen[&(GAME_MODE_ROLE, "clock_on_screen".into())] else {
        panic!("{seen:?}");
    };
    assert!(time > 0.0, "{time}");
}

#[test]
fn another_objects_blueprint_variables_can_be_read() {
    // The game mode reads the game state's variables by name.
    let mut mode = mode_graph();
    value_node(&mut mode, "board", "game::state", &[], "entity");
    let reads = [
        ("count", "object::get_int", "gained", "i64"),
        ("ratio", "object::get_float", "gained", "f64"),
        ("none", "object::has_variable", "nothing", "bool"),
        ("some", "object::has_variable", "gained", "bool"),
    ];
    mode.when_equals("third", "ticks", 3);
    mode.then("counted", "exec_out", "third");
    let mut from = ("third".to_owned(), "True".to_owned());
    for (id, native, name, ty) in reads {
        value_node(
            &mut mode,
            id,
            native,
            &[("target", "entity"), ("name", "String")],
            ty,
        );
        mode.property(id, "name", json!(name));
        mode.wire("board", "result", id, "target");
        let kept = format!("{id}_kept");
        mode.set(&kept, id, ty, json!({}));
        mode.wire(id, "result", &kept, "value");
        mode.then(&from.0, &from.1, &kept);
        from = (kept, "exec_out".to_owned());
    }

    let seen = run(
        vec![
            Class {
                name: "Rules",
                graph: mode.blueprint(
                    &[
                        ("ticks", "i64", "0"),
                        ("count", "i64", "0"),
                        ("ratio", "f64", "0.0"),
                        ("none", "bool", "true"),
                        ("some", "bool", "false"),
                    ],
                    &["pulsar.GameMode"],
                ),
                components: json!([]),
            },
            Class {
                name: "Board",
                graph: state_graph().blueprint(&[("gained", "i64", "7")], &["pulsar.GameState"]),
                components: json!([]),
            },
        ],
        vec![],
        json!({}),
        json!({ "game_mode_blueprint": SETTINGS_MODE, "game_state_blueprint": SETTINGS_STATE }),
        8,
        &[
            (GAME_MODE_ROLE, "count"),
            (GAME_MODE_ROLE, "ratio"),
            (GAME_MODE_ROLE, "none"),
            (GAME_MODE_ROLE, "some"),
        ],
    );
    let get = |name: &str| seen.get(&(GAME_MODE_ROLE, name.to_owned())).cloned();
    assert_eq!(get("count"), Some(Script::Int(7)), "{seen:?}");
    assert_eq!(get("ratio"), Some(Script::Float(7.0)), "{seen:?}");
    assert_eq!(get("none"), Some(Script::Bool(false)), "{seen:?}");
    assert_eq!(get("some"), Some(Script::Bool(true)), "{seen:?}");
}

#[test]
fn a_trait_call_hears_what_the_object_replied() {
    let mut mode = mode_graph();
    value_node(&mut mode, "board", "game::state", &[], "entity");
    call_player_added(&mut mode, "ask", 1);
    mode.wire("board", "result", "ask", "target");
    mode.when_equals("third", "ticks", 3);
    mode.then("counted", "exec_out", "third");
    mode.then("third", "True", "ask");
    // Self-scoped: the caller's own channel.
    mode.event(
        "replied",
        "event::on::TraitReplied",
        &[("number", "f64"), ("method", "String")],
    );
    mode.set("kept", "answer", "f64", json!({}));
    mode.wire("replied", "number", "kept", "value");
    mode.then("replied", "Body", "kept");
    mode.set("named", "asked", "String", json!({}));
    mode.wire("replied", "method", "named", "value");
    mode.then("kept", "exec_out", "named");

    let mut state = state_graph();
    state.native(
        "reply",
        "trait::reply_number",
        json!({ "value": 42.0 }),
        &[("value", "f64")],
    );
    state.then("added", "Body", "reply");

    let seen = run(
        vec![
            Class {
                name: "Rules",
                graph: mode.blueprint(
                    &[
                        ("ticks", "i64", "0"),
                        ("answer", "f64", "0.0"),
                        ("asked", "String", ""),
                    ],
                    &["pulsar.GameMode"],
                ),
                components: json!([]),
            },
            Class {
                name: "Board",
                graph: state.blueprint(&[], &["pulsar.GameState"]),
                components: json!([]),
            },
        ],
        vec![],
        json!({}),
        json!({ "game_mode_blueprint": SETTINGS_MODE, "game_state_blueprint": SETTINGS_STATE }),
        10,
        &[(GAME_MODE_ROLE, "answer"), (GAME_MODE_ROLE, "asked")],
    );
    let get = |name: &str| seen.get(&(GAME_MODE_ROLE, name.to_owned())).cloned();
    assert_eq!(get("answer"), Some(Script::Float(42.0)), "{seen:?}");
    assert_eq!(
        get("asked"),
        Some(Script::Str("on_player_added".into())),
        "{seen:?}"
    );
}

/// The node Set View Target with Blend moves the view from the level's camera to
/// another in the seconds and along the curve its pins say.
#[test]
fn a_blueprint_blends_the_view_to_another_camera() {
    use pulsar_game::camera_selection::select_world_camera;

    let mut mode = mode_graph();
    mode.when_equals("third", "ticks", 3);
    mode.then("counted", "exec_out", "third");
    value_node(
        &mut mode,
        "tower",
        "world::find_by_name",
        &[("name", "String")],
        "entity",
    );
    mode.property("tower", "name", json!("tower"));
    let seconds = 10.0 * HEADLESS_STEP.as_secs_f64();
    mode.native(
        "look",
        "world::blend_view_target",
        json!({ "seconds": seconds, "curve": "Linear" }),
        &[
            ("entity", "entity"),
            ("seconds", "f64"),
            ("curve", "String"),
        ],
    );
    mode.wire("tower", "result", "look", "entity");
    mode.then("third", "True", "look");

    let camera = |id: &str, x: f64| {
        let mut camera = object(id, 0.0);
        camera["transform"]["position"] = json!([x, 0.0, 0.0]);
        camera
    };
    let lens = |priority: i32| {
        json!([component(
            "CameraComponent",
            json!({ "priority": priority })
        )])
    };
    let eyes: Arc<Mutex<Vec<f64>>> = Arc::default();
    let sink = Arc::clone(&eyes);
    run_seeing(
        vec![Class {
            name: "Rules",
            graph: mode.blueprint(&[("ticks", "i64", "0")], &["pulsar.GameMode"]),
            components: json!([]),
        }],
        vec![camera("gate", 0.0), camera("tower", 100.0)],
        json!({ "gate": lens(1), "tower": lens(0) }),
        json!({ "game_mode_blueprint": SETTINGS_MODE }),
        20,
        &[],
        move |game| {
            let view = game.view_targets().local_view();
            let camera = select_world_camera(&game.scene_store.read(), view);
            sink.lock()
                .unwrap()
                .push(camera.map_or(f64::NAN, |camera| camera.position.x.round()));
        },
    );
    let eyes = eyes.lock().unwrap();
    let start = eyes.iter().position(|x| *x > 0.0).expect("it moves");
    let expected: Vec<f64> = (1..=10).map(|n| f64::from(n) * 10.0).collect();
    assert_eq!(eyes[start..start + 10], expected, "{eyes:?}");
    assert_eq!(eyes.last(), Some(&100.0));
}
