//! A world that is cut across y: what rises out of a zone goes on in the one
//! above.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use pulsar_class::replication::Copied;

use super::keep::Shelf;
use super::zones::land_project;
use super::*;
use crate::zones::ZoneMap;

const LOWER: usize = 0;
const UPPER: usize = 1;

/// Two servers with a network between them, and no players.
struct Tower {
    _dir: Project,
    zones: [TickLoop; 2],
    /// Which of the two had the crate, each time that changed.
    had: Vec<[bool; 2]>,
}

impl Tower {
    /// `lower` has what is below 100 m; the crate begins there, at 0.
    fn new() -> Self {
        pulsar_settings::register_all_settings(engine_state::settings::global_config());
        let dir = land_project(0);
        // Nobody else takes them in the moment until they are used.
        let free = |_| std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let held: [_; 2] = std::array::from_fn(free);
        let [lower, upper] = held.map(|held| held.local_addr().unwrap().to_string());
        let map = json!({
            "zones": { "lower": lower, "upper": upper },
            "ground": { "y": 100, "below": "lower", "above": "upper" },
            "border": 50,
        });
        let map = Arc::new(ZoneMap::read(&map.to_string()).unwrap());
        let zones = ["lower", "upper"].map(|name| {
            let mut game = new_game(dir.path());
            install_log(&mut game.scripts.as_ref().unwrap().lock().unwrap());
            let store = Box::new(Shelf::default());
            game.keep_world_in(store, Duration::from_millis(200))
                .unwrap();
            let me = map.named(name).unwrap();
            game.serve_zone(Arc::clone(&map), me, "secret", None)
                .unwrap();
            game.request_level("test.level");
            game.process_level_requests().unwrap();
            game
        });
        Self {
            _dir: dir,
            zones,
            had: Vec::new(),
        }
    }

    fn tick(&mut self) {
        for zone in [LOWER, UPPER] {
            self.zones[zone].tick_once();
            // Also between the two: never may both have it.
            let has = [LOWER, UPPER].map(|zone| self.crate_in(zone) == Some(false));
            if self.had.last() != Some(&has) {
                self.had.push(has);
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }

    #[track_caller]
    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let give_up = Instant::now() + Duration::from_secs(20);
        while !done(self) {
            assert!(Instant::now() < give_up, "timed out: {what}");
            self.tick();
        }
    }

    /// Long enough that each server looked several times for what is outside.
    fn rest(&mut self) {
        let until = Instant::now() + Duration::from_millis(400);
        self.until("a moment", |_| Instant::now() > until);
    }

    /// Whether the crate in `zone` is a copy; `None`: there is none.
    fn crate_in(&self, zone: usize) -> Option<bool> {
        let store = self.zones[zone].scene_store.read();
        let object = store.world.entity_for("crate")?;
        let copied = store.world.get::<Copied>(object).is_some();
        Some(copied)
    }

    /// Whether `zone` has a copy of the crate, at the height `at`.
    fn sees_at(&self, zone: usize, at: f64) -> bool {
        let store = self.zones[zone].scene_store.read();
        let Some(object) = store.world.entity_for("crate") else {
            return false;
        };
        let copied = store.world.get::<Copied>(object).is_some();
        let place = hierarchy_transform::world_transform_of(&store.world, object);
        copied && place.is_some_and(|place| (place.position[1] - at).abs() < 0.01)
    }

    /// Who had the crate, one after the other, without the time on its way.
    fn owners(&self) -> Vec<[bool; 2]> {
        let mut had = self.had.clone();
        had.retain(|has| *has != [false, false]);
        had
    }

    fn raise(&self, zone: usize, to: f64) {
        let store = self.zones[zone].scene_store.read();
        move_to(&store.world, "crate", [30.0, to, -30.0]);
    }
}

#[test]
fn what_rises_goes_on_in_the_zone_above() {
    let mut tower = Tower::new();
    tower.until("the level is there", |tower| {
        tower.crate_in(LOWER) == Some(false)
    });
    assert_eq!(tower.crate_in(UPPER), None);

    // Within the border below the cut the zone above knows it, and not further.
    tower.raise(LOWER, 80.0);
    tower.until("the upper sees it", |tower| tower.sees_at(UPPER, 80.0));
    tower.raise(LOWER, 20.0);
    tower.until("it is far", |tower| tower.crate_in(UPPER).is_none());

    // Above the cut, and not far enough to go.
    tower.raise(LOWER, 103.0);
    tower.until("the upper sees it", |tower| tower.sees_at(UPPER, 103.0));
    tower.rest();
    assert_eq!(tower.crate_in(LOWER), Some(false));
    assert_eq!(tower.owners(), [[true, false]]);

    tower.raise(LOWER, 105.0);
    tower.until("it goes", |tower| tower.crate_in(UPPER) == Some(false));
    tower.until("the lower sees it", |tower| tower.sees_at(LOWER, 105.0));
    let kept = |tower: &Tower| tower.zones[LOWER].parcels_waiting() == 0;
    tower.until("the upper has it for good", kept);
    tower.rest();
    // Once, and at no time both.
    assert_eq!(tower.owners(), [[true, false], [false, true]]);
}

const PROJECT: &str = "PULSAR_TOWER_PROJECT";
const ZONE: &str = "PULSAR_TOWER_ZONE";
/// What a server says begins with this.
const SAYS: &str = "tower: ";
/// What the crate's vault holds: it must travel with the crate.
const COINS: i32 = 4211;

/// Not a test: one server of the tower below. It takes the crate towards the
/// height that `height` in the project says, for as long as it has it, and
/// says whether it has it, how high it is and what is in it.
#[test]
#[ignore = "started by the test of two processes"]
fn a_zone_of_the_tower() {
    let (Ok(root), Ok(name)) = (std::env::var(PROJECT), std::env::var(ZONE)) else {
        return;
    };
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let root = Path::new(&root);
    let map = std::fs::read_to_string(root.join("zones.json")).unwrap();
    let map = Arc::new(ZoneMap::read(&map).unwrap());
    let me = map.named(&name).unwrap();
    let mut game = new_game(root);
    install_log(&mut game.scripts.as_ref().unwrap().lock().unwrap());
    let store = root.join(format!("{name}.db")).display().to_string();
    game.keep_world(&store, Duration::from_millis(200)).unwrap();
    game.serve_zone(map, me, "a secret of the zones", None)
        .unwrap();
    game.request_level("test.level");
    game.process_level_requests().unwrap();
    let mut filled = false;
    let mut said = Instant::now();
    // The test that started this ends it; a test that died does not.
    let give_up = Instant::now() + Duration::from_secs(120);
    while Instant::now() < give_up {
        game.tick_once();
        assert_eq!(game.zone_error(), None);
        let has = {
            let store = game.scene_store.read();
            let object = store.world.entity_for("crate");
            object.filter(|it| store.world.get::<Copied>(*it).is_none())
        };
        if let Some(object) = has {
            if !filled && name == "lower" {
                super::players::set_coins(&game, "crate", COINS);
                filled = true;
            }
            let target = std::fs::read_to_string(root.join("height"));
            let target: Option<f64> = target.ok().and_then(|it| it.parse().ok());
            let at = {
                let store = game.scene_store.read();
                hierarchy_transform::world_transform_of(&store.world, object)
                    .unwrap()
                    .position[1]
            };
            if let Some(target) = target {
                let next = at + (target - at).clamp(-1.0, 1.0);
                move_to(&game.scene_store.read().world, "crate", [30.0, next, -30.0]);
            }
        }
        if said.elapsed() > Duration::from_millis(50) {
            said = Instant::now();
            let store = game.scene_store.read();
            let object = store.world.entity_for("crate");
            let object = object.filter(|it| store.world.get::<Copied>(*it).is_none());
            match object {
                Some(object) => {
                    let place = hierarchy_transform::world_transform_of(&store.world, object);
                    let height = place.unwrap().position[1];
                    let coins = vaults(&store.world, "crate")[0].1.coins;
                    println!("{SAYS}{height} {coins}");
                }
                None => println!("{SAYS}-"),
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A server of the tower, and the last it said.
struct Floor {
    process: Child,
    says: Receiver<String>,
    /// The height of the crate and what is in it; `None`: it has it not.
    has: Option<(f64, i32)>,
}

impl Floor {
    fn start(root: &Path, name: &str) -> Self {
        let mut process = Command::new(std::env::current_exe().unwrap())
            .args([
                "save::tests::zones_by_height::a_zone_of_the_tower",
                "--exact",
                "--ignored",
                "--nocapture",
            ])
            .env(PROJECT, root)
            .env(ZONE, name)
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let output = BufReader::new(process.stdout.take().unwrap());
        let (tell, says) = channel();
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                if let Some((_, said)) = line.split_once(SAYS) {
                    let _ = tell.send(said.to_owned());
                }
            }
        });
        Self {
            process,
            says,
            has: None,
        }
    }

    fn hear(&mut self) {
        for said in self.says.try_iter() {
            self.has = said
                .split_once(' ')
                .map(|(height, coins)| (height.parse().unwrap(), coins.parse().unwrap()));
        }
    }
}

impl Drop for Floor {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// Wait until one of the two has the crate at `height`, the other not, and
/// that stays so.
#[track_caller]
fn comes_to_be(floors: &mut [Floor; 2], at: usize, height: f64) {
    let give_up = Instant::now() + Duration::from_secs(60);
    let mut since: Option<Instant> = None;
    loop {
        floors.iter_mut().for_each(Floor::hear);
        let there = floors[at]
            .has
            .is_some_and(|(it, coins)| (it - height).abs() < 0.01 && coins == COINS);
        let alone = floors[1 - at].has.is_none();
        if there && alone {
            let since = *since.get_or_insert_with(Instant::now);
            if since.elapsed() > Duration::from_millis(500) {
                return;
            }
        } else {
            since = None;
        }
        assert!(
            Instant::now() < give_up,
            "the crate is not {height} m up in zone {at} alone: {:?}",
            floors.iter().map(|it| it.has).collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The same between two processes, with the crate moving all the way: it
/// goes up into the zone above, comes down again, and keeps what is in it.
#[test]
fn a_moving_thing_goes_up_and_down_between_two_processes() {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let dir = land_project(0);
    let root = dir.path();
    // Nobody else takes them in the moment until they are used.
    let free = |_| std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let held: [_; 2] = std::array::from_fn(free);
    let [lower, upper] = held
        .each_ref()
        .map(|held| held.local_addr().unwrap().to_string());
    let map = json!({
        "zones": { "lower": lower, "upper": upper },
        "ground": { "y": 100, "below": "lower", "above": "upper" },
        "border": 50,
    });
    std::fs::write(root.join("zones.json"), map.to_string()).unwrap();
    drop(held);
    let mut floors = ["lower", "upper"].map(|name| Floor::start(root, name));
    comes_to_be(&mut floors, 0, 0.0);
    // The test reads while it is written: rename it into place.
    let go = |height: f64| {
        let next = root.join("height.next");
        std::fs::write(&next, height.to_string()).unwrap();
        std::fs::rename(next, root.join("height")).unwrap();
    };
    go(160.0);
    comes_to_be(&mut floors, 1, 160.0);
    go(0.0);
    comes_to_be(&mut floors, 0, 0.0);
}
