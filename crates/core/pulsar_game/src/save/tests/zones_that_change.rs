//! The borders of a world change while it is played and its servers crash:
//! what is in it is there once, whoever has it.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use engine_backend::scene::level_streaming::layers;

use super::keep::keep;
use super::killed::Random;
use super::logs::{with_a_diary, WALL};
use super::players::{roles_of, seat};
use super::zones::{change_level, count, land_project, Land};
use super::*;
use crate::logs::diary::{lines, pages, write};
use crate::zones::directory::{may_cut, Directory, Half, Line, State};
use crate::zones::map::FIRST;
use crate::zones::Zone;

/// How far from the middle things go, in metres.
const WIDE: u64 = 200;
const BORDER: f64 = 5.0;
const MOST_ZONES: usize = 6;
const PLAYERS: i64 = 6;

fn somewhere(random: &mut Random) -> [f64; 3] {
    let mut at = || random.below(2 * WIDE) as f64 - WIDE as f64;
    [at(), 0.0, at()]
}

/// A world whose borders change, and what it is to have.
struct Changing {
    land: Land,
    directory: Directory,
    /// The version each server goes by.
    told: BTreeMap<usize, u64>,
    /// The players who are there; every server knows them.
    seated: BTreeSet<i64>,
    /// Zones that wait to be given ground, and one that is asked whether it
    /// has nothing.
    waits: Option<Zone>,
    asked: Option<Zone>,
    things: usize,
    splits: usize,
    rested: usize,
    /// Who writes at each server into the log that all have, how many writers
    /// and lines there were, and what those that rest had of it.
    writers: BTreeMap<usize, u32>,
    all_writers: u32,
    written: u32,
    kept: BTreeSet<u32>,
}

impl Changing {
    fn new(things: usize) -> Self {
        let directory = Directory::new("w".into(), BORDER);
        let mut land = Land::of(with_a_diary(land_project(things)), directory.map().unwrap());
        land.start(0);
        let mut world = Self {
            land,
            told: BTreeMap::from([(0, directory.version())]),
            directory,
            seated: BTreeSet::new(),
            waits: None,
            asked: None,
            things,
            splits: 0,
            rested: 0,
            writers: BTreeMap::new(),
            all_writers: 0,
            written: 0,
            kept: BTreeSet::new(),
        };
        for player in 1..=PLAYERS {
            world.seated.insert(player);
            world.seat();
            // They play once it was looked up whether they were here before.
            world.land.until(|land| {
                let driver = land.game(0).scripts.as_ref().unwrap().lock().unwrap();
                driver.character_of(player).is_some()
            });
            let game = world.land.game(0);
            let [hero, _] = roles_of(game, player);
            super::players::set_coins(game, &hero, 100 + player as i32);
        }
        keep(world.land.game(0));
        world
    }

    fn up(&self) -> Vec<usize> {
        let servers = self.land.servers.iter().enumerate();
        servers
            .filter_map(|(zone, it)| it.as_ref().map(|_| zone))
            .collect()
    }

    /// Every server knows who is there.
    fn seat(&mut self) {
        for zone in self.up() {
            self.seat_at(zone);
        }
    }

    fn seat_at(&mut self, zone: usize) {
        let names: Vec<(i64, String)> = self.seated.iter().map(|n| (*n, format!("p{n}"))).collect();
        let players: Vec<(i64, &str)> = names.iter().map(|(n, who)| (*n, who.as_str())).collect();
        seat(self.land.game(zone), &players);
    }

    fn start(&mut self, zone: usize) {
        self.land.start(zone);
        self.writers.remove(&zone);
        self.told.insert(zone, self.directory.version());
        self.seat_at(zone);
    }

    /// The server of `zone` hears of the last borders.
    fn tell(&mut self, zone: usize) {
        if self.told.insert(zone, self.directory.version()) != Some(self.directory.version()) {
            let map = Arc::clone(&self.land.map);
            self.land.game(zone).set_zone_map(&map);
        }
    }

    fn change(&mut self, change: impl FnOnce(&mut Directory) -> bool) -> bool {
        let changed = change(&mut self.directory);
        self.land.map = Arc::new(self.directory.map().unwrap());
        changed
    }

    /// The zones with `state`.
    fn with(&self, state: State) -> Vec<Zone> {
        let zones = self.directory.zones();
        zones
            .filter(|(_, it)| *it == state)
            .map(|(zone, _)| zone)
            .collect()
    }

    fn change_borders(&mut self, random: &mut Random) {
        let has = self.with(State::Has);
        if let Some(waits) = self.waits {
            let zone = has[random.below(has.len() as u64) as usize];
            let x = random.below(2) == 0;
            let at = somewhere(random)[0];
            let area = self.directory.area(zone).unwrap();
            let goes = [Half::Below, Half::Above][random.below(2) as usize];
            if may_cut(&area, x, BORDER).contains(&at) {
                let split = self.change(|it| it.split(zone, Line { x, at, goes }, waits));
                if split {
                    self.waits = None;
                    self.splits += 1;
                }
            }
        } else if random.below(2) == 0 {
            let used = has.len() + self.with(State::Bare).len();
            if used < MOST_ZONES {
                let mut woken = None;
                self.change(|it| {
                    woken = it.wake();
                    // One without an address has no server, and nothing.
                    if let Some(zone) = woken {
                        it.set_address(zone, &format!("{}:1", zone.0));
                    }
                    true
                });
                self.waits = woken;
                self.start(usize::from(woken.unwrap().0));
            }
        } else {
            let zone = has[random.below(has.len() as u64) as usize];
            self.change(|it| it.give_away(zone));
        }
    }

    /// Let a zone rest that has nothing, as the director does.
    fn let_rest(&mut self) {
        let up = self.up();
        if let Some(zone) = self.asked {
            let number = usize::from(zone.0);
            if !up.contains(&number) {
                self.asked = None;
                return;
            }
            match self.land.game(number).zone_is_empty() {
                None => {}
                Some(false) => self.asked = None,
                Some(true) => {
                    self.asked = None;
                    self.kept.extend(lines(self.land.game(number), WALL));
                    self.land.close(number);
                    self.change(|it| {
                        it.let_rest(zone);
                        true
                    });
                    self.rested += 1;
                }
            }
            return;
        }
        for zone in self.with(State::Bare) {
            let number = usize::from(zone.0);
            if self.waits == Some(zone) || !up.contains(&number) {
                continue;
            }
            let all = [self.with(State::Has), self.with(State::Bare)].concat();
            let done = all.iter().all(|other| {
                let other = usize::from(other.0);
                up.contains(&other)
                    && self.told[&other] == self.directory.version()
                    && !self.land.game(other).zones_waited_for().contains(&zone)
            });
            if done && self.land.game(number).zone_is_empty() == Some(true) {
                self.land.game(number).look_whether_zone_is_empty();
                self.asked = Some(zone);
                return;
            }
        }
    }

    /// Things go anywhere, trade, and are destroyed.
    fn play(&mut self, zone: usize, random: &mut Random) {
        if random.below(20) == 0 {
            let writer = *self.writers.entry(zone).or_insert_with(|| {
                self.all_writers += 1;
                self.all_writers
            });
            self.written += 1;
            write(self.land.game(zone), WALL, writer, [self.written]);
        }
        let game = self.land.game(zone);
        let mut store = game.scene_store.write();
        let all = store.world.query::<&StableId>().map(|(_, id)| id.0.clone());
        let mut here: Vec<String> = all.filter(|id| is_thing(id)).collect();
        here.sort();
        for id in &here {
            if random.below(10) == 0 {
                move_to(&store.world, id, somewhere(random));
            }
        }
        if here.len() > 1 {
            let coins = random.below(9) as i32;
            let first = random.below(here.len() as u64 - 1) as usize;
            for (id, coins) in [(&here[first], -coins), (&here[first + 1], coins)] {
                let instance = vaults(&store.world, id)[0].0;
                let mut vault = store.world.get_mut::<VaultComponent>(instance).unwrap();
                vault.coins += coins;
            }
        }
        if store.world.entity_for("crate").is_some() && random.below(200) == 0 {
            let tree = entity(&store.world, "crate");
            store.world.despawn_tree(tree);
            drop(store);
            game.note_ended(vec!["crate".into()]);
        } else {
            drop(store);
        }
        for player in 1..=PLAYERS {
            let driver = game.scripts.as_ref().unwrap().lock().unwrap();
            let character = driver.character_of(player);
            drop(driver);
            let store = game.scene_store.read();
            let id = character.and_then(|it| store.world.stable_id_of(it));
            if let Some(id) = id.filter(|_| random.below(10) == 0) {
                move_to(&store.world, id, somewhere(random));
            }
        }
    }

    fn step(&mut self, random: &mut Random) {
        if random.below(12) == 0 {
            self.change_borders(random);
        }
        self.let_rest();
        for (zone, state) in self.directory.clone().zones() {
            let zone = usize::from(zone.0);
            if state == State::Rests {
                continue;
            }
            if self.land.servers.get(zone).is_none_or(Option::is_none) {
                if random.below(4) == 0 {
                    self.start(zone);
                }
                continue;
            }
            if random.below(6) == 0 {
                self.tell(zone);
            }
            self.play(zone, random);
            if random.below(300) == 0 {
                self.land.crash(zone);
            }
        }
        if random.below(40) == 0 {
            let player = 1 + random.below(PLAYERS as u64) as i64;
            if !self.seated.remove(&player) {
                self.seated.insert(player);
            }
            self.seat();
        }
        self.land.tick();
    }

    /// Let everything arrive: all is there once.
    #[track_caller]
    fn check(&mut self) {
        let coins: i32 = (0..self.things as i32).sum();
        self.seated = (1..=PLAYERS).collect();
        for zone in [self.with(State::Has), self.with(State::Bare)].concat() {
            let zone = usize::from(zone.0);
            if self.land.servers.get(zone).is_none_or(Option::is_none) {
                self.start(zone);
            }
            self.tell(zone);
        }
        self.seat();
        let give_up = Instant::now() + Duration::from_secs(20);
        loop {
            for zone in self.up() {
                keep(self.land.game(zone));
            }
            let waiting = self.up().into_iter();
            let waiting: usize = waiting.map(|it| self.land.game(it).parcels_waiting()).sum();
            let found = count(&mut self.land);
            let once = found.values().all(|all| all.len() == 1);
            let players = self.players();
            let logs = self.up().into_iter();
            let logs: Vec<Vec<u32>> = logs.map(|it| lines(self.land.game(it), WALL)).collect();
            let same = logs.iter().all(|log| *log == logs[0]);
            let all_play = (1..=PLAYERS).all(|n| players.get(&n) == Some(&vec![100 + n as i32]));
            if waiting == 0 && found.len() == self.things && once && all_play && same {
                let has: BTreeSet<u32> = logs[0].iter().copied().collect();
                assert_eq!(has.len(), logs[0].len(), "a line is there twice");
                let lost: Vec<_> = self.kept.difference(&has).collect();
                assert!(lost.is_empty(), "zones that rest had {lost:?}");
                assert_eq!(found.values().flatten().sum::<i32>(), coins, "{found:?}");
                break;
            }
            let more = Instant::now() < give_up && once && players.values().all(|p| p.len() < 2);
            if !more {
                let up = self.up().into_iter();
                let logs: Vec<_> = up.map(|it| pages(self.land.game(it), WALL)).collect();
                panic!("{waiting} on their way, {found:?}, {players:?}, {logs:?}");
            }
            self.land.tick();
        }
        // What was destroyed is gone, or that was undone by a crash; who joins
        // is told.
        let up = self.up();
        let there = up.iter().filter(|zone| {
            let store = self.land.servers[**zone]
                .as_ref()
                .unwrap()
                .game
                .scene_store
                .read();
            store.world.entity_for("crate").is_some()
        });
        let there = there.count();
        let ended = up.iter().filter(|zone| {
            let game = &self.land.servers[**zone].as_ref().unwrap().game;
            game.ended_before().contains(&"crate".to_owned())
        });
        let ended = ended.count();
        assert!(
            (there, ended) == (1, 0) || (there == 0 && ended == 1),
            "{there} {ended}"
        );
    }

    /// The coins of every character of each player.
    fn players(&mut self) -> BTreeMap<i64, Vec<i32>> {
        let mut players: BTreeMap<i64, Vec<i32>> = BTreeMap::new();
        for zone in self.up() {
            let game = self.land.game(zone);
            let driver = game.scripts.as_ref().unwrap().lock().unwrap();
            let store = game.scene_store.read();
            for player in 1..=PLAYERS {
                if let Some(character) = driver.character_of(player) {
                    let id = store.world.stable_id_of(character).unwrap();
                    let coins = vaults(&store.world, id)[0].1.coins;
                    players.entry(player).or_default().push(coins);
                }
            }
        }
        players
    }
}

fn is_thing(id: &str) -> bool {
    id.starts_with("npc") && !id.contains('#')
}

/// A zone is not closed while something waits that was asked for there: with its
/// server the ask would be gone.
#[test]
fn a_zone_whose_layer_waits_is_not_empty() {
    let mut directory = Directory::new("w".into(), BORDER);
    let dir = land_project(0);
    change_level(&dir, |level| {
        level["world_settings"]["level_streaming"] = json!(true);
        let mut objects = level["objects"].as_array_mut().unwrap().iter_mut();
        let wall = objects.find(|object| object["id"] == "wall").unwrap();
        wall["props"]["layer"] = json!("quest");
    });
    split_into_regions(&dir.path().join("test.level"));
    let mut land = Land::of(dir, directory.map().unwrap());
    land.start(0);
    keep(land.game(0));
    let bare = usize::from(directory.wake().unwrap().0);
    land.map = Arc::new(directory.map().unwrap());
    let map = Arc::clone(&land.map);
    land.game(0).set_zone_map(&map);
    land.start(bare);
    land.until(|land| land.game(bare).zone_is_empty() == Some(true));

    land.crash(0);
    let store = Arc::clone(&land.game(bare).scene_store);
    assert!(layers::set_on(&store.read().world, "quest", false));
    land.until(|land| land.game(bare).zone_is_empty() == Some(false));
    land.start(0);
    land.until(|land| land.game(bare).zone_is_empty() == Some(true));
    assert!(!layers::is_on(&store.read().world, "quest"));
}

/// Nobody reads the store of a zone that rests: what was dug there has to be in
/// that of the first zone before.
#[test]
fn a_zone_whose_log_is_not_stored_by_the_first_is_not_empty() {
    let mut directory = Directory::new("w".into(), BORDER);
    let dir = with_a_diary(land_project(0));
    let mut land = Land::of(dir, directory.map().unwrap());
    land.start(0);
    keep(land.game(0));
    let bare = usize::from(directory.wake().unwrap().0);
    land.map = Arc::new(directory.map().unwrap());
    let map = Arc::clone(&land.map);
    land.game(0).set_zone_map(&map);
    land.start(bare);
    land.until(|land| land.game(bare).zone_is_empty() == Some(true));

    let waits = |land: &mut Land| land.game(bare).zone_report(0.0).unwrap().logs_wait;
    write(land.game(bare), WALL, 7, [1, 2, 3]);
    assert_eq!(land.game(bare).zone_is_empty(), Some(false), "at once");
    // The first zone has them, but would not after a crash.
    land.until(|land| lines(land.game(0), WALL).len() == 3);
    for _ in 0..700 {
        land.tick();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(land.game(bare).zone_is_empty(), Some(false));
    assert!(waits(&mut land));
    // Nor when it is not there.
    land.crash(0);
    (0..20).for_each(|_| land.tick());
    assert_eq!(land.game(bare).zone_is_empty(), Some(false));
    land.start(0);
    land.until(|land| lines(land.game(0), WALL).len() == 3);
    keep(land.game(0));
    land.until(|land| land.game(bare).zone_is_empty() == Some(true));
    assert!(!waits(&mut land));

    land.close(bare);
    land.crash(0);
    land.start(0);
    land.tick();
    assert_eq!(lines(land.game(0), WALL), [1, 2, 3]);
}

/// `PULSAR_ZONE_STEPS`: for how long, and `PULSAR_ZONE_SEED`.
#[test]
fn borders_change_and_servers_crash_and_nothing_is_lost_or_doubled() {
    let number = |name: &str| std::env::var(name).ok()?.parse::<u64>().ok();
    let steps = number("PULSAR_ZONE_STEPS").unwrap_or(600);
    let mut random = Random(number("PULSAR_ZONE_SEED").unwrap_or(0x5EED_0F20_11E5));
    let mut world = Changing::new(30);
    for step in 1..=steps {
        world.step(&mut random);
        if step % 200 == 0 {
            world.check();
        }
    }
    world.check();
    // All ground goes back to the first zone, and all others rest.
    let give_up = Instant::now() + Duration::from_secs(60);
    if let Some(waits) = world.waits.take() {
        assert_eq!(world.directory.state(waits), State::Bare);
    }
    while world.up() != [0] {
        assert!(Instant::now() < give_up, "{}", world.directory.write());
        if let Some(zone) = world
            .with(State::Has)
            .into_iter()
            .find(|zone| *zone != FIRST)
        {
            world.change(|it| it.give_away(zone));
        }
        for zone in world.up() {
            world.tell(zone);
            // As it is every few seconds.
            keep(world.land.game(zone));
        }
        world.let_rest();
        world.land.tick();
    }
    world.check();
    println!(
        "{} splits, {} rested, {} lines, {} of them in zones that rest",
        world.splits,
        world.rested,
        world.written,
        world.kept.len()
    );
    assert!(!world.kept.is_empty());
}
