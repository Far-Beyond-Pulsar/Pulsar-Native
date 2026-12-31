//! One world on several servers: what walks out of a zone goes on in the next
//! one as it was, and is in one of them, whichever server ends when.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use std::time::Duration;

use engine_backend::scene::level_streaming::{layers, StreamingClassRegistration};
use engine_backend::scene::OneServerClassRegistration;
use pulsar_class::replication::Copied;
use pulsar_world_store::{Batch, Store, StoreError, Visit};

use super::keep::{keep, Shelf};
use super::killed::Random;
use super::left::world_of;
use super::logs::{with_a_diary, WALL};
use super::players::{
    assert_has, begin, play_as, project, put_under, roles_of, seat, set_coins, theirs, ticks,
};
use super::*;
use crate::logs::diary::{lines, write};
use crate::zones::moves::Word;
use crate::zones::{Heard, Wire, Zone, ZoneError, ZoneMap};

/// `west` has what is below x = 0; `north` and `south` the rest.
const MAP: &str = r#"{ "zones": { "west": "", "north": "", "south": "" },
    "ground": { "x": 0, "below": "west",
                "above": { "z": 0, "below": "north", "above": "south" } } }"#;

/// Somewhere well inside each zone, in the order of their names.
const INSIDE: [(&str, [f64; 3]); 3] = [
    ("north", [30.0, 0.0, -30.0]),
    ("south", [30.0, 0.0, 30.0]),
    ("west", [-30.0, 0.0, 0.0]),
];

/// What servers say to each other, without a network.
#[derive(Clone, Default)]
struct Hub(Arc<Mutex<Switch>>);

#[derive(Default)]
struct Switch {
    up: Vec<Zone>,
    said: BTreeMap<Zone, VecDeque<(Zone, Heard)>>,
    /// The server of this zone cannot read what comes.
    cannot_read: Option<Zone>,
}

struct Line {
    hub: Hub,
    me: Zone,
}

impl Hub {
    fn line(&self, me: Zone) -> Box<Line> {
        let mut switch = self.0.lock().unwrap();
        for other in switch.up.clone() {
            switch
                .said
                .entry(other)
                .or_default()
                .push_back((me, Heard::Met));
            switch
                .said
                .entry(me)
                .or_default()
                .push_back((other, Heard::Met));
        }
        switch.up.push(me);
        Box::new(Line {
            hub: self.clone(),
            me,
        })
    }

    fn unplug(&self, me: Zone) {
        let mut switch = self.0.lock().unwrap();
        switch.up.retain(|zone| *zone != me);
        switch.said.remove(&me);
        for other in switch.up.clone() {
            let said = switch.said.entry(other).or_default();
            // What was on its way is lost with it.
            said.retain(|(from, _)| *from != me);
            said.push_back((me, Heard::Lost));
        }
    }
}

impl Wire for Line {
    fn listen(&mut self) -> Vec<(Zone, Heard)> {
        let mut switch = self.hub.0.lock().unwrap();
        let said = switch.said.get_mut(&self.me);
        said.map(std::mem::take).into_iter().flatten().collect()
    }

    fn say(&mut self, to: Zone, mut word: Word) {
        let mut switch = self.hub.0.lock().unwrap();
        if let (true, Word::Parcel { bytes, .. }) = (switch.cannot_read == Some(to), &mut word) {
            *bytes = b"of another game".as_slice().into();
        }
        if switch.up.contains(&to) {
            let said = switch.said.entry(to).or_default();
            said.push_back((self.me, Heard::Word(word)));
        }
    }
}

/// A store that is cut off when its server crashes: the thread that writes
/// goes on for a moment, which a process that is gone does not.
struct Fragile {
    shelf: Shelf,
    alive: Arc<Mutex<bool>>,
}

impl Store for Fragile {
    fn place(&self) -> &str {
        "memory"
    }

    fn get(&mut self, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        self.shelf.get(key)
    }

    fn scan(&mut self, prefix: &str, visit: &mut Visit) -> Result<(), StoreError> {
        self.shelf.scan(prefix, visit)
    }

    fn commit(&mut self, batch: &Batch) -> Result<(), StoreError> {
        // Held: a commit that began is over when the server is gone.
        let alive = self.alive.lock().unwrap();
        if !*alive {
            return Err(StoreError::Failed("crashed".into()));
        }
        self.shelf.commit(batch)
    }
}

pub(super) struct Server {
    pub game: TickLoop,
    alive: Arc<Mutex<bool>>,
}

/// A world in zones.
pub(super) struct Land {
    dir: Project,
    pub map: Arc<ZoneMap>,
    hub: Hub,
    shelves: Vec<Shelf>,
    pub servers: Vec<Option<Server>>,
}

impl Land {
    pub(super) fn new(dir: Project) -> Self {
        let mut land = Self::of(dir, ZoneMap::read(MAP).unwrap());
        (0..3).for_each(|zone| land.start(zone));
        land
    }

    /// Without a server.
    pub fn of(dir: Project, map: ZoneMap) -> Self {
        Self {
            dir,
            map: Arc::new(map),
            hub: Hub::default(),
            shelves: Vec::new(),
            servers: Vec::new(),
        }
    }

    pub fn start(&mut self, zone: usize) {
        while self.servers.len() <= zone {
            self.servers.push(None);
            self.shelves.push(Shelf::default());
        }
        let alive = Arc::new(Mutex::new(true));
        let store = Fragile {
            shelf: self.shelves[zone].clone(),
            alive: Arc::clone(&alive),
        };
        let mut game = new_game(self.dir.path());
        install_log(&mut game.scripts.as_ref().unwrap().lock().unwrap());
        let known = game
            .keep_world_in(Box::new(store), Duration::from_secs(3600))
            .unwrap();
        let me = Zone(zone as u16);
        let line = self.hub.line(me);
        game.join_zones(Arc::clone(&self.map), me, line).unwrap();
        if known {
            assert!(game.request_kept_world());
            game.process_level_requests().unwrap();
            ticks(&mut game);
        } else {
            begin(&mut game, None);
        }
        self.servers[zone] = Some(Server { game, alive });
    }

    pub fn crash(&mut self, zone: usize) {
        let server = self.servers[zone].take().unwrap();
        *server.alive.lock().unwrap() = false;
        self.hub.unplug(Zone(zone as u16));
        drop(server);
    }

    /// End the server of `zone` as one that is told to stop.
    pub fn close(&mut self, zone: usize) {
        let mut server = self.servers[zone].take().unwrap();
        server.game.end_session();
        self.hub.unplug(Zone(zone as u16));
    }

    pub fn game(&mut self, zone: usize) -> &mut TickLoop {
        &mut self.servers[zone].as_mut().unwrap().game
    }

    pub fn tick(&mut self) {
        for server in self.servers.iter_mut().flatten() {
            server.game.tick_once();
        }
    }

    /// Tick until `done`.
    #[track_caller]
    pub fn until(&mut self, done: impl Fn(&mut Self) -> bool) {
        let give_up = std::time::Instant::now() + Duration::from_secs(20);
        while !done(self) {
            assert!(std::time::Instant::now() < give_up, "it never happened");
            self.tick();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// These are the players of the session, which every server knows. Those
    /// who play somewhere have a character then.
    #[track_caller]
    fn join(&mut self, players: &[(i64, &str)]) {
        (0..3).for_each(|zone| seat(self.game(zone), players));
        self.rest();
    }

    pub(super) fn rest(&mut self) {
        for _ in 0..40 {
            self.tick();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// The zones that have the character of `player`.
    fn plays_in(&mut self, player: i64) -> Vec<usize> {
        let zones = 0..3usize;
        let has = |zone: &usize| {
            let driver = self.game(*zone).scripts.as_ref().unwrap().lock().unwrap();
            driver.character_of(player).is_some()
        };
        zones.filter(has).collect()
    }

    pub(super) fn has(&mut self, zone: usize, id: &str) -> bool {
        let game = self.game(zone);
        let store = game.scene_store.read();
        store.world.entity_for(id).is_some()
    }

    pub(super) fn put(&mut self, zone: usize, id: &str, place: [f64; 3]) {
        move_to(&self.game(zone).scene_store.read().world, id, place);
    }
}

/// The level of the players' tests, with `count` heroes that have vaults, all
/// in the north, and a wall that is scenery.
pub(super) fn land_project(count: usize) -> Project {
    let dir = project();
    write_class(dir.path(), "Hero", HERO, Some(hero_module()), None);
    let path = dir.path().join("test.level");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut level: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut objects = Vec::new();
    for n in 0..count {
        let id = format!("npc{n}");
        let mut object = level["objects"][0].clone();
        object["id"] = json!(id);
        object["transform"]["position"] = json!(INSIDE[0].1);
        objects.push(object);
        level["components"][id] = json!([placed(HERO, "Hero"), vault(n as i32, None)]);
    }
    // What play may take is one zone's.
    level["objects"][0]["transform"]["position"] = json!(INSIDE[0].1);
    let rule = json!({ "class_name": "ReplicationComponent", "enabled": true, "data": {} });
    let crate_ = level["components"]["crate"].as_array_mut().unwrap();
    crate_.push(rule);
    let mut wall = level["objects"][0].clone();
    wall["id"] = json!("wall");
    objects.push(wall);
    level["objects"].as_array_mut().unwrap().extend(objects);
    std::fs::write(path, level.to_string()).unwrap();
    dir
}

/// What the server of the next zone cannot read stays with the one it is from,
/// also when that one ends, and goes on when a server is there that can.
#[test]
fn what_the_next_zone_cannot_read_is_not_lost() {
    let mut land = Land::new(land_project(3));
    let count = |land: &mut Land, id: &str| (0..3).filter(|zone| land.has(*zone, id)).count();
    land.hub.0.lock().unwrap().cannot_read = Some(Zone(2));
    land.put(0, "npc0", INSIDE[2].1);
    land.until(|land| !land.has(0, "npc0"));
    land.rest();
    land.put(0, "npc1", INSIDE[2].1);
    land.until(|land| !land.has(0, "npc1"));
    land.rest();
    assert_eq!(land.game(0).parcels_waiting(), 2, "it lets go of neither");
    assert_eq!((count(&mut land, "npc0"), count(&mut land, "npc1")), (0, 0));
    // Others still come and go.
    land.put(0, "npc2", INSIDE[1].1);
    land.until(|land| land.has(1, "npc2"));
    let all_kept = |land: &mut Land| (0..3).for_each(|zone| keep(land.game(zone)));
    land.until(|land| {
        all_kept(land);
        land.game(0).parcels_waiting() == 2
    });

    for zone in [0, 2] {
        land.crash(zone);
        land.start(zone);
    }
    land.rest();
    all_kept(&mut land);
    land.rest();
    assert_eq!(land.game(0).parcels_waiting(), 2);

    land.hub.0.lock().unwrap().cannot_read = None;
    land.crash(2);
    land.start(2);
    land.until(|land| land.has(2, "npc0") && land.has(2, "npc1"));
    land.until(|land| {
        all_kept(land);
        land.game(0).parcels_waiting() == 0
    });
    for (n, id) in ["npc0", "npc1"].into_iter().enumerate() {
        assert_eq!(count(&mut land, id), 1);
        let store = land.game(2).scene_store.read();
        assert_eq!(vaults(&store.world, id)[0].1.coins, n as i32);
    }
}

/// What would go to a zone that is gone for long stays in the world once much
/// waits for that zone, and goes on by itself when it is back.
#[test]
fn what_goes_to_a_zone_that_is_gone_stays_when_much_waits_for_it() {
    let mut land = Land::new(land_project(3));
    land.game(0).limit_parcels(1);
    land.crash(2);
    land.put(0, "npc0", INSIDE[2].1);
    land.until(|land| !land.has(0, "npc0"));
    land.put(0, "npc1", INSIDE[2].1);
    land.rest();
    assert!(land.has(0, "npc1"), "it plays on where it was");
    assert_eq!(land.game(0).parcels_waiting(), 1);
    // Others still come and go.
    land.put(0, "npc2", INSIDE[1].1);
    land.until(|land| land.has(1, "npc2"));

    land.start(2);
    let keep_all = |land: &mut Land| (0..3).for_each(|zone| keep(land.game(zone)));
    land.until(|land| {
        keep_all(land);
        land.has(2, "npc0") && land.has(2, "npc1")
    });
    assert!(!land.has(0, "npc0") && !land.has(0, "npc1"));
}

#[test]
fn a_level_is_shared_out() {
    let mut land = Land::new(land_project(2));
    for (zone, inside) in INSIDE.iter().enumerate().take(3) {
        assert_eq!(land.has(zone, "npc0"), zone == 0, "{}", inside.0);
        assert!(land.has(zone, "wall"), "scenery is everywhere");
    }
    // Who is new begins in the zone with the level's start, and only there.
    land.join(&[(1, "ann")]);
    assert_eq!(land.plays_in(1), [1]);
}

/// A level of a zone streams: its server has the scenery around who is in it,
/// and all that only it has.
#[test]
fn a_zone_has_the_scenery_around_its_players() {
    let dir = land_project(1);
    let path = dir.path().join("test.level");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut level: serde_json::Value = serde_json::from_str(&text).unwrap();
    // `n0` to `n99`, 10 m apart, from 500 m west to 490 m east.
    let mut scenery = Vec::new();
    for n in 0..100 {
        let id = format!("n{n}");
        let mut object = level["objects"][0].clone();
        object["id"] = json!(id);
        object["transform"]["position"] = json!([f64::from(n) * 10.0 - 500.0, 0.0, -30.0]);
        if n >= 95 {
            object["props"]["layer"] = json!("east");
        }
        level["components"][id] = json!([vault(1, None)]);
        scenery.push(object);
    }
    level["objects"].as_array_mut().unwrap().extend(scenery);
    // An older one never streams.
    level["version"] = json!("2.3");
    let settings = [
        ("level_streaming", json!(true)),
        ("streaming_cell_size", json!(10.0)),
        ("streaming_load_range", json!(100.0)),
    ];
    for (key, value) in settings {
        level["world_settings"][key] = value;
    }
    std::fs::write(path, level.to_string()).unwrap();

    let mut land = Land::new(dir);
    // A layer is on or off in every zone, also in one whose server was away.
    let set = |land: &mut Land, zone: usize, on: bool| {
        let store = land.game(zone).scene_store.read();
        assert!(layers::set_on(&store.world, "east", on));
    };
    let is_on = |land: &mut Land, zone: usize| {
        let store = land.game(zone).scene_store.read();
        layers::is_on(&store.world, "east")
    };
    set(&mut land, 2, false);
    land.until(|land| (0..3).all(|zone| !is_on(land, zone)));
    land.crash(1);
    set(&mut land, 0, true);
    land.until(|land| is_on(land, 2));
    land.start(1);
    set(&mut land, 0, false);
    land.until(|land| (0..3).all(|zone| !is_on(land, zone)));

    land.join(&[(1, "ann")]);
    let at = land.plays_in(1)[0];
    let [hero, _] = roles_of(land.game(at), 1);
    let walk = |land: &mut Land, x: f64| {
        let at = land.plays_in(1)[0];
        land.put(at, &hero, [x, 0.0, -30.0]);
    };
    walk(&mut land, 400.0);
    land.until(|land| land.has(0, "n90"));
    assert!(!land.has(0, "n95"), "its layer is off");
    assert!(!land.has(0, "n10") && !land.has(2, "n90") && !land.has(2, "n10"));
    // One that acts is there whoever is near, and once.
    land.put(0, "npc0", [250.0, 0.0, -30.0]);
    land.rest();
    assert!(land.has(0, "npc0"));
    land.put(0, "npc0", [-250.0, 0.0, -30.0]);
    land.until(|land| land.has(2, "npc0"));
    assert!(!land.has(0, "npc0"));

    // The player goes on in the next zone, and finds its scenery.
    walk(&mut land, -400.0);
    land.until(|land| land.plays_in(1) == [2] && land.has(2, "n10"));
    land.until(|land| !land.has(0, "n90"));
    assert!(!land.has(0, "n10"), "nobody is there on this server");

    // What play did to it is kept with the zone.
    {
        let mut store = land.game(2).scene_store.write();
        move_to(&store.world, "n10", [-400.0, 5.0, -30.0]);
        let gone = entity(&store.world, "n11");
        store.world.despawn_tree(gone);
    }
    land.tick();
    keep(land.game(2));
    land.crash(2);
    land.start(2);
    land.join(&[(1, "ann")]);
    land.until(|land| land.plays_in(1) == [2] && land.has(2, "n12"));
    assert!(land.has(2, "n10") && !land.has(2, "n11"));
    let store = land.game(2).scene_store.read();
    let n10 = entity(&store.world, "n10");
    let height = store.world.get::<Transform>(n10).unwrap().load().position[1];
    assert_eq!(height, 5.0);
    drop(store);
    let npcs = (0..3).filter(|zone| land.has(*zone, "npc0")).count();
    assert_eq!(npcs, 1);
}

/// Change the level of `dir`, which is as old as the players' tests, to one
/// that may stream.
pub(super) fn change_level(dir: &Project, change: impl FnOnce(&mut serde_json::Value)) {
    let path = dir.path().join("test.level");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut level: serde_json::Value = serde_json::from_str(&text).unwrap();
    level["version"] = json!("2.3");
    change(&mut level);
    std::fs::write(path, level.to_string()).unwrap();
}

/// Whether the layer "quest" is on in each zone.
fn quest_is_on(land: &mut Land) -> [bool; 3] {
    std::array::from_fn(|zone| {
        let store = land.game(zone).scene_store.read();
        layers::is_on(&store.world, "quest")
    })
}

/// Every zone knows a layer whose only object one of them has, and can turn it
/// off and on; whether or not anything of the level streams there.
#[test]
fn a_zone_knows_a_layer_that_has_nothing_there() {
    for streams in [false, true] {
        let dir = land_project(1);
        change_level(&dir, |level| {
            level["world_settings"]["level_streaming"] = json!(streams);
            level["components"]["wall"] = json!([vault(1, None)]);
            let objects = level["objects"].as_array_mut().unwrap();
            let npc = objects.iter_mut().find(|object| object["id"] == "npc0");
            npc.unwrap()["props"]["layer"] = json!("quest");
        });
        if streams {
            split_into_regions(&dir.path().join("test.level"));
        }
        let mut land = Land::new(dir);
        assert_eq!(land.game(2).level_streaming().is_some(), streams);
        assert!(land.has(0, "npc0") && !land.has(2, "npc0"));
        assert_eq!(quest_is_on(&mut land), [true; 3]);
        for on in [false, true] {
            let store = land.game(2).scene_store.read();
            assert!(layers::set_on(&store.world, "quest", on));
            drop(store);
            land.until(|land| quest_is_on(land) == [on; 3]);
            land.until(|land| {
                (0..3).all(|zone| {
                    let store = land.game(zone).scene_store.read();
                    layers::is_ready(&store.world, "quest")
                })
            });
        }
    }
}

/// A level with the folder `camp`, which has `props`, in the north. In it are the
/// scenery `tent`, `npc0` beside it, and `npc1`, who stands in the west.
fn camp_project(props: serde_json::Value) -> Project {
    let dir = land_project(2);
    change_level(&dir, |level| {
        let mut camp = level["objects"][0].clone();
        camp["id"] = json!("camp");
        let mut tent = camp.clone();
        camp["props"] = props;
        tent["id"] = json!("tent");
        tent["props"] = json!({});
        level["components"]["tent"] = json!([vault(1, None)]);
        let objects = level["objects"].as_array_mut().unwrap();
        let is_npc = |object: &serde_json::Value| {
            let id = object["id"].as_str();
            id.is_some_and(|id| id.starts_with("npc"))
        };
        let mut inside = vec![tent];
        inside.extend(objects.iter().filter(|it| is_npc(it)).cloned());
        objects.retain(|object| !is_npc(object));
        objects.push(camp);
        // 50 m west of the edge, for the last one.
        for (mut object, x) in inside.into_iter().zip([2.0, 0.0, -80.0]) {
            object["parent"] = json!("camp");
            object["transform"]["position"] = json!([x, 0.0, 0.0]);
            objects.push(object);
        }
    });
    dir
}

/// The zones that have `id`.
pub(super) fn have(land: &mut Land, id: &str) -> [bool; 3] {
    [0, 1, 2].map(|zone| land.has(zone, id))
}

/// Assert that `id` stands at `at` in the world of `zone`, in metres.
#[track_caller]
pub(super) fn assert_stands(land: &mut Land, zone: usize, id: &str, at: [f64; 3]) {
    let store = land.game(zone).scene_store.read();
    let object = entity(&store.world, id);
    let place = hierarchy_transform::world_transform_of(&store.world, object).unwrap();
    let near = |axis: usize| (place.position[axis] - at[axis]).abs() < 0.001;
    assert!((0..3).all(near), "{id} is at {:?}", place.position);
}

/// Who goes to a zone in which their folder stands elsewhere comes to where
/// they stood in the world, and stays there.
#[test]
fn who_goes_out_of_a_folder_that_was_moved_keeps_their_place() {
    let mut land = Land::new(camp_project(json!({})));
    land.put(0, "camp", INSIDE[2].1);
    land.until(|land| have(land, "npc0") == [false, false, true]);
    // In the west's camp their place in the folder is in the north.
    for _ in 0..3 {
        land.rest();
        assert_eq!(have(&mut land, "npc0"), [false, false, true]);
    }
    assert_stands(&mut land, 2, "npc0", INSIDE[2].1);
    assert_stands(&mut land, 2, "camp", INSIDE[0].1);
    let store = land.game(2).scene_store.read();
    let npc = entity(&store.world, "npc0");
    assert_eq!(store.world.parent_of(npc), store.world.entity_for("camp"));
}

/// Who goes to a zone in which their folder was destroyed is under nothing
/// there, where they stood in the world.
#[test]
fn who_goes_where_their_folder_is_gone_keeps_their_place() {
    let mut land = Land::new(camp_project(json!({})));
    let mut store = land.game(2).scene_store.write();
    let camp = entity(&store.world, "camp");
    store.world.despawn_tree(camp);
    drop(store);
    land.rest();
    assert_eq!(have(&mut land, "camp"), [true, true, false]);
    assert_eq!(have(&mut land, "tent"), [true, true, false]);
    land.put(0, "npc0", [-80.0, 0.0, 0.0]);
    land.until(|land| have(land, "npc0") == [false, false, true]);
    land.rest();
    assert_eq!(have(&mut land, "npc0"), [false, false, true]);
    assert_stands(&mut land, 2, "npc0", [-50.0, 0.0, -30.0]);
    let store = land.game(2).scene_store.read();
    let npc = entity(&store.world, "npc0");
    assert_eq!(store.world.parent_of(npc), None);
}

/// Who goes to a zone in which their folder is flat has a place there, though
/// none in it gives the size they had.
#[test]
fn who_goes_into_a_flat_folder_is_somewhere() {
    let mut land = Land::new(camp_project(json!({})));
    let store = land.game(2).scene_store.read();
    let camp = entity(&store.world, "camp");
    let mut flat = store.world.get::<Transform>(camp).unwrap().load();
    flat.scale[1] = 0.0;
    hierarchy_transform::write_transforms(&store.world, &[(camp, flat)]);
    drop(store);
    land.put(0, "npc0", [-80.0, 0.0, 0.0]);
    land.until(|land| have(land, "npc0") == [false, false, true]);
    assert_stands(&mut land, 2, "npc0", [-50.0, 0.0, -30.0]);
}

/// A space without a component is no folder: one zone has it with all that is
/// in it, scenery too, and it goes to the next one whole.
#[test]
fn a_space_goes_with_all_that_is_in_it() {
    for prop in [
        json!({ "rigid_frame": true }),
        json!({ "content_space": 1 }),
    ] {
        let mut land = Land::new(camp_project(prop));
        for id in ["camp", "tent", "npc0", "npc1"] {
            assert_eq!(have(&mut land, id), [true, false, false], "{id}");
        }
        land.put(0, "camp", INSIDE[2].1);
        land.until(|land| land.has(2, "camp"));
        for id in ["camp", "tent", "npc0", "npc1"] {
            assert_eq!(have(&mut land, id), [false, false, true], "{id}");
        }
        assert_stands(&mut land, 2, "tent", [-28.0, 0.0, 0.0]);
    }
}

/// Who acts goes from zone to zone by themselves, in and out of a folder that
/// every zone has. The scenery beside them is in every zone all the time, also
/// when its layer was off as they went.
#[test]
fn who_goes_leaves_the_scenery_in_their_folder() {
    let mut land = Land::new(camp_project(json!({ "layer": "quest" })));
    assert_eq!(have(&mut land, "camp"), [true; 3]);
    assert_eq!(have(&mut land, "tent"), [true; 3]);
    assert_eq!(have(&mut land, "npc0"), [true, false, false]);
    assert_eq!(have(&mut land, "npc1"), [false, false, true]);

    let turn = |land: &mut Land, on: bool| {
        let store = land.game(1).scene_store.read();
        assert!(layers::set_on(&store.world, "quest", on));
        drop(store);
        land.until(|land| have(land, "tent") == [on; 3]);
    };
    turn(&mut land, false);
    assert_eq!(have(&mut land, "camp"), [true; 3], "for who may come");
    land.put(0, "npc0", [-80.0, 0.0, 0.0]);
    land.until(|land| have(land, "npc0") == [false, false, true]);
    assert_stands(&mut land, 2, "npc0", [-50.0, 0.0, -30.0]);
    let store = land.game(2).scene_store.read();
    let npc = entity(&store.world, "npc0");
    assert_eq!(store.world.parent_of(npc), store.world.entity_for("camp"));
    drop(store);
    turn(&mut land, true);

    keep(land.game(2));
    keep(land.game(0));
    for zone in [0, 2] {
        land.crash(zone);
        land.start(zone);
    }
    land.rest();
    assert_eq!(have(&mut land, "tent"), [true; 3]);
    assert_eq!(have(&mut land, "npc0"), [false, false, true]);
}

#[test]
fn a_thing_goes_on_in_the_next_zone() {
    let mut land = Land::new(land_project(2));
    let game = land.game(0);
    set_coins(game, "npc0", 77);
    set_variable(game, "npc0", HERO, "hits", Value::Int(12));
    put_under(game, "npc1", Some("npc0"));
    let mut store = game.scene_store.write();
    let npc = entity(&store.world, "npc0");
    pulsar_class::replication::set_identity(&mut store.world, 9, Some("ann".into()));
    pulsar_class::replication::set_owner(&mut store.world, npc, Some(9));
    drop(store);
    // She is another number there: it is hers by who she is.
    let mut store = land.game(2).scene_store.write();
    pulsar_class::replication::set_identity(&mut store.world, 7, Some("ann".into()));
    drop(store);
    // On the edge it stays.
    land.put(0, "npc0", [-3.0, 0.0, -30.0]);
    for _ in 0..80 {
        land.tick();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(land.has(0, "npc0"));
    land.put(0, "npc0", [-5.0, 1.0, -30.0]);
    let before = world_of(land.game(0));
    land.until(|land| land.has(2, "npc0"));
    assert!(!land.has(0, "npc0") && !land.has(0, "npc1"));
    land.tick();
    let game = land.game(2);
    let after = world_of(game);
    for id in ["npc0", "npc1"] {
        assert_eq!(after[id], before[id]);
    }
    assert_eq!(variable(game, "npc0", HERO, "hits"), Value::Int(12));
    let store = game.scene_store.read();
    let owner = pulsar_class::replication::owner_of(&store.world, entity(&store.world, "npc0"));
    assert_eq!(owner, Some(7));
    drop(store);

    // Both servers crash: it is where it went, once it is there for good.
    keep(land.game(2));
    land.crash(0);
    land.crash(2);
    land.start(0);
    land.start(2);
    for _ in 0..20 {
        land.tick();
    }
    assert!(!land.has(0, "npc0") && land.has(2, "npc0"));
    assert_eq!(world_of(land.game(2))["npc0"], before["npc0"]);
    // And back again.
    land.put(2, "npc0", INSIDE[0].1);
    land.until(|land| land.has(0, "npc0"));
    assert_eq!(
        vaults(&land.game(0).scene_store.read().world, "npc0")[0]
            .1
            .coins,
        77
    );
}

/// What was written while a server was away is there before anyone comes to it.
#[test]
fn who_comes_to_a_server_that_was_away_finds_its_logs_as_elsewhere() {
    let mut land = Land::new(with_a_diary(land_project(2)));
    land.rest();
    keep(land.game(1));
    land.crash(1);
    write(land.game(0), WALL, 5, 0..500);
    land.put(0, "npc0", INSIDE[1].1);
    for _ in 0..100 {
        land.tick();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!land.has(0, "npc0"), "it is on its way");
    land.start(1);
    assert!(lines(land.game(1), WALL).is_empty());
    let give_up = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        land.tick();
        let known = lines(land.game(1), WALL).len();
        if land.has(1, "npc0") {
            assert_eq!(known, 500);
            break;
        }
        assert!(std::time::Instant::now() < give_up, "it never came");
    }
    // It counts as arrived only now, and is there once.
    keep(land.game(1));
    land.until(|land| {
        keep(land.game(0));
        land.game(0).parcels_waiting() == 0
    });
    assert!(!land.has(0, "npc0") && land.has(1, "npc0"));
}

#[test]
fn a_player_goes_on_in_the_next_zone_with_what_is_theirs() {
    let mut land = Land::new(land_project(1));
    land.put(0, "crate", INSIDE[1].1);
    land.until(|land| land.has(1, "crate"));
    land.join(&[(1, "ann")]);
    let ann = play_as(land.game(1), 1);
    let roles = roles_of(land.game(1), 1);
    // Every server knows her, and the one she comes to takes her in.
    land.put(1, &roles[0], INSIDE[0].1);
    let moved = |land: &mut Land| land.has(0, &roles[0]);
    land.until(moved);
    land.rest();
    assert!(ann.keys().all(|id| !land.has(1, id)));
    let now = |land: &mut Land| {
        let mut now = ann.clone();
        let there = theirs(land.game(0), 1);
        now.insert(roles[0].clone(), there[&roles[0]].clone());
        now
    };
    let ann = now(&mut land);
    assert_has(land.game(0), 1, &ann, &roles);

    // Lost before the north wrote anything: she is on her way again.
    land.crash(0);
    land.start(0);
    let sent = |k: &String| k.contains("/parcel/");
    assert!(land.shelves[1].books().values.keys().any(sent));
    land.join(&[(1, "ann")]);
    land.until(moved);
    land.rest();
    assert_has(land.game(0), 1, &ann, &roles);
    keep(land.game(0));
    land.until(|land| {
        keep(land.game(1));
        land.game(1).parcels_waiting() == 0
    });

    // She joins again: where she began does not take her for a new one, not
    // even after it ended.
    land.crash(1);
    land.start(1);
    land.join(&[]);
    land.join(&[(2, "ann")]);
    assert_eq!(land.plays_in(2), [0]);
    assert_has(land.game(0), 2, &ann, &roles);
}

#[test]
fn a_store_and_a_zone_belong_together() {
    let dir = land_project(1);
    let map = Arc::new(ZoneMap::read(MAP).unwrap());
    let shelf = Shelf::default();
    let join = |name: &str| {
        let mut game = new_game(dir.path());
        let store = Box::new(shelf.clone());
        let known = game
            .keep_world_in(store, Duration::from_secs(3600))
            .unwrap();
        let me = map.named(name).unwrap();
        let joined = game.join_zones(Arc::clone(&map), me, Hub::default().line(me));
        (game, known, joined)
    };
    let (mut game, _, joined) = join("west");
    joined.unwrap();
    begin(&mut game, None);
    keep(&mut game);
    drop(game);
    let refused = join("north").2.unwrap_err();
    assert!(matches!(refused, ZoneError::OtherZone { .. }), "{refused}");
    assert_eq!(join("west").2, Ok(()));

    let mut alone = new_game(dir.path());
    let me = map.named("west").unwrap();
    let joined = alone.join_zones(Arc::clone(&map), me, Hub::default().line(me));
    assert_eq!(joined, Err(ZoneError::NoStore));
    let whole = Shelf::default();
    let mut game = super::keep::serve(dir.path(), &whole);
    keep(&mut game);
    drop(game);
    let mut divided = new_game(dir.path());
    divided
        .keep_world_in(Box::new(whole), Duration::from_secs(3600))
        .unwrap();
    let joined = divided.join_zones(Arc::clone(&map), me, Hub::default().line(me));
    assert_eq!(joined, Err(ZoneError::Undivided));
}

/// Everything there is, over all servers, with its coins.
pub(super) fn count(land: &mut Land) -> BTreeMap<String, Vec<i32>> {
    let mut found: BTreeMap<String, Vec<i32>> = BTreeMap::new();
    for server in land.servers.iter().flatten() {
        let store = server.game.scene_store.read();
        for (_, id) in store.world.query::<&StableId>() {
            if id.0.starts_with("npc") && !id.0.contains('#') {
                let coins = vaults(&store.world, &id.0)[0].1.coins;
                found.entry(id.0.clone()).or_default().push(coins);
            }
        }
    }
    found
}

/// Things trade and go from zone to zone while servers crash.
/// `PULSAR_ZONE_MOVES`: how many moves (1000000 for the whole check), and
/// `PULSAR_ZONE_SEED` for others than the usual ones.
#[test]
fn whichever_server_crashes_nothing_is_lost_or_doubled() {
    let number = |name: &str| std::env::var(name).ok()?.parse::<u64>().ok();
    let things = number("PULSAR_ZONE_THINGS").unwrap_or(60) as usize;
    let moves = number("PULSAR_ZONE_MOVES").unwrap_or(1000);
    let mut random = Random(number("PULSAR_ZONE_SEED").unwrap_or(0x5EED_0F20_11E5));
    let mut land = Land::new(land_project(things));
    // Where each was last seen: one that is elsewhere now arrived there.
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let (mut moved, mut crashes, mut settled) = (0, 0, 0);
    while moved < moves {
        for zone in 0..3 {
            if land.servers[zone].is_none() {
                if random.below(3) == 0 {
                    land.start(zone);
                }
                continue;
            }
            // Those that are there and stay go elsewhere.
            let game = land.game(zone);
            let mut store = game.scene_store.write();
            let here = store.world.query::<&StableId>().map(|(_, id)| id.0.clone());
            let here = here.filter(|id| id.starts_with("npc") && !id.contains('#'));
            let mut here: Vec<String> = here.collect();
            here.sort();
            for id in &here {
                let before = seen.insert(id.clone(), zone);
                moved += u64::from(before.is_some_and(|before| before != zone));
            }
            if here.len() > 1 {
                // It is in the same cut for both, or in none.
                let coins = random.below(9) as i32;
                let [from, to] = [0, 1].map(|n| {
                    let half = here.len() / 2;
                    &here[n * half + random.below(half as u64) as usize]
                });
                for (id, coins) in [(from, -coins), (to, coins)] {
                    let instance = vaults(&store.world, id)[0].0;
                    let mut vault = store.world.get_mut::<VaultComponent>(instance).unwrap();
                    vault.coins += coins;
                }
            }
            for id in here {
                if random.below(8) == 0 {
                    let to = (zone + 1 + random.below(2) as usize) % 3;
                    move_to(&store.world, &id, INSIDE[to].1);
                }
            }
            drop(store);
            if random.below(400) == 0 {
                game.save_game("now");
            }
            if random.below(300) == 0 {
                land.crash(zone);
                crashes += 1;
            }
        }
        land.tick();
        if moved / 500 > settled {
            settled = moved / 500;
            check(&mut land, things);
        }
    }
    check(&mut land, things);
    println!("{things} things, {moved} moves, {crashes} crashes");
}

/// A crowd at the border of two zones, most of it on one side, with things
/// stepping over and back again and again: each stays one thing in one zone.
#[test]
fn a_crowd_across_a_border_loses_and_doubles_nothing() {
    const THINGS: usize = 30;
    let mut random = Random(0x0B0D_E12A);
    let mut land = Land::new(land_project(THINGS));
    // West of x = 0 is one zone and north of z = 0 east of it another. Four
    // of five are drawn to the west side.
    let spot = |random: &mut Random| {
        let deep = 1.0 + random.below(12) as f64;
        let x = if random.below(5) == 0 { deep } else { -deep };
        [x, 0.0, -30.0 - random.below(8) as f64]
    };
    for _ in 0..60 {
        for zone in 0..3 {
            let store = land.game(zone).scene_store.read();
            let all = store.world.query::<&StableId>();
            let here: Vec<String> = all
                .filter(|(object, _)| store.world.get::<Copied>(*object).is_none())
                .map(|(_, id)| id.0.clone())
                .filter(|id| id.starts_with("npc") && !id.contains('#'))
                .collect();
            for id in here {
                if random.below(6) == 0 {
                    move_to(&store.world, &id, spot(&mut random));
                }
            }
        }
        for _ in 0..4 {
            land.tick();
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    check(&mut land, THINGS);
    let at = |land: &mut Land, zone: usize| {
        let ids = (0..THINGS).map(|n| format!("npc{n}"));
        ids.filter(|id| land.has(zone, id)).count()
    };
    let (north, west) = (at(&mut land, 0), at(&mut land, 2));
    assert!(west > north, "{west} in the west, {north} in the north");
}

/// Let everything arrive: each thing is there once, and so is every coin.
#[track_caller]
fn check(land: &mut Land, things: usize) {
    for zone in 0..3 {
        if land.servers[zone].is_none() {
            land.start(zone);
        }
    }
    let coins: i32 = (0..things as i32).sum();
    let give_up = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        for zone in 0..3 {
            keep(land.game(zone));
        }
        let waiting: usize = (0..3).map(|zone| land.game(zone).parcels_waiting()).sum();
        let found = count(land);
        if waiting == 0 && found.len() == things && found.values().all(|all| all.len() == 1) {
            assert_eq!(found.values().flatten().sum::<i32>(), coins, "{found:?}");
            return;
        }
        assert!(
            std::time::Instant::now() < give_up && found.values().all(|all| all.len() == 1),
            "{waiting} on their way, {found:?}"
        );
        land.tick();
    }
}

/// A stand-in for what one server decides and still comes and goes with its
/// layer.
#[engine_class(category = "Test", default, clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct RoamerComponent {
    #[property]
    pub pace: f32,
}

#[register_world_component]
impl RoamerComponent {}

pulsar_plugins::inventory::submit! {
    StreamingClassRegistration {
        origin: "engine:save_test",
        class_name: "RoamerComponent",
        reach: |_| Some(1.0),
        in_metres: false,
        reach_assets: None,
        scenery: false,
        as_loaded: None,
    }
}

pulsar_plugins::inventory::submit! {
    OneServerClassRegistration {
        origin: "engine:save_test",
        class_name: "RoamerComponent",
    }
}

const WEST: [f64; 3] = INSIDE[2].1;

/// A level with the layer `quest`, whose objects are in cells and all in the
/// north: `goes`, `stays`, `ends` and `lost`, which one zone has each, and `lamp`,
/// which is scenery. If it `streams`, its cells also come and go by distance, and
/// it is split into regions.
fn quest_land(streams: bool) -> Land {
    let dir = land_project(0);
    let path = dir.path().join("test.level");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut level: serde_json::Value = serde_json::from_str(&text).unwrap();
    for id in ["goes", "stays", "ends", "lost", "lamp"] {
        let mut object = level["objects"][0].clone();
        object["id"] = json!(id);
        object["props"]["layer"] = json!("quest");
        level["objects"].as_array_mut().unwrap().push(object);
        let mut records = vec![vault(1, None)];
        if id != "lamp" {
            let data = json!({ "pace": 1.0 });
            records.push(json!({ "class_name": "RoamerComponent", "enabled": true, "data": data }));
        }
        level["components"][id] = json!(records);
    }
    // An older one never streams.
    level["version"] = json!("2.3");
    level["world_settings"]["level_streaming"] = json!(streams);
    level["world_settings"]["streaming_cell_size"] = json!(10.0);
    level["world_settings"]["streaming_load_range"] = json!(100.0);
    std::fs::write(&path, level.to_string()).unwrap();
    if streams {
        split_into_regions(&path);
    }

    let mut land = Land::new(dir);
    for id in ["goes", "stays", "ends", "lost"] {
        assert_eq!(land.with(id), [0], "{id}");
        let game = land.game(0);
        assert!(game.level_streaming().unwrap().is_of_level(id), "{id}");
    }
    assert_eq!(land.with("lamp"), [0, 1, 2]);
    land
}

impl Land {
    /// The zones that have `id`.
    fn with(&mut self, id: &str) -> Vec<usize> {
        (0..3).filter(|zone| self.has(*zone, id)).collect()
    }

    fn coins(&mut self, zone: usize, id: &str) -> i32 {
        vaults(&self.game(zone).scene_store.read().world, id)[0]
            .1
            .coins
    }

    /// Play in `zone` destroys `id`.
    fn end(&mut self, zone: usize, id: &str) {
        let game = self.game(zone);
        let mut store = game.scene_store.write();
        let object = entity(&store.world, id);
        store.world.despawn_tree(object);
        drop(store);
        game.note_ended(vec![id.to_owned()]);
        game.tick_once();
    }

    /// Unload `quest` in `zone` and turn it on again. Returns how often it was
    /// unloaded.
    fn unload(&mut self, zone: usize) -> u32 {
        let store = self.game(zone).scene_store.read();
        assert!(layers::unload(&store.world, "quest"));
        assert!(layers::set_on(&store.world, "quest", true));
        layers::set_by_play(&store.world)["quest"].unloads
    }

    /// Every zone unloaded `quest` as often as `times` and has it again.
    fn has_quest_again(&mut self, times: u32) -> bool {
        (0..3).all(|zone| {
            let world = &self.game(zone).scene_store.read().world;
            let set = layers::set_by_play(world);
            set.get("quest").map_or(0, |quest| quest.unloads) == times
                && layers::is_on(world, "quest")
                && layers::is_ready(world, "quest")
        })
    }

    /// The server of `zone` ends without a word, and another goes on.
    fn restart(&mut self, zone: usize) {
        self.crash(zone);
        self.start(zone);
    }
}

/// A thing walks into the next zone when its layer is on its way out already,
/// and its server may crash right after that.
#[test]
fn what_goes_to_another_zone_as_its_layer_is_unloaded_is_there_once() {
    for (streams, crashes) in [(true, false), (true, true), (false, false), (false, true)] {
        let mut land = quest_land(streams);
        set_coins(land.game(0), "goes", 77);
        set_coins(land.game(0), "stays", 50);
        land.tick();
        // The next cut may be made in the tick it is asked for.
        std::thread::sleep(Duration::from_millis(150));
        // Then a layer takes more than one tick to go.
        land.game(0).set_blocking_level_loads(false);
        let times = land.unload(0);
        land.game(0).tick_once();
        let streaming = land.game(0).level_streaming().unwrap();
        assert!(streaming.is_to_be_forgotten("goes"), "it is on its way out");
        assert!(land.has(0, "goes"));
        land.put(0, "goes", WEST);
        keep(land.game(0));
        if crashes {
            land.restart(0);
        } else {
            land.until(|land| land.has_quest_again(times));
        }
        land.until(|land| land.has(2, "goes"));
        land.rest();
        assert_eq!(land.with("goes"), [2], "{streams} {crashes}");
        assert_eq!(land.coins(2, "goes"), 77);
        assert_eq!(land.with("stays"), [0]);
        assert_eq!(land.coins(0, "stays"), 1, "it is forgotten");

        // The next time too, also for a server that has it from its store.
        keep(land.game(2));
        keep(land.game(0));
        land.restart(0);
        land.rest();
        let times = land.unload(0);
        land.until(|land| land.has_quest_again(times));
        assert_eq!(land.with("goes"), [2], "{streams} {crashes}");
        assert_eq!(land.with("lamp"), [0, 1, 2]);
    }
}

/// A thing that was in another zone and came back is not the layer's any more.
#[test]
fn what_came_back_from_another_zone_is_there_once() {
    for streams in [true, false] {
        let mut land = quest_land(streams);
        set_coins(land.game(0), "goes", 77);
        land.put(0, "goes", WEST);
        land.until(|land| land.with("goes") == [2]);
        let times = land.unload(0);
        land.until(|land| land.has_quest_again(times));
        land.put(2, "goes", INSIDE[0].1);
        land.until(|land| land.with("goes") == [0]);
        let times = land.unload(0);
        land.until(|land| land.has_quest_again(times));
        assert_eq!(land.with("goes"), [0]);
        assert_eq!(land.coins(0, "goes"), 77);
        assert_eq!(land.with("stays"), [0], "the rest of its cell is there");
    }
}

/// A server that begins again does not take an unload that it did before for a
/// new one: what play changed in the layer since is still there.
#[test]
fn a_zone_that_begins_again_keeps_what_changed_since_an_unload() {
    for streams in [true, false] {
        let mut land = quest_land(streams);
        let times = land.unload(0);
        land.until(|land| land.has_quest_again(times));
        set_coins(land.game(0), "stays", 50);
        land.tick();
        keep(land.game(0));
        land.restart(0);
        land.rest();
        assert!(land.has_quest_again(times), "{streams}");
        assert_eq!(land.with("stays"), [0]);
        assert_eq!(land.coins(0, "stays"), 50, "{streams}");
    }
}

/// While the server of the first zone is away the layers stay as they are, also
/// on a server that asked for something and begins again. Then what it asked for
/// last is done.
#[test]
fn a_layer_waits_for_the_server_of_the_first_zone() {
    let mut land = quest_land(true);
    let is_waiting = |land: &mut Land, zone: usize| {
        let store = land.game(zone).scene_store.read();
        layers::is_waiting(&store.world, "quest")
    };
    set_coins(land.game(0), "stays", 50);
    land.tick();
    keep(land.game(0));
    land.crash(0);
    {
        let store = land.game(2).scene_store.read();
        assert!(layers::unload(&store.world, "quest"));
        assert!(layers::set_on(&store.world, "quest", true));
        assert!(layers::set_on(&store.world, "quest", false));
    }
    land.rest();
    assert!(land.has(1, "lamp") && land.has(2, "lamp"));
    assert!(is_waiting(&mut land, 2) && !is_waiting(&mut land, 1));
    keep(land.game(2));
    land.restart(2);
    land.rest();
    assert!(land.has(2, "lamp") && is_waiting(&mut land, 2));

    land.start(0);
    land.until(|land| land.with("lamp").is_empty() && !is_waiting(land, 2));
    assert_eq!(quest_is_on(&mut land), [false; 3]);
    let store = land.game(2).scene_store.read();
    assert!(layers::set_on(&store.world, "quest", true));
    drop(store);
    land.until(|land| land.with("stays") == [0]);
    assert_eq!(land.coins(0, "stays"), 1, "it was unloaded too");
}

/// An unloaded layer brings back what ended in the zone it began in, and nothing
/// that is in another one or ended there: from memory, and from the store.
#[test]
fn an_unloaded_layer_brings_back_what_ended_here() {
    for (streams, again) in [(true, false), (true, true), (false, false), (false, true)] {
        let mut land = quest_land(streams);
        for id in ["goes", "lost"] {
            land.put(0, id, WEST);
            land.until(|land| land.with(id) == [2]);
        }
        land.end(0, "ends");
        land.end(2, "lost");
        keep(land.game(2));
        keep(land.game(0));
        if again {
            land.restart(2);
            land.restart(0);
            land.rest();
        }
        assert_eq!(land.with("ends"), [0; 0]);
        assert_eq!(land.game(0).ended_before(), ["ends"]);
        assert_eq!(land.game(2).ended_before(), ["lost"]);

        let times = land.unload(0);
        land.until(|land| land.has_quest_again(times));
        for (id, zones) in [("ends", vec![0]), ("goes", vec![2]), ("lost", vec![])] {
            assert_eq!(land.with(id), zones, "{id} {streams} {again}");
        }

        // The store has forgotten that it ended.
        keep(land.game(0));
        land.restart(0);
        land.rest();
        assert_eq!(land.with("ends"), [0]);
        assert_eq!(land.with("goes"), [2]);
        land.put(0, "ends", WEST);
        land.until(|land| land.with("ends") == [2]);
        assert_eq!(land.game(0).ended_before(), [""; 0]);
    }
}

impl Land {
    /// The server of `zone` ends, its store is lost, and another begins.
    fn lose_store(&mut self, zone: usize) {
        self.crash(zone);
        self.shelves[zone] = Shelf::default();
        self.start(zone);
    }

    /// A player who joined and went from the south, where all begin, through
    /// `zones`. Every store has it.
    fn with_traveller(dir: Project, zones: &[usize]) -> Self {
        let mut land = Self::new(dir);
        land.join(&[(1, "ann")]);
        let mut from = 1;
        for &to in zones {
            let character = roles_of(land.game(from), 1)[0].clone();
            land.put(from, &character, INSIDE[to].1);
            land.until(|land| land.plays_in(1) == [to]);
            land.settle();
            from = to;
        }
        land
    }

    /// Nothing is on its way any more, in any store.
    fn settle(&mut self) {
        self.until(|land| {
            (0..3).for_each(|zone| keep(land.game(zone)));
            (0..3).all(|zone| land.game(zone).parcels_waiting() == 0)
        });
        (0..3).for_each(|zone| keep(self.game(zone)));
    }
}

/// A player whose zone lost its store begins anew where all begin, while
/// they are connected as well as when they join again.
#[test]
fn a_player_whose_zone_lost_its_store_plays_again() {
    for joins_again in [false, true] {
        let mut land = Land::with_traveller(land_project(1), &[0]);
        if joins_again {
            land.join(&[]);
        }
        land.lose_store(0);
        land.rest();
        land.join(&[(1, "ann")]);
        land.until(|land| land.plays_in(1) == [1]);
        land.rest();
        assert_eq!(land.plays_in(1), [1]);
        // And is one like any other: they go on, and are known there.
        let character = roles_of(land.game(1), 1)[0].clone();
        land.put(1, &character, INSIDE[0].1);
        land.until(|land| land.plays_in(1) == [0]);
        land.settle();
        land.join(&[]);
        land.join(&[(2, "ann")]);
        assert_eq!(land.plays_in(2), [0]);
    }
}

/// A player who had gone on from the zone that lost its store stays where they
/// are, connected or not, and also when that server is away as they come.
#[test]
fn a_player_who_went_on_before_is_not_there_twice() {
    let mut land = Land::with_traveller(land_project(1), &[0, 2]);
    land.lose_store(0);
    land.rest();
    assert_eq!(land.plays_in(1), [2]);
    land.join(&[]);
    land.join(&[(2, "ann")]);
    assert_eq!(land.plays_in(2), [2]);
    land.join(&[]);
    land.settle();

    land.lose_store(0);
    land.crash(2);
    for zone in 0..2 {
        seat(land.game(zone), &[(3, "ann")]);
    }
    land.rest();
    for zone in 0..2 {
        let game = land.game(zone);
        let driver = game.scripts.as_ref().unwrap().lock().unwrap();
        assert!(driver.character_of(3).is_none(), "zone {zone} did not wait");
    }
    land.start(2);
    land.join(&[(3, "ann")]);
    assert_eq!(land.plays_in(3), [2]);
}

/// A zone that is only away, or comes back with its store, has its players.
#[test]
fn a_player_whose_zone_comes_back_is_not_there_twice() {
    let mut land = Land::with_traveller(land_project(1), &[0]);
    // Another one that lost its store makes the south ask.
    land.crash(0);
    land.crash(2);
    land.shelves[2] = Shelf::default();
    land.start(2);
    for zone in [1, 2] {
        seat(land.game(zone), &[(1, "ann")]);
    }
    land.rest();
    let game = land.game(1);
    let driver = game.scripts.as_ref().unwrap().lock().unwrap();
    assert!(driver.character_of(1).is_none());
    drop(driver);
    land.start(0);
    land.join(&[(1, "ann")]);
    assert_eq!(land.plays_in(1), [0]);
}

/// The south hears of the loss only when it begins itself, and stores of older
/// games do not say when a player went.
#[test]
fn a_zone_that_was_away_learns_that_another_lost_its_store() {
    for is_older in [false, true] {
        let mut land = Land::with_traveller(land_project(1), &[0]);
        land.join(&[]);
        land.settle();
        land.crash(1);
        land.lose_store(0);
        if is_older {
            let mut books = land.shelves[1].books();
            let went = books.values.iter_mut();
            let went = went.filter(|(key, _)| key.starts_with("zone/went/"));
            went.for_each(|(_, value)| value.clear());
        }
        land.start(1);
        land.join(&[(1, "ann")]);
        assert_eq!(land.plays_in(1), [1]);
    }
}

/// The south, where all begin, loses its own store: it knows nobody any more. A
/// player who is in another zone is not taken for a new one, and one who was
/// lost with it begins anew.
#[test]
fn the_start_that_lost_its_store_takes_nobody_twice() {
    for joins_again in [false, true] {
        let mut land = Land::with_traveller(land_project(1), &[0]);
        if joins_again {
            land.join(&[]);
            land.settle();
        }
        land.lose_store(1);
        land.join(&[(1, "ann"), (2, "bob")]);
        assert_eq!(land.plays_in(1), [0]);
        assert_eq!(land.plays_in(2), [1]);
    }
}

/// While the zone that has a player is away, the south that lost its store does
/// not take them in, not even after it began once more.
#[test]
fn the_start_that_lost_its_store_waits_for_every_zone() {
    let mut land = Land::with_traveller(land_project(1), &[0]);
    land.crash(0);
    land.lose_store(1);
    for begins_again in [false, true] {
        if begins_again {
            keep(land.game(1));
            land.crash(1);
            land.start(1);
        }
        for zone in [1, 2] {
            seat(land.game(zone), &[(1, "ann")]);
        }
        land.rest();
        let game = land.game(1);
        let driver = game.scripts.as_ref().unwrap().lock().unwrap();
        assert!(driver.character_of(1).is_none(), "{begins_again}");
    }
    land.start(0);
    land.join(&[(1, "ann")]);
    assert_eq!(land.plays_in(1), [0]);
}
