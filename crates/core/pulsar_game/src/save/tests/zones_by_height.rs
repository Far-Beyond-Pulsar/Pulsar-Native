//! A world that is cut across y: what rises out of a zone goes on in the one
//! above.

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
