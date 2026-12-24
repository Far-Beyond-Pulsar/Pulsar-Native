//! NPCs in a world that two servers share: each NPC thinks on one of them, the
//! one whose ground it is on, and a guard whose round leads over the edge goes
//! back and forth between them without losing its way.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use glam::DVec3;
use installed_plugins as _;
use npcs_plugin::npcs_component::AiControllerComponent;
use pulsar_class::replication::Copied;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_game::zones::ZoneMap;
use pulsar_world_registry::pulsar_scene_model::attachments;
use pulsar_world_registry::pulsar_scene_model::Transform;
use serde_json::{json, Value};

#[path = "common/blueprint_game.rs"]
#[allow(dead_code)]
mod blueprint_game;
use blueprint_game::{component, level, object, write};

const WEST: usize = 0;
const EAST: usize = 1;
const GROUP: usize = 6;
/// Where the guard's round begins and how far east it leads, over the edge at 0.
const FROM: f64 = -8.0;
const TO: f64 = 8.0;

fn write_level(root: &std::path::Path) {
    let npc = |behavior: &str| {
        let behavior = format!("plugins/NPCs/behaviors/{behavior}.behavior");
        vec![
            component("NavAgentComponent", json!({ "walk_speed": 3.0 })),
            component("SensesComponent", json!({})),
            component(
                "AiControllerComponent",
                json!({ "behavior_asset": behavior }),
            ),
        ]
    };
    let at = |id: &str, x: f64, z: f64| {
        let mut object = object(id, 0.0);
        object["transform"]["position"] = json!([x, 0.0, z]);
        object
    };
    let point = |x: f64| json!({ "position": [x, 0.0, 0.0], "wait": 0.0 });
    let mut guard = npc("Guard");
    let round = json!({ "points": [point(0.0), point(TO - FROM)] });
    guard.push(component("PatrolRouteComponent", round));
    let mut villager = npc("Wander");
    let group = json!({ "count": GROUP, "radius": 4.0 });
    villager.push(component("NpcGroupComponent", group));
    let ground = json!({ "half_extents": [60.0, 0.5, 60.0] });
    let components: Value = json!({
        "ground": [component("ColliderComponent", ground)],
        "navmesh": [component("NavmeshComponent", json!({}))],
        "guard": guard,
        "villager": villager,
    });
    let objects = vec![
        object("ground", -0.5),
        object("navmesh", 0.0),
        at("guard", FROM, 0.0),
        at("villager", 40.0, 30.0),
    ];
    let text = level(objects, components, json!({}));
    write(&root.join("scene/a.level"), &text);
}

/// The game of the server of `zone`.
fn server(root: &std::path::Path, map: &Arc<ZoneMap>, zone: &str) -> TickLoop {
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.enable_project_scripting().expect("scripting starts");
    game.set_session_kind(pulsar_world_registry::SessionKind::Headless);
    game.set_blocking_level_loads(true);
    let store = root.join(format!("{zone}.world"));
    game.keep_world(store.to_str().expect("a path"), Duration::from_secs(1))
        .expect("a store");
    let me = map.named(zone).expect("a zone of the map");
    game.serve_zone(Arc::clone(map), me, "secret for this test", None)
        .expect("listens");
    game.request_level("scene/a.level");
    game.process_level_requests().expect("the level loads");
    game
}

/// The NPCs in the world of `game`, by id: where they are, and whether they
/// are copies of another server's.
fn npcs(game: &TickLoop) -> BTreeMap<String, (DVec3, bool)> {
    let store = game.scene_store.read_traced();
    let world = &store.world;
    attachments::enabled_components::<AiControllerComponent>(world)
        .map(|(_, npc, _)| {
            let id = world.stable_id_of(npc).expect("it has an id").to_owned();
            let transform = world.get::<Transform>(npc).expect("it is somewhere");
            let is_copy = world.get::<Copied>(npc).is_some();
            (id, (transform.load().position.into(), is_copy))
        })
        .collect()
}

/// Those that `game` decides about.
fn own(game: &TickLoop) -> BTreeMap<String, DVec3> {
    let all = npcs(game).into_iter();
    all.filter(|(_, (_, is_copy))| !is_copy)
        .map(|(id, (at, _))| (id, at))
        .collect()
}

fn free_address() -> String {
    let free = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    free.local_addr().expect("its address").to_string()
}

#[test]
fn each_npc_thinks_on_one_server_and_keeps_its_round_across_the_edge() {
    let project = tempfile::tempdir().expect("a folder");
    let root = project.path();
    write(&root.join("Pulsar.toml"), "[project]\nname = \"t\"\n");
    write_level(root);
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(root.to_string_lossy().into_owned());
    engine_fs::virtual_fs::mount_project(root);
    pulsar_content::set_current(Some(ContentRoot::project(root)));
    let map = json!({
        "zones": { "west": free_address(), "east": free_address() },
        "ground": { "x": 0.0, "below": "west", "above": "east" },
        "border": 20.0,
    });
    let map = Arc::new(ZoneMap::read(&map.to_string()).expect("a map"));

    let mut games = ["west", "east"].map(|zone| server(root, &map, zone));
    assert_eq!(own(&games[WEST]).keys().collect::<Vec<_>>(), ["guard"]);
    assert_eq!(own(&games[EAST]).keys().collect::<Vec<_>>(), ["villager"]);

    // The guard's legs: the farthest it was to either side, in turns.
    let (mut legs, mut eastwards) = (Vec::<f64>::new(), true);
    let mut farthest = FROM;
    let (mut nowhere, mut was_copied) = (0, false);
    let mut due = Instant::now();
    let end = due + Duration::from_secs(60);
    while legs.len() < 5 {
        assert!(
            Instant::now() < end,
            "the guard's legs in a minute: {legs:?}, the NPCs: {:#?}",
            games.each_ref().map(npcs)
        );
        for game in &mut games {
            game.tick_once();
        }
        due += HEADLESS_STEP;
        match due.checked_duration_since(Instant::now()) {
            Some(wait) => std::thread::sleep(wait),
            None => due = Instant::now(),
        }

        let owned = games.each_ref().map(own);
        let villagers = |zone: usize| owned[zone].keys().filter(|id| *id != "guard").count();
        assert_eq!(villagers(WEST), 0, "they are far from the west");
        assert!(villagers(EAST) <= GROUP, "a group is made once");
        was_copied |= games.iter().any(|game| npcs(game).values().any(|it| it.1));

        let guards: Vec<DVec3> = owned
            .iter()
            .filter_map(|own| own.get("guard"))
            .copied()
            .collect();
        let [at] = guards[..] else {
            assert!(guards.is_empty(), "both servers have the guard: {guards:?}");
            // On its way from one to the other.
            nowhere += 1;
            assert!(nowhere < 250, "nobody has the guard");
            continue;
        };
        nowhere = 0;
        assert!(at.z.abs() < 1.0, "off its round: {at}");
        let further = if eastwards {
            at.x > farthest
        } else {
            at.x < farthest
        };
        if further {
            farthest = at.x;
        } else if (at.x - farthest).abs() > 3.0 {
            legs.push(farthest);
            (eastwards, farthest) = (!eastwards, at.x);
        }
    }
    println!("the guard turned at {legs:.2?}");
    for (turn, at) in legs.iter().enumerate() {
        let corner = if turn % 2 == 0 { TO } else { FROM };
        assert!((at - corner).abs() < 1.0, "its round moved: {legs:?}");
    }
    assert!(was_copied, "the other server sees who comes near the edge");
    let villagers = own(&games[EAST]).keys().filter(|id| *id != "guard").count();
    assert_eq!(villagers, GROUP);
}
