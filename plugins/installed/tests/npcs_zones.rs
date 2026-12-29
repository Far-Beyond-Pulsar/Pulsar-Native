//! NPCs in a world that two servers share: each NPC thinks on one of them, the
//! one whose ground it is on, and a guard whose round leads over the edge goes
//! back and forth between them without losing its way. And it is the same hour
//! on both.

#![expect(clippy::disallowed_methods)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt as _;
use glam::DVec3;
use installed_plugins as _;
use npcs_plugin::npcs_component::controller::remember;
use npcs_plugin::npcs_component::npcs_behavior::tree::Value as Tree;
use npcs_plugin::npcs_component::{
    budget, watch, AiControllerComponent, DayClockComponent, NavAgentComponent, ScheduleComponent,
};
use pulsar_class::replication::Copied;
use pulsar_content::ContentRoot;
use pulsar_core::TickMode;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_game::zones::ZoneMap;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments;
use pulsar_world_registry::pulsar_scene_model::Transform;
use serde_json::{json, Value};

#[path = "common/blueprint_game.rs"]
mod blueprint_game;
use blueprint_game::{component, level, object, write};

const WEST: usize = 0;
const EAST: usize = 1;
const GROUP: usize = 6;
/// How many a camp beside the edge keeps.
const SCOUTS: usize = 3;
/// Where the guard's round begins and how far east it leads, over the edge at 0.
const FROM: f64 = -8.0;
const TO: f64 = 8.0;

/// What the guard is told at the start, in a memory value of its own.
const PASSWORD: &str = "swordfish";

/// The plugin's guard, with one more thing to remember.
fn write_guard(root: &std::path::Path) {
    let text = include_str!("../../vendor/npcs/assets/behaviors/Guard.behavior");
    let mut guard: Value = serde_json::from_str(text).expect("a behavior");
    let memory = guard["memory"].as_array_mut().expect("it remembers");
    memory.push(json!({ "id": "m9", "name": "Password", "type": "text" }));
    write(&root.join("guard.behavior"), &guard.to_string());
}

fn write_level(root: &std::path::Path) {
    write_guard(root);
    let npc = |behavior: &str| {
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
    let mut guard = npc("guard.behavior");
    let round = json!({ "points": [point(0.0), point(TO - FROM)] });
    guard.push(component("PatrolRouteComponent", round));
    let mut villager = npc("plugins/NPCs/behaviors/Wander.behavior");
    let group = json!({ "count": GROUP, "radius": 4.0 });
    villager.push(component("NpcGroupComponent", group));
    let camp = json!({ "template": "scout", "alive": SCOUTS, "at_once": SCOUTS, "radius": 2.0 });
    let ground = json!({ "half_extents": [60.0, 0.5, 60.0] });
    let components: Value = json!({
        "ground": [component("ColliderComponent", ground)],
        "navmesh": [component("NavmeshComponent", json!({}))],
        "guard": guard,
        "villager": villager,
        "scout": [component("NavAgentComponent", json!({}))],
        "camp": [component("SpawnerComponent", camp)],
    });
    let objects = vec![
        object("ground", -0.5),
        object("navmesh", 0.0),
        at("guard", FROM, 0.0),
        at("villager", 40.0, 30.0),
        at("scout", -6.0, -30.0),
        at("camp", -4.0, -30.0),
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
    let known = game
        .keep_world(store.to_str().expect("a path"), Duration::from_secs(1))
        .expect("a store");
    let me = map.named(zone).expect("a zone of the map");
    game.serve_zone(Arc::clone(map), me, "secret for this test", None)
        .expect("listens");
    // One that was here before goes on with what its store has.
    if !(known && game.request_kept_world()) {
        game.request_level("scene/a.level");
    }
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

/// The guard of `game`, as something that thinks.
fn guard(world: &World) -> Option<Entity> {
    watch::find(world, "guard").filter(|&guard| watch::thoughts(world, guard).is_some())
}

/// What the guard of `game` has as its password.
fn password(game: &TickLoop) -> Option<String> {
    let store = game.scene_store.read_traced();
    let memory = watch::thoughts(&store.world, guard(&store.world)?)?.memory;
    let mut memory = memory.into_iter();
    memory
        .find(|(_, name, _)| name == "Password")
        .map(|(.., value)| value)
}

/// Those that `game` decides about.
fn own(game: &TickLoop) -> BTreeMap<String, DVec3> {
    let all = npcs(game).into_iter();
    all.filter(|(_, (_, is_copy))| !is_copy)
        .map(|(id, (at, _))| (id, at))
        .collect()
}

/// The scouts each server has of its own, the sleeping one left out.
fn scouts(games: &[TickLoop; 2]) -> [usize; 2] {
    games.each_ref().map(|game| {
        let store = game.scene_store.read_traced();
        let world = &store.world;
        attachments::enabled_components::<NavAgentComponent>(world)
            .filter(|&(_, npc, _)| world.get::<Copied>(npc).is_none())
            .filter_map(|(_, npc, _)| world.stable_id_of(npc))
            .filter(|id| id.starts_with("scout"))
            .count()
    })
}

fn free_address() -> String {
    let free = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    free.local_addr().expect("its address").to_string()
}

/// A project that two servers share.
struct Shared {
    folder: tempfile::TempDir,
    map: Arc<ZoneMap>,
    /// The project is the process's: one test at a time has one.
    _alone: MutexGuard<'static, ()>,
}

impl Shared {
    fn new(write_level: impl FnOnce(&std::path::Path)) -> Self {
        static ALONE: Mutex<()> = Mutex::new(());
        let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        // An unoptimized build gets too little done in a frame's share.
        budget::take_the_time_it_needs();
        let folder = tempfile::tempdir().expect("a folder");
        let root = folder.path();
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
        Self {
            folder,
            map,
            _alone: alone,
        }
    }

    fn server(&self, zone: &str) -> TickLoop {
        server(self.folder.path(), &self.map, zone)
    }
}

/// The clocks of `game`: how many there are, and what the first says.
fn clock(game: &TickLoop) -> (usize, u32, f64) {
    let store = game.scene_store.read_traced();
    let clocks = attachments::enabled_components::<DayClockComponent>(&store.world);
    let clocks: Vec<_> = clocks.map(|(.., it)| (it.day, it.hour.into())).collect();
    let (day, hour) = clocks.first().copied().unwrap_or((0, f64::NAN));
    (clocks.len(), day, hour)
}

fn change_clock(game: &TickLoop, change: impl FnOnce(&mut DayClockComponent)) {
    let mut store = game.scene_store.write_traced();
    let mut clocks = attachments::enabled_components::<DayClockComponent>(&store.world);
    let clock = clocks.next().expect("it has a clock").0;
    drop(clocks);
    change(&mut store.world.get_mut(clock).expect("it is there"));
}

/// Play until `done`, in the time that a player's watch shows.
fn until(games: &mut [TickLoop], what: &str, mut done: impl FnMut(&[TickLoop]) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done(games) {
        let clocks: Vec<_> = games.iter().map(clock).collect();
        assert!(Instant::now() < end, "never {what}: {clocks:?}");
        let next = Instant::now() + HEADLESS_STEP;
        for game in games.iter_mut() {
            game.tick_once();
        }
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
}

/// Whether all have one clock, and these say the same to a minute of the day.
fn agree(games: &[TickLoop]) -> bool {
    let clocks: Vec<_> = games.iter().map(clock).collect();
    clocks.iter().all(|(count, day, hour)| {
        (*count, *day) == (1, clocks[0].1) && (hour - clocks[0].2).abs() < 1.0 / 60.0
    })
}

/// Whether it is about `hour` with all.
fn is_about(games: &[TickLoop], hour: f64) -> bool {
    let near = |game| (hour..hour + 1.0).contains(&clock(game).2);
    agree(games) && games.iter().all(near)
}

/// Two with a schedule, one in each zone, and `clock` well inside the east.
fn write_day(root: &std::path::Path, clock: Option<Value>) {
    let mut objects = Vec::new();
    let mut components = serde_json::Map::new();
    let day = json!({ "entries": [{ "at": 8.0, "activity": "work", "place": "" }] });
    let mut put = |id: &str, x: f64, class: &str, value: Value| {
        let mut object = object(id, 0.0);
        object["transform"]["position"] = json!([x, 0.0, 30.0]);
        objects.push(object);
        components.insert(id.into(), json!([component(class, value)]));
    };
    put("smith", -30.0, "ScheduleComponent", day.clone());
    put("baker", 30.0, "ScheduleComponent", day);
    if let Some(clock) = clock {
        put("clock", 300.0, "DayClockComponent", clock);
    }
    let text = level(objects, components.into(), json!({}));
    write(&root.join("scene/a.level"), &text);
}

#[test]
fn it_is_the_same_hour_on_every_server_whichever_was_away() {
    // An hour of the day takes ten seconds.
    let begins = json!({ "hour": 6.0, "minutes_per_day": 4.0 });
    for clock_of_the_level in [Some(begins), None] {
        let has_clock = clock_of_the_level.is_some();
        let world = Shared::new(|root| write_day(root, clock_of_the_level));
        let mut games = vec![world.server("west"), world.server("east")];
        let first = if has_clock { 6.0 } else { 8.0 };
        until(&mut games, "at the first hour", |games| {
            is_about(games, first)
        });

        // What either sets holds for both, back in time too, and it goes on
        // as fast on both.
        change_clock(&games[WEST], |clock| {
            (clock.hour, clock.minutes_per_day) = (20.0, 4.0);
        });
        until(&mut games, "at eight", |games| is_about(games, 20.0));
        change_clock(&games[EAST], |clock| clock.hour = 3.0);
        until(&mut games, "at three", |games| is_about(games, 3.0));
        until(&mut games, "a quarter later", |games| {
            assert!(agree(games));
            clock(&games[WEST]).2 > 3.25
        });

        // One is away while the day ends, and comes back with its old store.
        let kept = Instant::now();
        until(&mut games, "in the store", |_| {
            kept.elapsed() > Duration::from_secs(2)
        });
        games.pop();
        change_clock(&games[WEST], |clock| (clock.day, clock.hour) = (1, 9.0));
        until(&mut games, "at nine", |games| is_about(games, 9.0));
        games.push(world.server("east"));
        until(&mut games, "at nine for both", |games| is_about(games, 9.0));
        assert_eq!(clock(&games[EAST]).1, 1, "the second day");

        // Both end, and go on with the hour they had.
        let kept = Instant::now();
        until(&mut games, "in the stores", |_| {
            kept.elapsed() > Duration::from_secs(2)
        });
        games.clear();
        games.extend(["west", "east"].map(|zone| world.server(zone)));
        until(&mut games, "at nine again", |games| is_about(games, 9.0));
        assert_eq!(clock(&games[WEST]).1, 1, "the second day");
        let schedules = |game: &TickLoop| {
            let store = game.scene_store.read_traced();
            attachments::enabled_components::<ScheduleComponent>(&store.world).count()
        };
        assert!(games.iter().all(|game| schedules(game) == 2));
    }
}

#[test]
fn each_npc_thinks_on_one_server_and_keeps_its_round_across_the_edge() {
    let world = Shared::new(write_level);
    let mut games = ["west", "east"].map(|zone| world.server(zone));
    assert_eq!(own(&games[WEST]).keys().collect::<Vec<_>>(), ["guard"]);
    assert_eq!(own(&games[EAST]).keys().collect::<Vec<_>>(), ["villager"]);

    let told = Instant::now() + Duration::from_secs(20);
    while password(&games[WEST]).is_none() {
        assert!(Instant::now() < told, "the guard never began");
        games[WEST].tick_once();
        std::thread::sleep(Duration::from_millis(1));
    }
    {
        let mut store = games[WEST].scene_store.write_traced();
        let guard = guard(&store.world).expect("it thinks");
        remember(
            &mut store.world,
            guard,
            "Password".into(),
            Tree::Text(PASSWORD.into()),
        )
        .expect("it has a place for it");
    }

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
        let scouts = scouts(&games);
        assert!(scouts[WEST] <= SCOUTS && scouts[EAST] == 0, "{scouts:?}");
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
    let last = own(&games[WEST]).contains_key("guard");
    assert_eq!(
        password(&games[if last { WEST } else { EAST }]),
        Some(format!("\"{PASSWORD}\"")),
        "it forgot on its way"
    );
    println!("the guard turned at {legs:.2?}");
    for (turn, at) in legs.iter().enumerate() {
        let corner = if turn % 2 == 0 { TO } else { FROM };
        assert!((at - corner).abs() < 1.0, "its round moved: {legs:?}");
    }
    assert!(was_copied, "the other server sees who comes near the edge");
    let villagers = own(&games[EAST]).keys().filter(|id| *id != "guard").count();
    assert_eq!(villagers, GROUP);
    assert_eq!(scouts(&games), [SCOUTS, 0], "the camp is the west's");
}
