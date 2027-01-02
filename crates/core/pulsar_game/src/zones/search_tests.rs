//! Players who wander between zones whose servers end and begin, while one
//! zone looks for them. What a zone has outlives its server here; how that is
//! so is tested with the stores (`save/tests/zones.rs`).

use std::collections::{BTreeSet, VecDeque};

use super::super::test_random::Random;
use super::*;

const MAP: &str = r#"{ "zones": { "a": "", "b": "", "c": "", "d": "" },
    "ground": { "x": 0,
        "below": { "z": 0, "below": "a", "above": "b" },
        "above": { "z": 0, "below": "c", "above": "d" } } }"#;

enum Said {
    Met,
    Lost,
    Ask(Ask),
    /// This player comes.
    Parcel(usize),
    Arrived(usize),
}

#[derive(Default)]
struct Server {
    up: bool,
    watches: Watches,
    /// Who is in its world or store.
    has: BTreeSet<usize>,
    /// Who is on their way, and where to.
    parcels: BTreeMap<usize, usize>,
    /// What the store will answer.
    answers: VecDeque<(Zone, u64, Vec<String>)>,
    heard: VecDeque<(usize, Said)>,
}

struct World {
    map: ZoneMap,
    servers: Vec<Server>,
    search: Search,
}

fn name(player: usize) -> String {
    format!("p{player}")
}

impl World {
    fn new() -> Self {
        let mut world = Self {
            map: ZoneMap::read(MAP).unwrap(),
            servers: (0..4).map(|_| Server::default()).collect(),
            search: Search::default(),
        };
        (0..4).for_each(|zone| world.start(zone));
        world
    }

    fn start(&mut self, zone: usize) {
        self.servers[zone].up = true;
        for other in (0..4).filter(|other| *other != zone) {
            if self.servers[other].up {
                self.servers[other].heard.push_back((zone, Said::Met));
                self.servers[zone].heard.push_back((other, Said::Met));
            }
        }
    }

    fn end(&mut self, zone: usize) {
        let server = &mut self.servers[zone];
        server.up = false;
        server.watches = Watches::default();
        server.answers.clear();
        server.heard.clear();
        if zone == 0 {
            self.search = Search::default();
        }
        for other in self.servers.iter_mut().filter(|other| other.up) {
            other.heard.retain(|(from, _)| *from != zone);
            other.heard.push_back((zone, Said::Lost));
        }
    }

    fn say(&mut self, from: usize, to: usize, said: Said) {
        if self.servers[to].up {
            self.servers[to].heard.push_back((from, said));
        }
    }

    fn hear(&mut self, zone: usize) {
        let Some((from, said)) = self.servers[zone].heard.pop_front() else {
            return;
        };
        let by = Zone(from as u16);
        let server = &mut self.servers[zone];
        match said {
            Said::Met => {
                if zone == 0 {
                    self.search.met(by);
                }
                let again = server.parcels.iter().filter(|(_, to)| **to == from);
                #[expect(clippy::needless_collect, reason = "`say` needs all of `self`")]
                for player in again.map(|(player, _)| *player).collect::<Vec<_>>() {
                    self.say(zone, from, Said::Parcel(player));
                }
            }
            Said::Lost => {
                server.watches.lost(by);
                if zone == 0 {
                    self.search.lost(by);
                }
            }
            Said::Ask(ask) => {
                if zone == 0 {
                    self.search.hear(by, &ask);
                }
                server.watches.hear(by, ask);
            }
            Said::Parcel(player) => {
                server.has.insert(player);
                server.watches.saw(&name(player));
                self.say(zone, from, Said::Arrived(player));
            }
            Said::Arrived(player) => {
                server.parcels.remove(&player);
            }
        }
    }

    /// `zone` does what it does each tick. Returns what the first one found.
    fn tick(&mut self, zone: usize) -> Vec<(String, bool)> {
        let mut says = Vec::new();
        let mut say = |to: Zone, ask: Ask| says.push((usize::from(to.0), ask));
        let server = &mut self.servers[zone];
        let (has, parcels) = (&server.has, &server.parcels);
        // Only the world: the store is asked for the rest.
        let is_here = |who: &str| {
            let is = |player: &usize| player.is_multiple_of(2) && name(*player) == who;
            has.iter().any(is) || parcels.keys().any(|player| name(*player) == who)
        };
        server.watches.begin(is_here, &mut say);
        server.watches.answer(0, &mut say);
        for (by, number, mut players) in server.watches.ask_store() {
            players.retain(|who| server.has.iter().any(|player| name(*player) == *who));
            server.answers.push_back((by, number, players));
        }
        let mut found = Vec::new();
        if zone == 0 {
            found = self.search.advance(&self.map, Zone(0), say);
        }
        for (to, ask) in says {
            self.say(zone, to, Said::Ask(ask));
        }
        found
    }

    fn is_somewhere(&self, player: usize) -> bool {
        let mut servers = self.servers.iter();
        servers.any(|it| it.has.contains(&player) || it.parcels.contains_key(&player))
    }
}

/// Who is somewhere is found, however they move and whichever servers end, and
/// who is nowhere is not.
#[test]
fn who_wanders_is_found_and_who_is_nowhere_is_not() {
    const PLAYERS: usize = 6;
    let mut random = Random(0x5EED_2998);
    let (mut found, mut missing) = (0, 0);
    for _ in 0..300 {
        let mut world = World::new();
        // The last two are nowhere.
        for player in 0..PLAYERS - 2 {
            let zone = random.below(4);
            world.servers[zone].has.insert(player);
        }
        world.search.want((0..PLAYERS).map(name));
        for _ in 0..1500 {
            let zone = random.below(4);
            if !world.servers[zone].up {
                if random.below(4) == 0 {
                    world.start(zone);
                    if zone == 0 {
                        world.search.want((0..PLAYERS).map(name));
                    }
                }
                continue;
            }
            match random.below(12) {
                0..5 => world.hear(zone),
                5..8 => {
                    for (who, is_somewhere) in world.tick(zone) {
                        let player = who[1..].parse().unwrap();
                        assert_eq!(is_somewhere, world.is_somewhere(player), "{who}");
                        found += u32::from(is_somewhere);
                        missing += u32::from(!is_somewhere);
                        world.search.want([who]);
                    }
                }
                8 => {
                    let server = &mut world.servers[zone];
                    if let Some((by, number, has)) = server.answers.pop_front() {
                        let has = (random.below(5) > 0).then_some(has);
                        server.watches.hear_store(by, number, has);
                    }
                }
                9 | 10 => {
                    let server = &mut world.servers[zone];
                    let to = (zone + 1 + random.below(3)) % 4;
                    let mut there = server.has.iter().copied();
                    let stay = |player: &usize| !server.parcels.contains_key(player);
                    let Some(player) = there.rfind(stay) else {
                        continue;
                    };
                    server.has.remove(&player);
                    server.parcels.insert(player, to);
                    server.watches.saw(&name(player));
                    world.say(zone, to, Said::Parcel(player));
                }
                _ if random.below(20) == 0 => world.end(zone),
                _ => {}
            }
        }
    }
    assert!(found > 1000 && missing > 500, "{found} and {missing}");
}

/// Of a zone that rests nothing is asked, unless another has a newer map.
#[test]
fn a_newer_map_is_waited_for() {
    let map = ZoneMap::read(MAP).unwrap();
    let mut search = Search::default();
    (1..4).for_each(|zone| search.met(Zone(zone)));
    search.want(["ann".to_owned()]);
    let mut asked = Vec::new();
    assert!(search
        .advance(&map, Zone(0), |to, ask| asked.push((to, ask)))
        .is_empty());
    assert_eq!(asked.len(), 4);
    let number = 1;
    (0..4).for_each(|zone| search.hear(Zone(zone), &Ask::Watches { number }));
    assert!(search.advance(&map, Zone(0), |_, _| {}).is_empty());
    for zone in 0..4 {
        let had = Had {
            number,
            version: u64::from(zone == 3),
            players: Vec::new(),
        };
        search.hear(Zone(zone), &Ask::HadThese(had));
    }
    for _ in 0..3 {
        let ended = search.advance(&map, Zone(0), |_, _| panic!("not with this map"));
        assert!(ended.is_empty());
    }
}
