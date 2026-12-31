//! One world on several servers as its players see it: over real connections,
//! through a gateway.

use std::time::{Duration, Instant};

use engine_backend::scene::lock::SceneLockExt as _;
use pulsar_class::replication::Copied;
use pulsar_scene_model::piloted::{Ask, Held, Piloted, Stand, Step, STEP_SECONDS};
use pulsar_scene_model::talk::{self, Speaker};
use pulsar_scenedb::SharedCell;

use super::keep::Shelf;
use super::zones::land_project;
use super::*;
use crate::net::Gateway;
use crate::zones::ZoneMap;

pub(super) const NORTH: usize = 0;
pub(super) const SOUTH: usize = 1;
pub(super) const WEST: usize = 2;
pub(super) const NAMES: [&str; 3] = ["north", "south", "west"];

/// In the south, further out than the cells of a gateway go.
const FAR: f64 = 2e11;
/// How far one step of [`walk`] goes, and where that ends: near the start.
const STRIDE: f64 = 2e9;
const BACK: f64 = 20.0;

pub(super) struct World {
    dir: Project,
    map: Arc<ZoneMap>,
    shelves: [Shelf; 3],
    pub zones: [Option<TickLoop>; 3],
    gateway: Gateway,
    /// Another one, of the same world.
    second: Option<Gateway>,
    pub players: Vec<TickLoop>,
    /// Told of each zone's server after its tick.
    pub ticked: Option<Box<dyn Fn(usize, &TickLoop)>>,
}

/// `west` has what is below x = 0; `north` and `south` the rest, below and
/// above z = 0. Who is new begins at 0, in the south.
fn map() -> ZoneMap {
    ZoneMap::read(&map_text()).unwrap()
}

pub(super) fn map_text() -> String {
    // Nobody else takes them in the moment until they are used.
    let free = |_| std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let held: [_; 3] = std::array::from_fn(free);
    let [north, south, west] = held.map(|held| held.local_addr().unwrap().to_string());
    let map = json!({
        "zones": { "north": north, "south": south, "west": west },
        "ground": { "x": 0, "below": "west",
                    "above": { "z": 0, "below": "north", "above": "south" } },
    });
    map.to_string()
}

fn open_gateway(number: u8, map: &ZoneMap) -> Gateway {
    let local = ([127, 0, 0, 1], 0).into();
    Gateway::open(number, map, "secret", local, None, None, Default::default()).unwrap()
}

impl World {
    fn new() -> Self {
        Self::of(land_project(1))
    }

    pub fn of(dir: Project) -> Self {
        Self::on(dir, map())
    }

    pub fn on(dir: Project, map: ZoneMap) -> Self {
        pulsar_settings::register_all_settings(engine_state::settings::global_config());
        let map = Arc::new(map);
        let gateway = open_gateway(1, &map);
        let mut world = Self {
            dir,
            map,
            shelves: Default::default(),
            zones: Default::default(),
            gateway,
            second: None,
            players: Vec::new(),
            ticked: None,
        };
        (0..3).for_each(|zone| world.start(zone));
        world.until("the gateway finds the zones", |world| {
            world.gateway.status().zones == 3
        });
        world
    }

    pub fn start(&mut self, zone: usize) {
        let mut game = new_game(self.dir.path());
        install_log(&mut game.scripts.as_ref().unwrap().lock().unwrap());
        let store = Box::new(self.shelves[zone].clone());
        let known = game
            .keep_world_in(store, Duration::from_millis(200))
            .unwrap();
        let me = self.map.named(NAMES[zone]).unwrap();
        game.serve_zone(Arc::clone(&self.map), me, "secret", None)
            .unwrap();
        if known {
            assert!(game.request_kept_world());
        } else {
            game.request_level("test.level");
        }
        game.process_level_requests().unwrap();
        self.zones[zone] = Some(game);
    }

    /// Tick until `done`.
    #[track_caller]
    pub fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let give_up = Instant::now() + Duration::from_secs(20);
        while !done(self) {
            assert!(Instant::now() < give_up, "timed out: {what}");
            self.tick();
        }
    }

    pub fn tick(&mut self) {
        let games = self.zones.iter_mut().flatten().chain(&mut self.players);
        for game in games {
            game.tick_once();
        }
        if let Some(ticked) = &self.ticked {
            let zones = self.zones.iter().enumerate();
            zones.for_each(|(zone, game)| {
                if let Some(game) = game {
                    ticked(zone, game);
                }
            });
        }
        for gateway in [Some(&mut self.gateway), self.second.as_mut()] {
            assert!(gateway.is_none_or(Gateway::step));
        }
        std::thread::sleep(Duration::from_millis(2));
    }

    pub fn rest(&mut self) {
        let until = Instant::now() + Duration::from_millis(400);
        self.until("a moment", |_| Instant::now() > until);
    }

    /// Another player; returns their character's id.
    pub fn join(&mut self) -> String {
        self.join_at(self.gateway.address())
    }

    fn join_at(&mut self, gateway: std::net::SocketAddr) -> String {
        let mut game = new_game(self.dir.path());
        install_log(&mut game.scripts.as_ref().unwrap().lock().unwrap());
        game.connect(&gateway.to_string(), None).unwrap();
        self.players.push(game);
        self.until("a player gets a character", |world| {
            pawn(world.players.last().unwrap()).is_some()
        });
        pawn(self.players.last().unwrap()).unwrap()
    }

    pub fn zone(&self, zone: usize) -> &TickLoop {
        self.zones[zone].as_ref().unwrap()
    }

    /// The zones that have `id`.
    pub fn has(&self, id: &str) -> Vec<usize> {
        let zones = 0..3usize;
        zones
            .filter(|zone| self.zones[*zone].as_ref().is_some_and(|z| has(z, id)))
            .collect()
    }

    pub fn put(&self, zone: usize, id: &str, place: [f64; 3]) {
        move_to(&self.zone(zone).scene_store.read().world, id, place);
    }
}

/// The id of what the player of `game` controls.
pub(super) fn pawn(game: &TickLoop) -> Option<String> {
    let pawn = game.scripts.as_ref()?.lock().ok()?.possessed_pawn()?;
    let store = game.scene_store.read();
    Some(store.world.stable_id_of(pawn)?.to_owned())
}

/// Whether `game` has `id` itself, and no copy of it.
fn has(game: &TickLoop, id: &str) -> bool {
    let store = game.scene_store.read();
    let object = store.world.entity_for(id);
    object.is_some_and(|it| store.world.get::<Copied>(it).is_none())
}

pub(super) fn x(game: &TickLoop, id: &str) -> Option<f64> {
    let store = game.scene_store.read();
    let transform = store.world.get::<Transform>(store.world.entity_for(id)?)?;
    Some(SharedCell::load(transform).position[0])
}

/// Whether every player sees `id` at `at`.
fn all_see(world: &World, id: &str, at: f64) -> bool {
    let sees = |game: &TickLoop| x(game, id).is_some_and(|x| (x - at).abs() < 0.01);
    world.players.iter().all(sees)
}

pub(super) fn which(game: &TickLoop, id: &str) -> Option<pulsar_scenedb::Entity> {
    game.scene_store.read().world.entity_for(id)
}

/// Have `id` stand at `at` in `zone`, and be heard as `speaker` says.
fn speak(world: &World, zone: usize, id: &str, at: [f64; 3], speaker: Speaker) {
    world.put(zone, id, at);
    let mut store = world.zone(zone).scene_store.write_traced();
    let character = store.world.entity_for(id).unwrap();
    store.world.insert(character, speaker);
}

/// What `to` hears of `from`, who says something until they do, or for a
/// moment.
fn hear(world: &mut World, from: usize, to: usize, packet: u8) -> Option<talk::Heard> {
    let until = Instant::now() + Duration::from_secs(1);
    while Instant::now() < until {
        let mut store = world.players[from].scene_store.write_traced();
        talk::say(&mut store.world, vec![packet]);
        drop(store);
        // As often as a microphone does.
        std::thread::sleep(Duration::from_millis(10));
        world.tick();
        let mut store = world.players[to].scene_store.write_traced();
        let heard = talk::take_heard(&mut store.world);
        let heard = heard.into_iter().find(|heard| heard.packet == [packet]);
        if heard.is_some() {
            return heard;
        }
    }
    None
}

/// Ann goes to `far`, where no player can be told that she is, and Bob stays.
fn go_out_of_reach(world: &mut World, [ann, bob]: [&str; 2], far: f64) {
    let sees = |world: &World, player: usize, id| which(&world.players[player], id).is_some();
    world.until("they see each other", |world| {
        sees(world, 0, bob) && sees(world, 1, ann)
    });
    world.put(SOUTH, ann, [far, 0.0, 60.0]);
    // Her machine hears of both in one message.
    world.until("they do not any more", |world| {
        !sees(world, 0, bob) && !sees(world, 1, ann)
    });
    world.rest();
}

/// The first player asks `id` to go west, or to stand, for one step, and the
/// character does so on their machine and on the server in the south: what a
/// character's script and the physics do in a game.
fn walk(world: &World, id: &str, west: f32) {
    let ask = Ask::new([-west, 0.0, 0.0], 0.0, 0.0, Held::default());
    for game in [&world.players[0], world.zone(SOUTH)] {
        let mut store = game.scene_store.write_traced();
        let character = entity(&store.world, id);
        let transform = store.world.get::<Transform>(character).unwrap().load();
        let mut at = transform.position;
        {
            let piloted = store.world.get_mut::<Piloted>(character);
            let mut piloted = piloted.expect("their player controls them");
            for (number, ask) in piloted.next_asks(STEP_SECONDS, ask) {
                let [x, _, z] = ask.direction();
                piloted.step(Step {
                    number,
                    direction: [x, z],
                    ..Step::default()
                });
            }
            let orders = piloted.take_orders();
            at = orders.back_to.map_or(at, |stand| stand.position);
            let mut stood = Vec::new();
            for step in &orders.steps {
                at[0] = (at[0] + f64::from(step.direction[0]) * STRIDE).max(BACK);
                let stand = Stand {
                    position: at,
                    ..Stand::default()
                };
                stood.push((step.number, stand));
            }
            piloted.finish(orders.branch, stood);
        }
        move_to(&store.world, id, at);
    }
    // A player sends no more asks than there are steps.
    std::thread::sleep(Duration::from_secs_f32(STEP_SECONDS));
}

#[test]
fn a_character_out_of_reach_stays_on_the_machine_of_its_player() {
    let mut world = World::new();
    let (ann, bob) = (world.join(), world.join());
    let before = which(&world.players[0], &ann);
    assert!(before.is_some());
    // Beyond the cells of the gateway, and beyond what the zone tells it.
    for far in [FAR, 1e13] {
        go_out_of_reach(&mut world, [&ann, &bob], far);
        assert_eq!(which(&world.players[0], &ann), before);
        assert_eq!(pawn(&world.players[0]).as_ref(), Some(&ann));
        world.put(SOUTH, &ann, [30.0, 0.0, 60.0]);
        world.until("she is back", |world| all_see(world, &ann, 30.0));
        assert_eq!(which(&world.players[0], &ann), before);
        assert_eq!(pawn(&world.players[0]).as_ref(), Some(&ann));
    }
}

#[test]
fn a_player_walks_their_character_back_into_reach() {
    let mut world = World::new();
    let (ann, bob) = (world.join(), world.join());
    go_out_of_reach(&mut world, [&ann, &bob], FAR);
    // What the server answers to their asks says where she is.
    world.until("her machine has her where she is", |world| {
        walk(world, &ann, 0.0);
        x(&world.players[0], &ann).is_some_and(|x| (x - FAR).abs() < 0.01)
    });
    assert!(which(&world.players[1], &ann).is_none(), "out of reach");
    // Only what the player asks moves her on the server.
    world.until("she walks back", |world| {
        walk(world, &ann, 1.0);
        all_see(world, &ann, BACK)
    });
    assert_eq!(world.has(&ann), [SOUTH]);
}

#[test]
fn players_hear_who_came_through_another_gateway() {
    let mut world = World::new();
    let second = open_gateway(2, &world.map);
    let address = second.address();
    world.second = Some(second);
    let finds = |world: &World| world.second.as_ref().unwrap().status().zones == 3;
    world.until("it finds the zones", finds);
    let ann = world.join();
    let bob = world.join_at(address);
    world.until("they see each other", |world| {
        let [first, second] = &world.players[..] else {
            return false;
        };
        which(first, &bob).is_some() && which(second, &ann).is_some()
    });

    let near = |channel: &str| Speaker {
        reach: 20.0,
        channel: channel.to_owned(),
    };
    // On both sides of a border.
    world.put(SOUTH, &bob, [20.0, 0.0, -5.0]);
    world.until("they are in two zones", |world| world.has(&bob) == [NORTH]);
    speak(&world, SOUTH, &ann, [20.0, 0.0, 5.0], near("red"));
    speak(&world, NORTH, &bob, [20.0, 0.0, -5.0], near(""));
    world.rest();
    let heard = hear(&mut world, 0, 1, 1).expect("she stands beside him");
    assert_eq!((heard.player, heard.by_channel), ((1 << 24) + 1, false));
    assert_eq!(heard.character, which(&world.players[1], &ann));
    let heard = hear(&mut world, 1, 0, 2).expect("and he beside her");
    assert_eq!((heard.player, heard.by_channel), ((2 << 24) + 1, false));
    assert_eq!(heard.character, which(&world.players[0], &bob));

    speak(&world, NORTH, &bob, [900.0, 0.0, -900.0], near(""));
    world.rest();
    assert_eq!(hear(&mut world, 0, 1, 3), None, "he is far away");
    speak(&world, NORTH, &bob, [900.0, 0.0, -900.0], near("red"));
    world.rest();
    let heard = hear(&mut world, 0, 1, 4).expect("on her channel");
    assert!(heard.by_channel);

    // Another zone passes on what she says while hers is gone.
    world.zones[SOUTH] = None;
    world.until("the gateway knows", |world| {
        world.gateway.status().zones == 2
    });
    assert!(hear(&mut world, 0, 1, 5).is_some());
}

#[test]
fn players_see_all_zones_as_one_world() {
    let mut world = World::new();
    let ann = world.join();
    let bob = world.join();
    assert_eq!(
        (world.has(&ann), world.has(&bob)),
        (vec![SOUTH], vec![SOUTH])
    );
    // What is in another zone moves for them.
    world.put(NORTH, "crate", [20.0, 0.0, -30.0]);
    world.until("the crate moves", |world| all_see(world, "crate", 20.0));

    // One of them goes from zone to zone. For the players nothing changes:
    // the same objects are there, and the same characters are theirs.
    let before: Vec<_> = world.players.iter().map(|game| which(game, &ann)).collect();
    assert!(before.iter().all(Option::is_some));
    for (from, to, place) in [
        (SOUTH, NORTH, [40.0, 0.0, -20.0]),
        (NORTH, WEST, [-40.0, 0.0, -20.0]),
        (WEST, SOUTH, [30.0, 0.0, 20.0]),
    ] {
        world.put(from, &ann, place);
        world.until("she is in the next zone", |world| world.has(&ann) == [to]);
        world.until("they see her", |world| all_see(world, &ann, place[0]));
        world.put(to, &ann, [place[0] + 1.0, 0.0, place[2]]);
        world.until("she goes on", |world| all_see(world, &ann, place[0] + 1.0));
        let now: Vec<_> = world.players.iter().map(|game| which(game, &ann)).collect();
        assert_eq!(now, before);
        assert_eq!(pawn(&world.players[0]).as_ref(), Some(&ann));
    }

    // The server of a zone ends, with one of them in it.
    world.put(SOUTH, &ann, [30.0, 0.0, -20.0]);
    world.until("she is in the north", |world| world.has(&ann) == [NORTH]);
    world.until("they see her", |world| all_see(world, &ann, 30.0));
    let kept = |world: &World| world.zone(SOUTH).parcels_waiting() == 0;
    world.until("the north has her for good", kept);
    world.zones[NORTH] = None;
    world.until("the gateway knows", |world| {
        world.gateway.status().zones == 2
    });
    world.put(SOUTH, &bob, [15.0, 0.0, 20.0]);
    world.until("the others go on", |world| all_see(world, &bob, 15.0));
    assert!(all_see(&world, &ann, 30.0), "she is where she was");
    world.start(NORTH);
    world.until("it is back", |world| world.has(&ann) == [NORTH]);
    world.rest();
    let now: Vec<_> = world.players.iter().map(|game| which(game, &ann)).collect();
    assert_eq!(now, before);
    world.put(NORTH, &ann, [35.0, 0.0, -20.0]);
    world.until("she goes on", |world| all_see(world, &ann, 35.0));

    // What was destroyed far from where the level has it is gone also for who
    // comes when all servers are others.
    world.put(NORTH, "crate", [-40.0, 0.0, 0.0]);
    world.until("the crate is in the west", |world| {
        world.has("crate") == [WEST]
    });
    let doomed = which(world.zone(WEST), "crate").unwrap();
    world
        .zone(WEST)
        .scene_store
        .write()
        .world
        .despawn_tree(doomed);
    let gone = |world: &World| world.players.iter().all(|p| which(p, "crate").is_none());
    world.until("nobody sees it", gone);
    world.rest();
    let local = ([127, 0, 0, 1], 0).into();
    world.gateway = Gateway::open(
        2,
        &world.map,
        "secret",
        local,
        None,
        None,
        Default::default(),
    )
    .unwrap();
    for zone in [NORTH, WEST] {
        world.zones[zone] = None;
        world.start(zone);
    }
    world.players.clear();
    world.join();
    world.until("nobody sees it", gone);
    world.rest();
    assert!(gone(&world));
    world.players.clear();
    world.gateway.close();
}

#[test]
fn a_player_who_leaves_is_gone_wherever_they_were() {
    let mut world = World::new();
    let ann = world.join();
    let bob = world.join();
    world.put(SOUTH, &bob, [-30.0, 0.0, -20.0]);
    world.until("he is in the west", |world| world.has(&bob) == [WEST]);
    world.until("she sees him", |world| all_see(world, &bob, -30.0));
    world.players.pop().unwrap().end_net();
    world.until("he is gone", |world| world.has(&bob).is_empty());
    world.until("nobody sees him", |world| {
        which(&world.players[0], &bob).is_none()
    });
    assert_eq!(world.has(&ann), [SOUTH]);
}

#[test]
fn a_zone_removes_a_player_and_the_gateway_keeps_them_out() {
    let mut world = World::new();
    let ann = world.join();
    assert_eq!(world.has(&ann), [SOUTH]);
    let south = world.zones[SOUTH].as_mut().unwrap();
    let number = {
        let store = south.scene_store.read();
        let hero = entity(&store.world, &ann);
        pulsar_class::replication::owner_of(&store.world, hero).unwrap()
    };
    south.remove_player(number, "Cheating", true).unwrap();
    let give_up = Instant::now() + Duration::from_secs(20);
    while !world.has(&ann).is_empty() || world.gateway.status().players > 0 {
        assert!(Instant::now() < give_up, "timed out");
        world.tick();
    }
    let refused = crate::net::door::Command::Refused;
    let refused = world.gateway.obey(refused).unwrap();
    assert!(
        refused.starts_with("1 refused") && refused.contains("Cheating"),
        "{refused}"
    );
}

#[test]
fn who_comes_through_another_gateway_is_not_there_twice() {
    let mut world = World::new();
    let ann = world.join();
    let local = ([127, 0, 0, 1], 0).into();
    let other = Gateway::open(
        2,
        &world.map,
        "secret",
        local,
        None,
        None,
        Default::default(),
    )
    .unwrap();
    let mut first = std::mem::replace(&mut world.gateway, other);
    // The same machine is the same person.
    let mut again = new_game(world.dir.path());
    install_log(&mut again.scripts.as_ref().unwrap().lock().unwrap());
    again.player = world.players[0].player.take();
    again
        .connect(&world.gateway.address().to_string(), None)
        .unwrap();
    world.players.push(again);
    let give_up = Instant::now() + Duration::from_secs(20);
    while first.status().players > 0 || pawn(&world.players[1]).is_none() {
        assert!(Instant::now() < give_up, "timed out");
        assert!(first.step());
        world.tick();
    }
    assert_eq!(pawn(&world.players[1]), Some(ann.clone()));
    assert_eq!(world.has(&ann), [SOUTH]);
    first.close();
}

#[test]
fn what_one_server_destroyed_is_gone_for_who_comes_after_a_restart() {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let (dir, shelf) = (land_project(1), Shelf::default());
    for destroyed in [false, true] {
        let mut server = new_game(dir.path());
        install_log(&mut server.scripts.as_ref().unwrap().lock().unwrap());
        let store = Box::new(shelf.clone());
        let known = server
            .keep_world_in(store, Duration::from_millis(50))
            .unwrap();
        assert_eq!(known, destroyed);
        let address = server
            .serve(([127, 0, 0, 1], 0).into(), None, None)
            .unwrap();
        if known {
            assert!(server.request_kept_world());
        } else {
            server.request_level("test.level");
        }
        server.process_level_requests().unwrap();
        let mut player = new_game(dir.path());
        install_log(&mut player.scripts.as_ref().unwrap().lock().unwrap());
        player.connect(&address.to_string(), None).unwrap();
        let give_up = Instant::now() + Duration::from_secs(20);
        while pawn(&player).is_none() || which(&player, "crate").is_some() == destroyed {
            assert!(
                Instant::now() < give_up,
                "timed out, destroyed: {destroyed}"
            );
            server.tick_once();
            player.tick_once();
            std::thread::sleep(Duration::from_millis(2));
        }
        if !destroyed {
            let crate_ = which(&server, "crate").unwrap();
            server.scene_store.write().world.despawn_tree(crate_);
            super::keep::keep(&mut server);
        }
    }
}
