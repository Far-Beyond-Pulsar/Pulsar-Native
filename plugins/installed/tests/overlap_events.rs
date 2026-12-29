//! `BeginOverlap`, `EndOverlap` and `Hit` from Blueprints alone, packaged and
//! run headless (Pulsar-Native#2565): a box falls through a trigger onto a
//! floor in the 3D and in the 2D simulation, an object is destroyed and
//! another has its collider disabled while overlapping. With no physics
//! plugin the project does not package, and says why.

#![expect(clippy::disallowed_methods)]

use std::sync::{Arc, Mutex};

use installed_plugins as _;

use engine_backend::scene::game_hooks::contacts_produced;
use engine_backend::scene::SceneWorldExt;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_script_vm::Value as Script;
use serde_json::{json, Value};

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{component, level, object, package_loose, write, write_class, Graph};

/// The installed content and the engine's project are the process's.
static ONE_GAME: Mutex<()> = Mutex::new(());

/// Counts the overlaps it hears of.
fn counter_graph() -> Value {
    let mut g = Graph::default();
    g.event("begin", "event::on::BeginOverlap", &[]);
    g.increment("counted_begin", "begins");
    g.then("begin", "Body", "counted_begin");
    g.event("end", "event::on::EndOverlap", &[]);
    g.increment("counted_end", "ends");
    g.then("end", "Body", "counted_end");
    g.blueprint(&[("begins", "i64", "0"), ("ends", "i64", "0")], &[])
}

/// What the class of the falling box keeps of a hit.
const FIELDS: [(&str, &str); 6] = [
    ("impulse", "f64"),
    ("point_y", "f64"),
    ("normal_y", "f64"),
    ("speed", "f64"),
    ("surface", "String"),
    ("other_surface", "String"),
];

/// The falling box: overlaps, and what its hits carry.
fn ball_graph() -> Value {
    let mut g = Graph::default();
    g.event("begin", "event::on::BeginOverlap", &[]);
    g.increment("counted_begin", "begins");
    g.then("begin", "Body", "counted_begin");
    g.event("end", "event::on::EndOverlap", &[]);
    g.increment("counted_end", "ends");
    g.then("end", "Body", "counted_end");
    g.event("hit", "event::on::Hit", &FIELDS);
    g.increment("counted_hit", "hits");
    g.then("hit", "Body", "counted_hit");
    let mut from = "counted_hit".to_owned();
    for (field, kind) in FIELDS {
        let note = format!("note_{field}");
        g.set(&note, field, kind, json!({}));
        g.wire("hit", field, &note, "value");
        g.then(&from, "exec_out", &note);
        from = note;
    }
    g.blueprint(
        &[
            ("begins", "i64", "0"),
            ("ends", "i64", "0"),
            ("hits", "i64", "0"),
            ("impulse", "f64", "0.0"),
            ("point_y", "f64", "0.0"),
            ("normal_y", "f64", "0.0"),
            ("speed", "f64", "0.0"),
            ("surface", "String", "\"\""),
            ("other_surface", "String", "\"\""),
        ],
        &[],
    )
}

/// A trigger that destroys whatever enters it.
fn reaper_graph() -> Value {
    let mut g = Graph::default();
    g.event("begin", "event::on::BeginOverlap", &[("other", "entity")]);
    g.increment("counted_begin", "begins");
    g.then("begin", "Body", "counted_begin");
    g.native("reap", "world::destroy", json!({}), &[("entity", "entity")]);
    g.wire("begin", "other", "reap", "entity");
    g.then("counted_begin", "exec_out", "reap");
    g.event("end", "event::on::EndOverlap", &[]);
    g.increment("counted_end", "ends");
    g.then("end", "Body", "counted_end");
    g.blueprint(&[("begins", "i64", "0"), ("ends", "i64", "0")], &[])
}

fn at(id: &str, x: f64, y: f64) -> Value {
    let mut object = object(id, y);
    object["transform"]["position"] = json!([x, y, 0.0]);
    object
}

fn class(name: &str) -> Value {
    component("ClassInstance", json!({ "class": "", "class_name": name }))
}

/// A project with the whole scene; `plugins` is its `[plugins]` table.
fn project(plugins: &str) -> tempfile::TempDir {
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    write(
        &root.join("Pulsar.toml"),
        &format!("[project]\nname = \"Overlaps\"\nengine_version = \"nightly\"\n{plugins}"),
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/a.level", "levels": [] }"#,
    );
    for (name, id, graph) in [
        (
            "Counter",
            "9d000000-0000-4000-8000-000000000001",
            counter_graph(),
        ),
        ("Ball", "9d000000-0000-4000-8000-000000000002", ball_graph()),
        (
            "Reaper",
            "9d000000-0000-4000-8000-000000000003",
            reaper_graph(),
        ),
    ] {
        write_class(root, name, id, &graph, json!([]));
    }

    let body = || component("RigidBodyComponent", json!({}));
    let floating = || component("RigidBodyComponent", json!({ "gravity_scale": 0.0 }));
    let solid = |half: [f32; 3]| component("ColliderComponent", json!({ "half_extents": half }));
    let made_of = |surface: &str, half: [f32; 3]| {
        let material = format!("{surface}.physmat");
        write(
            &root.join(&material),
            &format!(r#"{{ "surface": "{surface}" }}"#),
        );
        component(
            "ColliderComponent",
            json!({ "half_extents": half, "physics_material": material }),
        )
    };
    let trigger = || {
        component(
            "ColliderComponent",
            json!({ "is_trigger": true, "half_extents": [1.0, 1.0, 1.0] }),
        )
    };
    let flat = |half: [f32; 2], sensor: bool| {
        component(
            "Collider2DComponent",
            json!({ "half_extents": half, "sensor": sensor }),
        )
    };
    let body_2d = || component("RigidBody2DComponent", json!({}));
    write(
        &root.join("scene/a.level"),
        &level(
            vec![
                at("floor", 0.0, 0.0),
                at("gate", 0.0, 3.0),
                at("ball", 0.0, 6.0),
                at("pit", 20.0, 0.0),
                at("victim", 20.0, 0.0),
                at("shed", 40.0, 0.0),
                at("tenant", 40.0, 0.0),
                at("floor2d", 60.0, 0.0),
                at("gate2d", 60.0, 3.0),
                at("ball2d", 60.0, 6.0),
            ],
            json!({
                "floor": [made_of("metal", [8.0, 0.5, 8.0]), class("Ball")],
                "gate": [trigger(), class("Counter")],
                "ball": [body(), made_of("wood", [0.5, 0.5, 0.5]), class("Ball")],
                "pit": [trigger(), class("Reaper")],
                "victim": [floating(), solid([0.5, 0.5, 0.5])],
                "shed": [trigger(), class("Counter")],
                "tenant": [floating(), solid([0.5, 0.5, 0.5])],
                "floor2d": [flat([8.0, 0.5], false)],
                "gate2d": [flat([1.0, 1.0], true), class("Counter")],
                "ball2d": [body_2d(), flat([0.5, 0.5], false), class("Ball")],
            }),
            json!({ "gravity": [0.0, -9.81, 0.0] }),
        ),
    );
    source
}

fn variable(game: &TickLoop, object: &str, name: &str) -> Option<Script> {
    let store = game.scene_store.read();
    let entity = store.world.entity_for(object)?;
    let driver = game.scripts.as_ref()?.lock().unwrap();
    let id = driver.instance_of(entity)?;
    driver.runtime().variable(id, name).cloned()
}

fn int(game: &TickLoop, object: &str, name: &str) -> i64 {
    match variable(game, object, name) {
        Some(Script::Int(value)) => value,
        other => panic!("{object}.{name}: {other:?}"),
    }
}

fn float(game: &TickLoop, object: &str, name: &str) -> f64 {
    match variable(game, object, name) {
        Some(Script::Float(value)) => value,
        other => panic!("{object}.{name}: {other:?}"),
    }
}

fn text(game: &TickLoop, object: &str, name: &str) -> String {
    match variable(game, object, name) {
        Some(Script::Str(value)) => value.to_string(),
        other => panic!("{object}.{name}: {other:?}"),
    }
}

/// An object at its first hit.
struct Struck {
    object: &'static str,
    impulse: f64,
    point_y: f64,
    normal_y: f64,
    speed: f64,
    /// Its own, and the other one's.
    surfaces: [String; 2],
}

/// What the run left, as `(object, variable) -> value`.
#[derive(Default)]
struct Seen {
    counts: Vec<(&'static str, i64, i64)>,
    hits: Vec<Struck>,
    victim_gone: bool,
}

#[test]
fn a_packaged_game_hears_overlaps_and_hits_from_both_simulations() {
    let _one = ONE_GAME.lock().unwrap_or_else(|p| p.into_inner());
    let source = project("");
    let out = tempfile::tempdir().unwrap();
    package_loose(source.path(), out.path());
    assert!(contacts_produced());
    let content = ContentRoot::open(out.path().join("Content")).unwrap();
    content.install();

    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.enable_project_scripting().expect("scripting starts");
    let seen: Arc<Mutex<Seen>> = Arc::default();
    let sink = Arc::clone(&seen);
    let mut tick = 0;
    let report = standalone::run_headless_with(
        &mut game,
        &content,
        150,
        HeadlessHooks {
            after_load: None,
            after_tick: Some(Box::new(move |game: &mut TickLoop, _| {
                installed_plugins::physics_plugin::wait_idle(game.session());
                tick += 1;
                let mut seen = sink.lock().unwrap();
                for object in ["floor", "ball", "ball2d"] {
                    let is_new = seen.hits.iter().all(|h| h.object != object);
                    if is_new && int(game, object, "hits") > 0 {
                        seen.hits.push(Struck {
                            object,
                            impulse: float(game, object, "impulse"),
                            point_y: float(game, object, "point_y"),
                            normal_y: float(game, object, "normal_y"),
                            speed: float(game, object, "speed"),
                            surfaces: ["surface", "other_surface"]
                                .map(|name| text(game, object, name)),
                        });
                    }
                }
                // The tenant's collider is turned off while it is in the shed.
                if tick == 20 {
                    assert_eq!(int(game, "shed", "begins"), 1, "the tenant is inside");
                    assert_eq!(int(game, "shed", "ends"), 0);
                    let mut store = game.scene_store.write();
                    let tenant = store.world.entity_for("tenant").unwrap();
                    pulsar_world_registry::set_component_property(
                        &mut store.world,
                        tenant,
                        "ColliderComponent",
                        0,
                        "enabled",
                        json!(false),
                    )
                    .expect("the collider is turned off");
                }
                if tick == 150 {
                    seen.counts = ["gate", "ball", "pit", "shed", "gate2d", "ball2d"]
                        .map(|o| (o, int(game, o, "begins"), int(game, o, "ends")))
                        .to_vec();
                    seen.victim_gone = game.scene_store.read().world.entity_for("victim").is_none();
                }
            })),
        },
    )
    .expect("the headless run completes");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    let seen = seen.lock().unwrap();

    // Every overlap began once and, having stopped, ended once.
    assert_eq!(
        seen.counts,
        [
            ("gate", 1, 1),
            ("ball", 1, 1),
            ("pit", 1, 1),
            ("shed", 1, 1),
            ("gate2d", 1, 1),
            ("ball2d", 1, 1),
        ]
    );
    assert!(seen.victim_gone, "destroyed while overlapping");

    // Each side of a hit: how hard, where, and which way it was pushed.
    let hit = |object: &str| {
        seen.hits
            .iter()
            .find(|h| h.object == object)
            .unwrap_or_else(|| panic!("{object} was never hit"))
    };
    let surfaces = [
        ("ball", 1.0, ["wood", "metal"]),
        ("floor", -1.0, ["metal", "wood"]),
        ("ball2d", 1.0, ["", ""]),
    ];
    for (object, up, surfaces) in surfaces {
        let hit = hit(object);
        // A one metre box of at least 1 kg, after falling 5 m.
        assert!(hit.impulse > 0.5, "{object}: impulse {}", hit.impulse);
        let speed = (2.0f64 * 9.81 * 5.0).sqrt();
        assert!(
            (hit.speed / speed - 1.0).abs() < 0.1,
            "{object}: {} m/s",
            hit.speed
        );
        assert!(
            (hit.point_y - 0.5).abs() < 0.25,
            "{object}: at {}",
            hit.point_y
        );
        assert!(hit.normal_y * up > 0.9, "{object}: normal {}", hit.normal_y);
        assert_eq!(hit.surfaces, surfaces, "{object}");
    }
}

#[test]
fn without_a_physics_plugin_the_events_are_not_there_and_the_build_says_why() {
    let _one = ONE_GAME.lock().unwrap_or_else(|p| p.into_inner());
    let source = project(
        "[plugins]\n\"pulsar.physics\" = false\n\"pulsar.physics2d\" = false\n\"pulsar.character\" = false\n",
    );
    let out = tempfile::tempdir().unwrap();
    let mut options = pulsar_package::PackageOptions::new(source.path(), out.path());
    options.loose = true;
    options.skip_build = true;
    let error = pulsar_package::package(&options)
        .expect_err("nothing raises the events these classes handle");
    assert!(!contacts_produced());
    let pulsar_package::PackageError::Scripts(problems) = &error else {
        panic!("{error}");
    };
    for event in ["BeginOverlap", "EndOverlap", "Hit"] {
        let wanted = format!("the event `{event}` is raised by a physics plugin");
        assert!(
            problems.iter().any(|p| p.message.contains(&wanted)),
            "{event}: {problems:#?}"
        );
    }
}
