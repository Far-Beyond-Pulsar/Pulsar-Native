//! A Blueprint reads each output of the Raycast nodes, packaged and run
//! headless: what was hit, where and how far away, in the 3D and in the 2D
//! simulation, and beyond a portal.

use std::sync::{Arc, Mutex};

use installed_plugins as _;

use engine_backend::scene::SceneWorldExt;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::{self, HeadlessHooks, HEADLESS_STEP};
use pulsar_game::tick::TickLoop;
use pulsar_script_vm::Value as Script;
use serde_json::{json, Value};

use crate::common::blueprint_game::{
    component, level, object, package_loose, write, write_class, Graph,
};
use crate::common::session::session;

/// Each tick: a ray from x = 0 to x = 10 at `z`, every output into a variable.
fn caster_graph(node_type: &str, z: f32) -> Value {
    let mut g = Graph::default();
    g.event("tick", "on_tick", &[("delta_time", "f64")]);
    g.node(
        "ray",
        node_type,
        json!({ "start": [0.0, 0.0, z], "end": [10.0, 0.0, z] }),
        &[("start", "Vec3"), ("end", "Vec3")],
        &[
            ("hit", "bool"),
            ("object", "Entity"),
            ("point", "Vec3"),
            ("distance", "f64"),
        ],
    );
    g.node(
        "point_x",
        "native::Vec3::x",
        json!({}),
        &[("v", "Vec3")],
        &[("result", "f64")],
    );
    g.wire("ray", "point", "point_x", "v");
    let mut from = ("tick", "Body");
    for (variable, ty, node, pin) in [
        ("hit", "bool", "ray", "hit"),
        ("object", "Entity", "ray", "object"),
        ("distance", "f64", "ray", "distance"),
        ("x", "f64", "point_x", "result"),
    ] {
        g.set(variable, variable, ty, json!({}));
        g.wire(node, pin, variable, "value");
        g.then(from.0, from.1, variable);
        from = (variable, "exec_out");
    }
    g.blueprint(
        &[
            ("hit", "bool", "false"),
            ("object", "Entity", ""),
            ("distance", "f64", "0.0"),
            ("x", "f64", "0.0"),
        ],
        &[],
    )
}

fn at(id: &str, position: [f32; 3], yaw_degrees: f32) -> Value {
    let mut object = object(id, 0.0);
    object["transform"]["position"] = json!(position);
    object["transform"]["rotation"] = json!([0.0, yaw_degrees, 0.0]);
    object
}

#[test]
fn a_blueprint_reads_what_a_ray_hit() {
    let _one = session();
    let source = tempfile::tempdir().unwrap();
    let root = source.path();
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Rays\"\nengine_version = \"nightly\"\n",
    );
    write(
        &root.join("Pulsar/project.json"),
        r#"{ "startup_level": "scene/a.level", "levels": [] }"#,
    );
    for (name, id, node, z) in [
        (
            "Caster",
            "9e000000-0000-4000-8000-000000000001",
            "native::physics::raycast",
            0.0,
        ),
        (
            "Caster2D",
            "9e000000-0000-4000-8000-000000000002",
            "native::physics2d::raycast",
            0.0,
        ),
        (
            "Seer",
            "9e000000-0000-4000-8000-000000000003",
            "native::physics::raycast_through_openings",
            20.0,
        ),
    ] {
        write_class(root, name, id, &caster_graph(node, z), json!([]));
    }
    let portal = || {
        component(
            "PortalComponent",
            json!({ "enabled": true, "link_id": 7, "width": 2.0, "height": 3.0 }),
        )
    };
    let solid = || {
        component(
            "ColliderComponent",
            json!({ "half_extents": [1.0, 1.0, 1.0] }),
        )
    };
    let class = |name: &str| component("ClassInstance", json!({ "class": "", "class_name": name }));
    write(
        &root.join("scene/a.level"),
        &level(
            vec![
                object("caster", 0.0),
                object("caster2d", 0.0),
                object("seer", 0.0),
                at("wall", [4.0, 0.0, 0.0], 0.0),
                at("wall2d", [4.0, 0.0, 0.0], 0.0),
                // In at x = 2 along +X, out at z = 40 along -Z.
                at("way in", [2.0, 0.0, 20.0], 90.0),
                at("way out", [0.0, 0.0, 40.0], 0.0),
                at("behind the way in", [4.0, 0.0, 20.0], 0.0),
                at("beyond", [0.0, 0.0, 36.0], 0.0),
            ],
            json!({
                "caster": [class("Caster")],
                "caster2d": [class("Caster2D")],
                "seer": [class("Seer")],
                "way in": [portal()],
                "way out": [portal()],
                "behind the way in": [solid()],
                "beyond": [solid()],
                "wall": [solid()],
                "wall2d": [component("Collider2DComponent", json!({ "half_extents": [0.5, 1.0] }))],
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
    let checked: Arc<Mutex<bool>> = Arc::default();
    let sink = Arc::clone(&checked);
    let mut tick = 0;
    let report = standalone::run_headless_with(
        &mut game,
        &content,
        10,
        HeadlessHooks {
            after_load: None,
            after_tick: Some(Box::new(move |game: &mut TickLoop, _| {
                installed_plugins::physics_plugin::wait_idle(game.session());
                tick += 1;
                if tick < 10 {
                    return;
                }
                let store = game.scene_store.read();
                let driver = game.scripts.as_ref().unwrap().lock().unwrap();
                for (caster, wall, distance, x) in [
                    ("caster", "wall", 3.0, 3.0),
                    ("caster2d", "wall2d", 3.5, 3.5),
                    ("seer", "beyond", 2.0 + 3.0, 0.0),
                ] {
                    let entity = store.world.entity_for(caster).unwrap();
                    let id = driver.instance_of(entity).expect("the class runs");
                    let variable = |name: &str| driver.runtime().variable(id, name).cloned();
                    let near = |name: &str, expected: f64| match variable(name) {
                        Some(Script::Float(value)) => {
                            assert!((value - expected).abs() < 0.01, "{caster}.{name}: {value}");
                        }
                        other => panic!("{caster}.{name}: {other:?}"),
                    };
                    assert_eq!(variable("hit"), Some(Script::Bool(true)), "{caster}");
                    let wall = store.world.entity_for(wall).unwrap();
                    assert_eq!(variable("object"), Some(Script::Entity(wall)), "{caster}");
                    near("distance", distance);
                    near("x", x);
                }
                *sink.lock().unwrap() = true;
            })),
        },
    )
    .expect("the headless run completes");
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert!(*checked.lock().unwrap(), "the run reached its last tick");
}
