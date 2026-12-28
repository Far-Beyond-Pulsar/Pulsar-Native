//! A town of floor tiles with a solid building on each, split into regions and
//! packaged as a game, for the stress tests of level streaming (each includes this
//! file with `#[path]`).

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::SharedCell;
use pulsar_world_registry::pulsar_scene_model::Transform;
use pulsar_world_registry::SessionKind;
use serde_json::{json, Value};

use crate::blueprint_game::{component, level, package_loose, write, write_class, Graph};

pub const CHARACTER: &str = "CharacterComponent";
/// How fast everyone runs, m/s.
pub const SPEED: f64 = 40.0;
/// Nearer than this everything has to be there, metres.
pub const NEAR: f64 = 80.0;
/// A tile is this wide. Streets run where two of them meet.
const TILE: f64 = 62.5;
/// So many tiles on each side of the middle.
const TILES: i32 = 14;

/// On the machine of its player, the character walks as far forward as its
/// variable `forward` says.
fn runner() -> Value {
    let mut g = Graph::default();
    g.event("spawned", "event::on::Runner.on_spawned", &[]);
    g.event(
        "possessed",
        "event::on::Runner.on_possessed",
        &[("controller_id", "u64")],
    );
    g.event("unpossessed", "event::on::Runner.on_unpossessed", &[]);

    g.event("tick", "on_tick", &[("delta_time", "f64")]);
    g.node(
        "is_mine",
        "native::game::is_mine",
        json!({}),
        &[("entity", "entity")],
        &[("result", "bool")],
    );
    g.node(
        "mine",
        "branch",
        json!({}),
        &[("exec", "exec"), ("condition", "bool")],
        &[("True", "exec"), ("False", "exec")],
    );
    g.wire("is_mine", "result", "mine", "condition");
    g.then("tick", "Body", "mine");
    g.get("forward", "forward", "f64");
    g.node(
        "walk",
        "comp_call::CharacterComponent::set_move",
        json!({ "x": 0.0 }),
        &[
            ("exec", "exec"),
            ("component_ref", CHARACTER),
            ("x", "f32"),
            ("y", "f32"),
        ],
        &[("exec_out", "exec")],
    );
    g.wire("forward", "value", "walk", "y");
    g.then("mine", "True", "walk");

    let variables = [("forward", "f64", "0.0")];
    g.blueprint(&variables, &["pulsar.PlayerCharacter"])
}

/// What has to be where, by id.
pub type Town = BTreeMap<String, [f64; 3]>;

fn at(id: &str, position: [f64; 3]) -> Value {
    json!({
        "id": id, "name": id, "object_type": "Empty", "parent": null,
        "transform": {
            "position": position, "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]
        },
        "visible": true, "locked": false, "props": {}
    })
}

/// An object that falls.
pub fn falls(id: &str, position: [f64; 3]) -> (Value, Value) {
    let solid = component(
        "ColliderComponent",
        json!({ "half_extents": [0.5, 0.5, 0.5] }),
    );
    let moves = component("RigidBodyComponent", json!({ "mass": 50.0 }));
    (at(id, position), json!([solid, moves]))
}

/// The town, split into regions, packaged to `out`. `more` is added to its
/// objects.
pub fn content(out: &Path, more: Vec<(Value, Value)>) -> (ContentRoot, Town) {
    let source = tempfile::tempdir().expect("a folder");
    let root = source.path();
    let project = "[project]\nname = \"Stress\"\nengine_version = \"nightly\"\n";
    write(&root.join("Pulsar.toml"), project);
    let settings = r#"{ "startup_level": "scene/town.level", "levels": [] }"#;
    write(&root.join("Pulsar/project.json"), settings);
    let slot = |n: u32, class: &str, data: Value| {
        json!({
            "slot_id": format!("9e000000-0000-4000-8000-0000000000{n:02x}"),
            "class_name": class, "enabled": true, "data": data
        })
    };
    let speeds = json!({ "walk_speed": SPEED, "acceleration": 60.0 });
    let slots = json!([
        slot(1, CHARACTER, speeds),
        slot(2, "CharacterControllerComponent", json!({})),
    ]);
    let id = "9e000000-0000-4000-8000-000000000001";
    write_class(root, "Runner", id, &runner(), slots);

    let mut objects = Vec::new();
    let mut parts = serde_json::Map::new();
    let mut add = |object: Value, components: Value| {
        let id = object["id"].as_str().expect("it has an id").to_owned();
        parts.insert(id, components);
        objects.push(object);
    };
    let solid = |half: [f64; 3]| {
        json!([component(
            "ColliderComponent",
            json!({ "half_extents": half })
        )])
    };
    for (x, z) in (-TILES..TILES).flat_map(|x| (-TILES..TILES).map(move |z| (x, z))) {
        let middle = [x, z].map(|n| (f64::from(n) + 0.5) * TILE);
        let floor = at(&format!("floor_{x}_{z}"), [middle[0], -0.5, middle[1]]);
        add(floor, solid([TILE * 0.5, 0.5, TILE * 0.5]));
        let building = at(&format!("building_{x}_{z}"), [middle[0], 5.0, middle[1]]);
        add(building, solid([11.0, 5.0, 11.0]));
    }
    for (object, components) in more {
        add(object, components);
    }
    let settings = json!({
        "level_streaming": true,
        "streaming_cell_size": 64.0,
        "streaming_load_range": 160.0,
        "player_character_blueprint": "classes/Runner.class/graph_save.json",
        "player_start": [0.0, 1.5, 0.0]
    });
    let path = root.join("scene/town.level");
    write(&path, &level(objects, parts.into(), settings));
    let heads = engine_backend::scene::level_streaming::heads;
    level_files::split_into_regions(&path, "scene/town.level", heads).expect("it is split");
    let text = level_files::read_text(&path).expect("it is read");
    let split: Value = serde_json::from_str(&text).expect("it is a level");
    assert_eq!(split["world_settings"]["split_into_regions"], true);
    let place = |it: &Value| {
        let at = |axis: usize| {
            it["transform"]["position"][axis]
                .as_f64()
                .expect("a number")
        };
        [at(0), at(1), at(2)]
    };
    let is_town = |it: &&Value| {
        let name = it["name"].as_str().unwrap_or_default();
        name.starts_with("floor_") || name.starts_with("building_")
    };
    let scenery = split["objects"].as_array().expect("it has objects").iter();
    let places = scenery.filter(is_town).map(|it| {
        let id = it["id"].as_str().expect("it has an id");
        (id.to_owned(), place(it))
    });
    let places = places.collect();
    package_loose(root, out);
    let content = ContentRoot::open(out.join("Content")).expect("it was packaged");
    (content, places)
}

/// What `game` lacks of the town around `at`, and what it has elsewhere.
pub fn wrong_around(game: &TickLoop, town: &Town, at: [f64; 3]) -> BTreeSet<String> {
    let store = game.scene_store.read_traced();
    let near = town.iter().filter(|(_, place)| flat(**place, at) < NEAR);
    let wrong = near.filter(|(id, place)| {
        let entity = store.world.entity_for(id);
        let is = entity.and_then(|it| store.world.get::<Transform>(it));
        is.is_none_or(|it| away(SharedCell::load(it).position, **place) > 0.01)
    });
    wrong.map(|(id, _)| id.clone()).collect()
}

pub fn away(a: [f64; 3], b: [f64; 3]) -> f64 {
    let squares = (0..3).map(|axis| (a[axis] - b[axis]).powi(2));
    squares.sum::<f64>().sqrt()
}

pub fn flat(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}

pub fn new_game(kind: SessionKind) -> TickLoop {
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.enable_project_scripting().expect("scripting starts");
    game.set_session_kind(kind);
    game.set_blocking_level_loads(true);
    game
}
