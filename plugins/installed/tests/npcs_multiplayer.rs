//! NPCs in a multiplayer game: nobody says that players should see them. The
//! server walks them, and every player has each of them, a group's too, where
//! the server has it.

#![expect(clippy::disallowed_methods)]

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use glam::DVec3;
use installed_plugins as _;
use npcs_plugin::npcs_component::build::NavmeshBuilder;
use npcs_plugin::npcs_component::controller::Brain;
use npcs_plugin::npcs_component::{navigation, AiControllerComponent, NpcGroupComponent};
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_net::link_sim::LinkQuality;
use pulsar_world_registry::pulsar_scene_model::attachments;
use pulsar_world_registry::pulsar_scene_model::Transform;
use serde_json::{json, Value};

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{component, level, object, write};

const LINK: LinkQuality = LinkQuality {
    loss: 0.05,
    latency: Duration::from_millis(50),
    jitter: Duration::from_millis(10),
    bytes_per_s: 0,
    queue: Duration::ZERO,
};
/// The one that becomes a group, and how many that is.
const FIRST: &str = "villager";
const GROUP: usize = 6;

fn write_level(root: &std::path::Path) {
    let point = |z: f32| json!({ "position": [0.0, 0.0, z], "wait": 0.0 });
    let route = json!({ "points": [point(0.0), point(-6.0)] });
    let npc = |behavior: &str| {
        let behavior = format!("plugins/NPCs/behaviors/{behavior}.behavior");
        vec![
            component("NavAgentComponent", json!({})),
            component("SensesComponent", json!({})),
            component(
                "AiControllerComponent",
                json!({ "behavior_asset": behavior }),
            ),
        ]
    };
    let mut guard = npc("Guard");
    guard.push(component("PatrolRouteComponent", route));
    let mut villager = npc("Wander");
    let group = json!({ "count": GROUP, "radius": 8.0 });
    villager.push(component("NpcGroupComponent", group));
    let mut hat = object("hat", 1.8);
    hat["parent"] = json!(FIRST);
    let mut first = object(FIRST, 0.0);
    first["transform"]["position"] = json!([15.0, 0.0, 15.0]);
    let ground = json!({ "half_extents": [40.0, 0.5, 40.0] });
    let components: Value = json!({
        "ground": [component("ColliderComponent", ground)],
        "navmesh": [component("NavmeshComponent", json!({}))],
        "camera": [component("CameraComponent", json!({}))],
        "guard": guard,
        FIRST: villager,
    });
    let objects = vec![
        object("ground", -0.5),
        object("navmesh", 0.0),
        object("camera", 5.0),
        object("guard", 0.0),
        first,
        hat,
    ];
    let text = level(objects, components, json!({}));
    write(&root.join("scene/a.level"), &text);
}

fn new_game() -> TickLoop {
    let mut game = TickLoop::new(TickMode::Fixed { dt: HEADLESS_STEP }, 1);
    game.enable_project_scripting().expect("scripting starts");
    game.set_session_kind(pulsar_world_registry::SessionKind::Headless);
    game.set_blocking_level_loads(true);
    game
}

/// The NPCs of a machine, by id: where they are, and whether they have a hat.
fn npcs(game: &TickLoop) -> BTreeMap<String, (DVec3, bool)> {
    let store = game.scene_store.read_traced();
    let world = &store.world;
    attachments::enabled_components::<AiControllerComponent>(world)
        .map(|(_, npc, _)| {
            let id = world.stable_id_of(npc).expect("it has an id").to_owned();
            let transform = world.get::<Transform>(npc).expect("it is somewhere");
            let hat = world.children_of(Some(npc)).len() == 1;
            (id, (transform.load().position.into(), hat))
        })
        .collect()
}

struct Session {
    /// The server, then the players.
    games: Vec<TickLoop>,
    due: Instant,
}

impl Session {
    /// One tick of every machine, in real time: the network is.
    fn tick(&mut self) {
        for game in &mut self.games {
            game.tick_once();
        }
        self.due += HEADLESS_STEP;
        match self.due.checked_duration_since(Instant::now()) {
            Some(wait) => std::thread::sleep(wait),
            None => self.due = Instant::now(),
        }
    }

    fn tick_until(&mut self, what: &str, done: impl Fn(&[TickLoop]) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done(&self.games) {
            let all: Vec<_> = self.games.iter().map(npcs).collect();
            assert!(Instant::now() < deadline, "timed out: {what}: {all:#?}");
            self.tick();
        }
    }

    fn join(&mut self, address: &str) {
        let mut game = new_game();
        game.connect_over(address, None, LINK).expect("connects");
        self.games.push(game);
    }

    /// Whether every player has the server's NPCs, whole.
    fn alike(games: &[TickLoop], count: usize) -> bool {
        let server = npcs(&games[0]);
        server.len() == count
            && games[1..].iter().all(|game| {
                let here = npcs(game);
                here.keys().eq(server.keys())
                    && here.iter().all(|(id, (_, hat))| *hat == (*id != "guard"))
            })
    }

    /// Walk for `ticks`; the farthest an NPC on a player's machine was from
    /// where the server has it, and how far the players' NPCs went.
    fn walk(&mut self, ticks: usize) -> (f64, BTreeMap<String, f64>) {
        let (mut apart, mut went) = (0.0_f64, BTreeMap::<String, f64>::new());
        let mut before = npcs(&self.games[1]);
        for _ in 0..ticks {
            self.tick();
            let server = npcs(&self.games[0]);
            for game in &self.games[1..] {
                for (id, (at, _)) in npcs(game) {
                    let there = server.get(&id).map_or(at, |(there, _)| *there);
                    apart = apart.max(at.distance(there));
                }
            }
            let now = npcs(&self.games[1]);
            for (id, (at, _)) in &now {
                let last = before.get(id).map_or(*at, |(last, _)| *last);
                *went.entry(id.clone()).or_default() += at.distance(last);
            }
            before = now;
        }
        (apart, went)
    }
}

#[test]
fn players_see_every_npc_and_group_where_the_server_has_them() {
    let project = tempfile::tempdir().expect("a folder");
    write(
        &project.path().join("Pulsar.toml"),
        "[project]\nname = \"t\"\n",
    );
    write_level(project.path());
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().to_string_lossy().into_owned());
    engine_fs::virtual_fs::mount_project(project.path());
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));

    let mut server = new_game();
    server.request_level("scene/a.level");
    server.process_level_requests().expect("the level loads");
    let mut builder = NavmeshBuilder::default();
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let world = &mut server.scene_store.write_traced().world;
        builder.update(world);
        if builder.is_idle() && navigation::of(world).is_some_and(|n| !n.read().is_settling()) {
            break;
        }
        assert!(Instant::now() < end, "the navmesh never settled");
        std::thread::sleep(Duration::from_millis(5));
    }
    let address = server
        .serve(([127, 0, 0, 1], 0).into(), None, Some(4))
        .expect("listens")
        .to_string();
    let mut session = Session {
        games: vec![server],
        due: Instant::now(),
    };
    session.join(&address);
    session.tick_until("a player has the guard and the group", |games| {
        Session::alike(games, 1 + GROUP)
    });

    let (apart, went) = session.walk(400);
    println!("at most {apart:.2} m from the server, went {went:.1?}");
    // 0.15 s of the network and of smoothing at 1.4 m/s, and lost datagrams.
    assert!(apart < 1.0, "{apart} m from where the server has it");
    let walked = went.values().filter(|went| **went > 2.0).count();
    assert!(walked > GROUP / 2, "few walked: {went:?}");
    assert!(went["guard"] > 2.0, "the guard did not patrol");

    // The first of the group is no more, and someone joins: the copies are
    // still of what the level had.
    {
        let world = &mut session.games[0].scene_store.write_traced().world;
        let first = world.entity_for(FIRST).expect("there");
        world.despawn_tree(first);
    }
    session.join(&address);
    session.tick_until("a late player has the guard and the rest", |games| {
        Session::alike(games, GROUP)
    });

    for game in &session.games[1..] {
        let world = &game.scene_store.read_traced().world;
        assert_eq!(world.query::<&Brain>().count(), 0, "only the server thinks");
        let groups = attachments::enabled_components::<NpcGroupComponent>(world);
        assert!(groups.count() > 0, "they are what the level says they are");
    }
}
