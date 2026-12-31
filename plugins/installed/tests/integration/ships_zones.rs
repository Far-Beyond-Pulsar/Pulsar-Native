//! Ships in a world that two servers share: a ship that flies over the edge
//! goes on in the other zone with all that is loose in it, and who boards a
//! ship of the other zone goes to that zone.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use engine_backend::scene::hierarchy_transform::{to_matrix, world_transform_of, write_transforms};
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::{SceneWorldExt as _, SpawnObject, Transform};
use glam::DVec3;
use installed_plugins as _;
use pulsar_class::replication::Copied;
use pulsar_game::standalone::HEADLESS_STEP;
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::World;
use pulsar_traits::builtin::PLAYER_CHARACTER_ROLE;
use serde_json::{json, Map, Value};

use crate::common::blueprint_game::{
    component, level, object, package_loose, write, write_class, Graph,
};
use crate::common::shared_world::Shared;

const WEST: usize = 0;
const EAST: usize = 1;
const PLAYER: usize = 2;
/// Rows of crates on the deck: more than a cut takes otherwise.
const ROWS: [usize; 2] = [25, 14];
/// Half the hold, and half a crate.
const HOLD: [f64; 3] = [12.0, 5.0, 5.0];
const CRATE: f64 = 0.2;
/// The top of the deck in the ship.
const DECK: f64 = -4.0;
const SPEED: f64 = 4.0;
/// How far something may move in the ship as it changes zones.
const STEADY: f64 = 0.05;

struct Level {
    objects: Vec<Value>,
    components: Map<String, Value>,
}

impl Level {
    /// With a ship at `x` that flies east at `speed`.
    fn with_ship(x: f64, speed: f64) -> Self {
        let mut level = Self {
            objects: Vec::new(),
            components: Map::new(),
        };
        let body = json!({
            "mass": 50000.0, "gravity_scale": 0.0, "linear_damping": 0.0,
            "linear_velocity": [speed, 0.0, 0.0],
        });
        let ship = vec![
            component("RigidBodyComponent", body),
            component("PhysicsGridComponent", json!({ "half_extents": HOLD })),
        ];
        level.put("ship", [x, 0.0, 0.0], ship);
        let half = [HOLD[0], 0.5, HOLD[2]];
        let deck = vec![component(
            "ColliderComponent",
            json!({ "half_extents": half }),
        )];
        level.scenery("deck", [0.0, DECK - 0.5, 0.0], deck);
        level.objects.last_mut().expect("the deck")["parent"] = json!("ship");
        level
    }

    fn scenery(&mut self, id: &str, at: [f64; 3], components: Vec<Value>) {
        let mut object = object(id, 0.0);
        object["transform"]["position"] = json!(at);
        self.objects.push(object);
        self.components.insert(id.into(), json!(components));
    }

    /// Something that one server has.
    fn put(&mut self, id: &str, at: [f64; 3], mut components: Vec<Value>) {
        components.push(component("ReplicationComponent", json!({})));
        self.scenery(id, at, components);
    }

    fn put_crate(&mut self, id: &str, at: [f64; 3]) {
        // At rest in what it is in.
        let body = json!({});
        let half = json!({ "half_extents": [CRATE, CRATE, CRATE] });
        let parts = vec![
            component("RigidBodyComponent", body),
            component("ColliderComponent", half),
        ];
        self.put(id, at, parts);
    }

    fn write(self, root: &Path, settings: Value) {
        let text = level(self.objects, Value::Object(self.components), settings);
        write(&root.join("scene/a.level"), &text);
    }
}

/// What `world` decides of `ids`, and where each is in the ship there.
fn own(world: &World, ids: &[String]) -> BTreeMap<String, DVec3> {
    let ship = world.entity_for("ship");
    let ship = ship.and_then(|ship| world_transform_of(world, ship));
    let Some(ship) = ship.map(|at| to_matrix(&at).inverse()) else {
        return BTreeMap::new();
    };
    let own = ids.iter().filter_map(|id| {
        let object = world.entity_for(id)?;
        if world.get::<Copied>(object).is_some() {
            return None;
        }
        let at = world_transform_of(world, object)?.position;
        Some((id.clone(), ship.transform_point3(at.into())))
    });
    own.collect()
}

fn owned(game: &TickLoop, ids: &[String]) -> BTreeMap<String, DVec3> {
    own(&game.scene_store.read_traced().world, ids)
}

/// Move `id`, which `game` decides about.
fn place(game: &TickLoop, id: &str, at: [f64; 3]) {
    let world = &game.scene_store.read_traced().world;
    let object = world.entity_for(id).expect("it is here");
    let mut transform = world.get::<Transform>(object).expect("a place").load();
    transform.position = at;
    write_transforms(world, &[(object, transform)]);
}

/// Tick `games` in real time, which the network is, until `done`.
fn until(games: &mut [TickLoop], what: &str, mut done: impl FnMut(&[TickLoop]) -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    let mut due = Instant::now();
    while !done(games) {
        assert!(Instant::now() < end, "never: {what}");
        for game in games.iter_mut() {
            game.tick_once();
        }
        due += HEADLESS_STEP;
        match due.checked_duration_since(Instant::now()) {
            Some(wait) => std::thread::sleep(wait),
            None => due = Instant::now(),
        }
    }
}

fn assert_steady(was: &BTreeMap<String, DVec3>, is: &BTreeMap<String, DVec3>) {
    for (id, was) in was {
        let is = is[id];
        assert!(was.distance(is) < STEADY, "{id} was at {was}, is at {is}");
    }
}

#[test]
fn a_ship_takes_all_that_is_loose_in_it_to_the_next_zone() {
    let from = -16.0;
    let mut ids = vec!["ship".to_owned()];
    let world = Shared::new(|root| {
        let mut level = Level::with_ship(from, SPEED);
        let mut put = |id: String, at: [f64; 3], body: Option<Vec<Value>>| {
            let at = [from + at[0], at[1], at[2]];
            match body {
                Some(parts) => level.put(&id, at, parts),
                None => level.put_crate(&id, at),
            }
            ids.push(id);
        };
        for x in 0..ROWS[0] {
            for z in 0..ROWS[1] {
                let at = [x as f64 * 0.6 - 9.0, DECK + CRATE, z as f64 * 0.6 - 4.0];
                put(format!("crate {x} {z}"), at, None);
            }
        }
        // A rover with a grid of its own, and something in that.
        let rover = vec![
            component("RigidBodyComponent", json!({ "mass": 500.0 })),
            component(
                "ColliderComponent",
                json!({ "half_extents": [1.2, 0.25, 1.2] }),
            ),
            component(
                "PhysicsGridComponent",
                json!({ "center": [0.0, 1.25, 0.0], "half_extents": [1.0, 1.0, 1.0] }),
            ),
        ];
        put("rover".into(), [10.0, DECK + 0.25, 0.0], Some(rover));
        put("load".into(), [10.0, DECK + 0.5 + CRATE, 0.0], None);
        let floor = json!({ "half_extents": [1.0, 0.1, 1.0] });
        let floor = vec![component("ColliderComponent", floor)];
        level.scenery("floor", [0.0, 0.15, 0.0], floor);
        level.objects.last_mut().expect("the floor")["parent"] = json!("rover");
        level.write(root, json!({}));
    });
    let mut games = ["west", "east"].map(|zone| world.server(zone));

    let (mut before, mut cuts) = (BTreeMap::new(), 0);
    until(&mut games, "the ship is in the east", |games| {
        let [west, east] = [&games[WEST], &games[EAST]].map(|game| owned(game, &ids));
        for id in west.keys() {
            assert!(!east.contains_key(id), "both have {id}");
        }
        // Never one without the others.
        for (zone, all) in [("west", &west), ("east", &east)] {
            let missing: Vec<_> = ids.iter().filter(|id| !all.contains_key(*id)).collect();
            let is_whole = all.is_empty() || missing.is_empty();
            assert!(is_whole, "the {zone} is without {missing:?}");
        }
        cuts += usize::from(west.is_empty() && east.is_empty());
        if !west.is_empty() {
            before = west;
        }
        !east.is_empty()
    });
    println!("nobody had it for {cuts} ticks");
    assert_eq!(before.len(), ids.len());
    assert_steady(&before, &owned(&games[EAST], &ids));

    // And it flies on with them.
    let flown = |game: &TickLoop| {
        let store = game.scene_store.read_traced();
        let ship = store.world.entity_for("ship").expect("it is here");
        world_transform_of(&store.world, ship)
            .expect("somewhere")
            .position[0]
    };
    until(&mut games, "it flies on", |games| flown(&games[EAST]) > 9.0);
    assert_steady(&before, &owned(&games[EAST], &ids));
    assert!(owned(&games[WEST], &ids).is_empty());
}

#[test]
fn who_boards_a_ship_of_the_other_zone_goes_to_that_zone() {
    // The ship is the east's, most of its hold is over the west.
    let ids = ["ship", "boards", "outside"].map(str::to_owned);
    let world = Shared::new(|root| {
        let mut level = Level::with_ship(2.0, 0.0);
        // Both under the ship: until the servers hear of each other, the west has
        // no deck that something could stand on.
        level.put_crate("boards", [-8.0, -10.0 + CRATE, 3.0]);
        let ground = json!({ "half_extents": [60.0, 0.5, 60.0] });
        let ground = vec![component("ColliderComponent", ground)];
        level.scenery("ground", [0.0, -10.5, 0.0], ground);
        level.put_crate("outside", [-8.0, -10.0 + CRATE, 0.0]);
        level.write(root, json!({}));
    });
    let mut games = ["west", "east"].map(|zone| world.server(zone));
    let has = |game: &TickLoop| owned(game, &ids).into_keys().collect::<Vec<_>>();
    until(&mut games, "the west knows the ship", |games| {
        let world = &games[WEST].scene_store.read_traced().world;
        world.entity_for("ship").is_some()
    });
    assert_eq!(has(&games[WEST]), ["boards", "outside"]);
    place(&games[WEST], "boards", [-8.0, DECK + CRATE, 0.0]);
    until(&mut games, "it is in the ship's zone", |games| {
        has(&games[EAST]) == ["boards", "ship"]
    });
    let since = Instant::now();
    until(&mut games, "it stays there", |games| {
        assert_eq!(has(&games[EAST]), ["boards", "ship"]);
        since.elapsed() > Duration::from_secs(1)
    });
    let store = games[WEST].scene_store.read_traced();
    let outside = store.world.entity_for("outside").expect("the west has it");
    assert!(store.world.get::<Copied>(outside).is_none());
}

#[test]
fn a_player_aboard_goes_with_the_ship_and_stands_where_they_stood() {
    let from = -16.0;
    let world = Shared::new(|root| {
        let parts = json!([{
            "slot_id": "9e000000-0000-4000-8000-000000000011",
            "class_name": "CharacterControllerComponent", "enabled": true, "data": {}
        }]);
        let graph = Graph::default().blueprint(&[], &["pulsar.PlayerCharacter"]);
        let id = "9e000000-0000-4000-8000-000000000010";
        write_class(root, "Crew", id, &graph, parts);
        let settings = json!({
            "player_character_blueprint": "classes/Crew.class/graph_save.json",
            "player_start": [from + 4.0, DECK + 1.5, 0.0],
        });
        let mut level = Level::with_ship(from, SPEED);
        level.put_crate("cargo", [from - 3.0, DECK + CRATE, 0.0]);
        level.write(root, settings);
        let project = r#"{ "startup_level": "scene/a.level", "levels": [] }"#;
        write(&root.join("Pulsar/project.json"), project);
        // Compiles the class.
        let out = tempfile::tempdir().expect("a folder");
        package_loose(root, out.path());
    });
    let mut gateway = world.gateway();
    let mut games = Vec::from(["west", "east"].map(|zone| world.server(zone)));
    games.push(world.player(&gateway));

    let crew = |game: &TickLoop| {
        let store = game.scene_store.read_traced();
        let world = &store.world;
        let roles = world.query::<&pulsar_game::roles::RoleEntity>();
        let mut crew = roles.filter(|(_, it)| it.role == PLAYER_CHARACTER_ROLE);
        let crew = crew.find(|(it, _)| world.get::<Copied>(*it).is_none())?.0;
        let ids = [world.stable_id_of(crew)?.to_owned()];
        own(world, &ids).into_values().next()
    };
    let ship = ["ship".to_owned()];
    let mut before = None;
    // Where the player's machine has the cargo in the ship, once the ship
    // took it along.
    let cargo = ["cargo".to_owned()];
    let (mut shown, mut farthest, mut looks) = (None, 0.0_f64, 0);
    let mut look = |games: &[TickLoop]| {
        let seen = owned(&games[PLAYER], &cargo).into_values().next();
        let flies = owned(&games[PLAYER], &ship).len() == 1;
        looks += usize::from(flies);
        if let Some(seen) = seen.filter(|_| looks > 60) {
            let first: DVec3 = *shown.get_or_insert(seen);
            farthest = farthest.max(first.distance(seen));
        }
    };
    until(&mut games, "the player is in the east", |games| {
        assert!(gateway.step());
        look(games);
        if let Some(at) = crew(&games[WEST]) {
            before = Some(at);
        }
        crew(&games[EAST]).is_some()
    });
    let before = before.expect("they began in the west");
    assert!(before.y > DECK && before.y < DECK + 1.6, "aboard: {before}");
    assert_eq!(owned(&games[EAST], &ship).len(), 1, "the ship came first");
    let since = Instant::now();
    until(&mut games, "a second later", |games| {
        assert!(gateway.step());
        look(games);
        let at = crew(&games[EAST]).expect("they stay");
        assert!(at.distance(before) < 4.0 * STEADY, "{before} {at}");
        since.elapsed() > Duration::from_secs(1)
    });
    assert!(crew(&games[WEST]).is_none());
    assert!(shown.is_some_and(|at| at.y < DECK + 1.0), "{shown:?}");
    assert!(farthest < STEADY, "it moves {farthest} m in the ship");

    // What is made under something while the game runs is under it there too.
    let hat = {
        let world = &mut games[EAST].scene_store.write_traced().world;
        let object = SpawnObject::new("hat").with_id("hat");
        let hat = world.spawn_object(object).expect("a new id");
        let cargo = world.entity_for("cargo");
        world.reparent(hat, cargo).expect("no cycle");
        let mut transform = world.get_mut::<Transform>(hat).expect("it is");
        transform.get_mut().position = [0.0, 0.5, 0.0];
        hat
    };
    games[EAST].replicate(hat);
    until(&mut games, "the player sees it on the cargo", |games| {
        assert!(gateway.step());
        let world = &games[PLAYER].scene_store.read_traced().world;
        let Some(hat) = world.entity_for("hat") else {
            return false;
        };
        let place = world.get::<Transform>(hat).map(|at| at.load().position);
        let above = world.parent_of(hat).and_then(|it| world.stable_id_of(it));
        above == Some("cargo") && place.is_some_and(|[_, y, _]| (y - 0.5).abs() < 0.01)
    });
}
