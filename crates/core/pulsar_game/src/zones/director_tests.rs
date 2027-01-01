//! Hours of a world whose players go where they like, whose servers end when
//! they like, and whose director is started anew now and then. `PULSAR_DIRECTOR_HOURS=24` for a day.

use super::super::directory::may_cut;
use super::super::map::FIRST;
use super::super::test_random::Random;
use super::super::ZoneMap;
use super::*;

const STEP: u64 = 500;

/// A server, as far as a director can tell.
struct Host {
    zone: Option<Zone>,
    has: bool,
    /// Until it has the store open, or gave it back.
    until: u64,
    gives_back: Option<bool>,
    version: u64,
    connected: bool,
}

struct Day {
    now: u64,
    director: Director,
    /// What the director keeps, and its map.
    kept: Directory,
    map: ZoneMap,
    hosts: BTreeMap<ServerId, Host>,
    /// Where the players are.
    players: Vec<[f64; 2]>,
    /// What each zone has: the players there, by their numbers.
    has: BTreeMap<Zone, Vec<usize>>,
    /// Which host has the store of a zone open.
    stores: BTreeMap<Zone, ServerId>,
    next: ServerId,
    most: usize,
    longest_without: u64,
    without_since: BTreeMap<Zone, u64>,
}

/// How many players one server can take.
const FULL: f32 = 40.0;

impl Day {
    fn new(players: usize) -> Self {
        let kept = Directory::new("w".into(), 50.0);
        let mut day = Self {
            now: 1_000,
            director: Director::new(kept.clone(), Rules::default(), 1_000),
            map: kept.map().unwrap(),
            kept,
            hosts: BTreeMap::new(),
            players: vec![[0.0; 2]; players],
            has: BTreeMap::from([(FIRST, (0..players).collect())]),
            stores: BTreeMap::new(),
            next: 1,
            most: 0,
            longest_without: 0,
            without_since: BTreeMap::new(),
        };
        (0..40).for_each(|_| day.add_host());
        day
    }

    fn add_host(&mut self) {
        let host = Host {
            zone: None,
            has: false,
            until: 0,
            gives_back: None,
            version: 0,
            connected: false,
        };
        self.hosts.insert(self.next, host);
        self.next += 1;
    }

    fn end_host(&mut self, id: ServerId) {
        self.hosts.remove(&id);
        self.stores.retain(|_, host| *host != id);
        self.director.lost(id);
    }

    fn end_director(&mut self) {
        self.director = Director::new(self.kept.clone(), Rules::default(), self.now);
        for host in self.hosts.values_mut() {
            host.connected = false;
        }
    }

    fn talk(&mut self, random: &mut Random) {
        let ids: Vec<ServerId> = self.hosts.keys().copied().collect();
        for id in ids {
            let host = self.hosts.get_mut(&id).unwrap();
            if !host.connected {
                if random.below(4) == 0 {
                    host.connected = true;
                    let hello = ServerSays::Hello {
                        address: format!("host-{id}"),
                        zone: host.zone.map(|zone| zone.0),
                        has: host.has,
                    };
                    self.director.hear(id, hello, self.now);
                }
                continue;
            }
            let Some(zone) = host.zone else {
                continue;
            };
            if self.now < host.until {
                continue;
            }
            if let Some(empty) = host.gives_back.take() {
                let nothing = self.has.get(&zone).is_none_or(Vec::is_empty);
                if empty && !nothing {
                    self.director.hear(id, ServerSays::Stays, self.now);
                    continue;
                }
                if self.stores.get(&zone) == Some(&id) {
                    self.stores.remove(&zone);
                }
                (host.zone, host.has) = (None, false);
                let why = String::new();
                self.director.hear(id, ServerSays::Rests { why }, self.now);
            } else if !host.has {
                // One writer: it waits while another has it.
                if *self.stores.entry(zone).or_insert(id) == id {
                    host.has = true;
                    self.director.hear(id, ServerSays::Has(zone.0), self.now);
                }
            } else if self.now % 1_000 < STEP {
                let has = self.has.entry(zone).or_default();
                let area = self.map.area(zone);
                // In the middle of the longer side, if both parts are wide.
                let mut line = None;
                for (axis, x) in [(0, true), (1, false)] {
                    let mut all: Vec<f64> = has.iter().map(|it| self.players[*it][axis]).collect();
                    all.sort_unstable_by(f64::total_cmp);
                    let (Some(first), Some(last)) = (all.first(), all.last()) else {
                        continue;
                    };
                    let (wide, middle) = (last - first, all[all.len() / 2]);
                    if may_cut(&area, x, 50.0).contains(&middle)
                        && line.is_none_or(|(most, _)| wide > most)
                    {
                        line = Some((wide, (x, middle, true)));
                    }
                }
                let report = Report {
                    zone: zone.0,
                    version: host.version,
                    load: has.len() as f32 / FULL,
                    players: has.len() as u32,
                    objects: 0,
                    waits_for: Vec::new(),
                    empty: has.is_empty(),
                    logs_wait: false,
                    line: line.map(|(_, line)| line),
                    ..Report::default()
                };
                self.director.hear(id, ServerSays::Report(report), self.now);
            }
        }
    }

    fn listen(&mut self, random: &mut Random) {
        self.director.step(self.now);
        let (text, says) = self.director.take_says();
        if let Some(text) = text {
            self.kept = Directory::read(&text).unwrap();
            self.map = self.kept.map().unwrap();
        }
        let version = self.kept.version();
        for host in self.hosts.values_mut().filter(|host| host.connected) {
            host.version = version;
        }
        for (id, says) in says {
            let Some(host) = self.hosts.get_mut(&id).filter(|host| host.connected) else {
                continue;
            };
            host.until = self.now + random.below(1_000) as u64;
            match says {
                DirectorSays::Directory(text) => {
                    host.version = Directory::read(&text).unwrap().version();
                }
                DirectorSays::Take(zone) => {
                    assert_eq!(host.zone, None, "it has one");
                    host.zone = Some(Zone(zone));
                }
                DirectorSays::GiveBack { empty } => host.gives_back = Some(empty),
                DirectorSays::Stop => self.end_host(id),
            }
        }
    }

    /// Whoever is not where they should be goes there, if both have a server.
    fn move_on(&mut self) {
        let map = &self.map;
        let up: Vec<Zone> = self.stores.keys().copied().collect();
        let mut arrive: Vec<(Zone, usize)> = Vec::new();
        for zone in &up {
            let Some(has) = self.has.get_mut(zone) else {
                continue;
            };
            has.retain(|player| {
                let [x, z] = self.players[*player];
                let to = map.at([x, 0.0, z]);
                let goes = to != *zone && up.contains(&to);
                if goes {
                    arrive.push((to, *player));
                }
                !goes
            });
        }
        for (zone, player) in arrive {
            self.has.entry(zone).or_default().push(player);
        }
    }

    fn check(&mut self) {
        for (zone, state) in self.kept.zones() {
            let has = self.has.get(&zone).map_or(0, Vec::len);
            assert_eq!(state == State::Has, self.map.has_ground(zone));
            assert!(
                state != State::Rests || has == 0,
                "{zone:?} rests with {has}"
            );
            if state == State::Has && !self.stores.contains_key(&zone) {
                let since = *self.without_since.entry(zone).or_insert(self.now);
                self.longest_without = self.longest_without.max(self.now - since);
            } else {
                self.without_since.remove(&zone);
            }
        }
        let zones = self.kept.zones();
        let zones = zones.filter(|(_, state)| *state == State::Has).count();
        self.most = self.most.max(zones);
    }

    fn pass(&mut self, random: &mut Random) {
        self.now += STEP;
        self.talk(random);
        self.listen(random);
        if self.now.is_multiple_of(2_000) {
            self.move_on();
        }
        self.check();
    }

    fn walk(&mut self, to: [f64; 2], wide: f64, random: &mut Random) {
        for at in &mut self.players {
            for axis in 0..2 {
                let spread = (random.below(2_000) as f64 / 1_000.0 - 1.0) * wide;
                let way = to[axis] + spread - at[axis];
                at[axis] += way.clamp(-12.0, 12.0);
            }
        }
    }
}

#[test]
fn hours_of_splits_merges_and_failures() {
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let mut day = Day::new(600);
    let (mut to, mut wide) = ([0.0; 2], 2_000.0);
    // Half a second at a time.
    let hours = std::env::var("PULSAR_DIRECTOR_HOURS");
    let hours: usize = hours.map_or(3, |hours| hours.parse().unwrap());
    for step in 0..hours * 3_600 * 2 {
        if step % 7_200 == 0 {
            to = [0; 2].map(|_| random.below(6_000) as f64 - 3_000.0);
            wide = [100.0, 1_000.0, 4_000.0][random.below(3)];
        }
        if step % 4 == 0 {
            day.walk(to, wide, &mut random);
        }
        match random.below(4_000) {
            0..=1 => {
                let ids: Vec<ServerId> = day.hosts.keys().copied().collect();
                day.end_host(ids[random.below(ids.len())]);
                day.add_host();
            }
            2 => day.end_director(),
            3 => {
                let ids: Vec<ServerId> = day.hosts.keys().copied().collect();
                let id = ids[random.below(ids.len())];
                if day.hosts[&id].connected {
                    day.director.hear(id, ServerSays::Leaves, day.now);
                    day.add_host();
                }
            }
            4..=5 => {
                // It does not hear of the director for a while.
                let ids: Vec<ServerId> = day.hosts.keys().copied().collect();
                let id = ids[random.below(ids.len())];
                day.hosts.get_mut(&id).unwrap().connected = false;
                day.director.lost(id);
            }
            _ => {}
        }
        day.pass(&mut random);
    }
    println!(
        "{} zones at most, longest without a server {} ms, version {}",
        day.most,
        day.longest_without,
        day.kept.version()
    );
    assert!(day.most >= 12, "{}", day.most);
    assert!(day.longest_without < 10_000, "{}", day.longest_without);

    // Everybody goes home: one zone is left.
    day.players.truncate(10);
    day.has
        .values_mut()
        .for_each(|has| has.retain(|it| *it < 10));
    for _ in 0..2 * 3_600 {
        day.pass(&mut random);
    }
    let left: Vec<Zone> = day
        .kept
        .map()
        .unwrap()
        .zones()
        .filter(|zone| day.kept.state(*zone) != State::Rests)
        .collect();
    assert_eq!(left, [FIRST]);
}

#[test]
fn a_spare_takes_the_zone_of_one_that_stops() {
    let mut random = Random(5);
    let mut day = Day::new(10);
    (0..20).for_each(|_| day.pass(&mut random));
    let first = day.stores[&FIRST];
    day.director.hear(first, ServerSays::Leaves, day.now);
    (0..20).for_each(|_| day.pass(&mut random));
    assert!(!day.hosts.contains_key(&first), "it was told to stop");
    assert_ne!(day.stores[&FIRST], first);
}

/// Its logs keep a zone from resting, and nothing else: when its server ends,
/// the next one takes it at once.
#[test]
fn a_zone_whose_logs_wait_does_not_rest_and_gets_a_server() {
    let mut directory = Directory::new("w".into(), 50.0);
    let bare = directory.wake().unwrap();
    let mut director = Director::new(directory, Rules::default(), 0);
    let mut now = GATHER;
    for (id, zone) in [(1, Some(FIRST)), (2, Some(bare)), (3, None)] {
        let hello = ServerSays::Hello {
            address: format!("host-{id}"),
            zone: zone.map(|zone| zone.0),
            has: zone.is_some(),
        };
        director.hear(id, hello, now);
    }
    let mut step = |director: &mut Director, id: ServerId, logs_wait: bool| {
        now += STEP;
        for (id, zone) in [(1, FIRST), (id, bare)] {
            let report = Report {
                zone: zone.0,
                version: director.directory().version(),
                empty: zone == bare && !logs_wait,
                logs_wait: zone == bare && logs_wait,
                ..Report::default()
            };
            director.hear(id, ServerSays::Report(report), now);
        }
        director.step(now);
        director.take_says().1
    };
    let told =
        |says: &[(ServerId, DirectorSays)], id, what: DirectorSays| says.contains(&(id, what));
    let rest = DirectorSays::GiveBack { empty: true };
    for _ in 0..100 {
        assert!(!told(&step(&mut director, 2, true), 2, rest.clone()));
    }
    let waits: Vec<_> = director.status().1.iter().map(|it| it.logs_wait).collect();
    assert_eq!(waits, [false, true]);

    director.lost(2);
    let says = step(&mut director, 2, true);
    assert!(told(&says, 3, DirectorSays::Take(bare.0)), "{says:?}");
    director.hear(3, ServerSays::Has(bare.0), 0);
    assert!(told(&step(&mut director, 3, false), 3, rest));
}
