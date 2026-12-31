//! Servers of a few zones, their stores and the wires between them, all of
//! which fail at any moment. The things are numbers.

use std::collections::BTreeSet;

use super::super::directory::Directory;
use super::super::test_random::Random;
use super::*;

const ZONES: usize = 4;
const THINGS: u32 = 300;

/// What the store of a zone has, written as one.
#[derive(Clone, Default)]
struct Disk {
    things: BTreeSet<u32>,
    kept: Kept,
}

impl Disk {
    fn write(&mut self, things: BTreeSet<u32>, cut: MovesCut) {
        self.things = things;
        self.kept.own = cut.own;
        self.kept.known = cut.known;
        self.kept.parcels.extend(cut.parcels);
        for done in cut.done {
            self.kept.parcels.remove(&done);
        }
    }
}

struct Server {
    things: BTreeSet<u32>,
    moves: Moves,
    /// Handed to the store and not written.
    writing: Option<(BTreeSet<u32>, MovesCut)>,
}

struct World {
    map: Arc<ZoneMap>,
    disks: Vec<Disk>,
    servers: Vec<Option<Server>>,
    /// What is on its way from one to the other; `None`: they do not talk.
    wires: BTreeMap<(usize, usize), Option<VecDeque<Word>>>,
    lives: u64,
    moved: u64,
}

fn map() -> Arc<ZoneMap> {
    let text = r#"{ "zones": { "a": "", "b": "", "c": "", "d": "" },
        "ground": { "x": 0,
            "below": { "z": 0, "below": "a", "above": "b" },
            "above": { "z": 0, "below": "c", "above": "d" } } }"#;
    Arc::new(ZoneMap::read(text).unwrap())
}

fn packed(things: &[u32]) -> Arc<[u8]> {
    things
        .iter()
        .flat_map(|thing| thing.to_le_bytes())
        .collect()
}

fn unpacked(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    let four = bytes.chunks_exact(4);
    four.map(|four| u32::from_le_bytes(four.try_into().unwrap()))
}

impl World {
    fn new() -> Self {
        let mut world = Self {
            map: map(),
            disks: vec![Disk::default(); ZONES],
            servers: (0..ZONES).map(|_| None).collect(),
            wires: BTreeMap::new(),
            lives: 0,
            moved: 0,
        };
        for zone in 0..ZONES {
            world.start(zone);
        }
        for thing in 0..THINGS {
            let server = world.servers[thing as usize % ZONES].as_mut().unwrap();
            server.things.insert(thing);
        }
        for zone in 0..ZONES {
            world.cut(zone);
            world.written(zone);
        }
        world
    }

    fn start(&mut self, zone: usize) {
        self.lives += 1;
        let disk = &self.disks[zone];
        let known = (disk.kept != Kept::default()).then(|| disk.kept.clone());
        let me = Zone(zone as u16);
        let moves = Moves::new(&self.map, me, known, self.lives).unwrap();
        self.servers[zone] = Some(Server {
            things: disk.things.clone(),
            moves,
            writing: None,
        });
    }

    fn kill(&mut self, zone: usize) {
        self.servers[zone] = None;
        for other in 0..ZONES {
            self.cut_wire(zone, other);
        }
    }

    fn cut_wire(&mut self, a: usize, b: usize) {
        for (from, to) in [(a, b), (b, a)] {
            if self.wires.remove(&(from, to)).is_some() {
                if let Some(server) = &mut self.servers[from] {
                    server.moves.lost(Zone(to as u16));
                }
            }
        }
    }

    fn connect(&mut self, a: usize, b: usize) {
        let up = |zone: usize| self.servers[zone].is_some();
        if a == b || !up(a) || !up(b) || self.wires.contains_key(&(a, b)) {
            return;
        }
        for (from, to) in [(a, b), (b, a)] {
            let server = self.servers[from].as_mut().unwrap();
            let hello = server.moves.met(Zone(to as u16)).unwrap();
            self.wires.insert((from, to), Some(VecDeque::from([hello])));
        }
    }

    /// Some of the things of `zone` go to `to`, and the world without them is
    /// handed to the store.
    fn depart(&mut self, zone: usize, to: usize, many: usize) {
        let Some(server) = &mut self.servers[zone] else {
            return;
        };
        if server.writing.is_some() || zone == to {
            return;
        }
        let going: Vec<u32> = server.things.iter().copied().take(many).collect();
        if !going.is_empty() {
            server.things.retain(|thing| !going.contains(thing));
            server.moves.send(Zone(to as u16), packed(&going));
            self.moved += going.len() as u64;
        }
        self.cut(zone);
    }

    fn cut(&mut self, zone: usize) {
        if let Some(server) = &mut self.servers[zone] {
            if server.writing.is_none() {
                server.writing = Some((server.things.clone(), server.moves.cut()));
            }
        }
    }

    fn written(&mut self, zone: usize) {
        let Some(server) = &mut self.servers[zone] else {
            return;
        };
        if let Some((things, cut)) = server.writing.take() {
            self.disks[zone].write(things, cut);
            server.moves.kept();
        }
    }

    fn talk(&mut self, zone: usize) {
        let Some(server) = &mut self.servers[zone] else {
            return;
        };
        let wires = &mut self.wires;
        server.moves.say(|to, word| {
            if let Some(Some(wire)) = wires.get_mut(&(zone, usize::from(to.0))) {
                wire.push_back(word);
            }
        });
    }

    fn deliver(&mut self, from: usize, to: usize) {
        let wire = self.wires.get_mut(&(from, to)).and_then(Option::as_mut);
        let Some(word) = wire.and_then(VecDeque::pop_front) else {
            return;
        };
        let server = self.servers[to].as_mut().unwrap();
        if let Some((_, bytes)) = server.moves.hear(Zone(from as u16), word).unwrap() {
            for thing in unpacked(&bytes) {
                assert!(server.things.insert(thing), "{thing} came twice");
            }
        }
    }

    /// Whoever goes on from the store of `zone` sends nothing to a zone that its
    /// server does not wait for: that one may rest.
    fn check_waits(&self, zone: usize) {
        let Some(server) = &self.servers[zone] else {
            return;
        };
        let waits = server.moves.waits_for();
        let parcels = &self.disks[zone].kept.parcels;
        for (to, number) in parcels.keys() {
            let to = self.map.named(to).unwrap();
            assert!(waits.contains(&to), "{number} would go to {to:?} again");
        }
        assert!(parcels.len() <= server.moves.waiting());
    }

    /// Where the stores have everything, if every server ended now.
    fn check(&self) {
        let mut found = vec![0; THINGS as usize];
        for (zone, disk) in self.disks.iter().enumerate() {
            for thing in &disk.things {
                found[*thing as usize] += 1;
            }
            let name = self.map.name(Zone(zone as u16));
            for ((to, number), bytes) in &disk.kept.parcels {
                let to = usize::from(self.map.named(to).unwrap().0);
                let known = self.disks[to].kept.known.get(name);
                if known.is_none_or(|known| *number > known.came) {
                    unpacked(bytes).for_each(|thing| found[thing as usize] += 1);
                }
            }
        }
        assert!(found.iter().all(|count| *count == 1), "{found:?}");
    }

    fn happen(&mut self, random: &mut Random) {
        let (a, b) = (random.below(ZONES), random.below(ZONES));
        match random.below(1000) {
            0..=1 => {
                self.kill(a);
                self.check();
            }
            2..=9 if self.servers[a].is_none() => self.start(a),
            10..=13 => self.cut_wire(a, b),
            14..=99 => self.connect(a, b),
            100..=249 => self.depart(a, b, 1 + random.below(20)),
            250..=299 => self.cut(a),
            300..=499 => self.written(a),
            500..=699 => self.talk(a),
            _ => self.deliver(a, b),
        }
        self.check_waits(a);
        self.check_waits(b);
    }

    /// Let everything arrive, and count.
    fn settle(&mut self) {
        for zone in 0..ZONES {
            if self.servers[zone].is_none() {
                self.start(zone);
            }
        }
        for _ in 0..8 {
            for a in 0..ZONES {
                for b in 0..ZONES {
                    self.connect(a, b);
                }
            }
            for a in 0..ZONES {
                self.written(a);
                self.cut(a);
                self.written(a);
                self.talk(a);
            }
            for a in 0..ZONES {
                for b in 0..ZONES {
                    while self
                        .wires
                        .get(&(a, b))
                        .is_some_and(|w| w.iter().flatten().count() > 0)
                    {
                        self.deliver(a, b);
                    }
                }
            }
        }
        self.check();
        let servers: Vec<&Server> = self.servers.iter().flatten().collect();
        let mut all: Vec<u32> = servers
            .iter()
            .flat_map(|s| s.things.iter().copied())
            .collect();
        all.sort_unstable();
        assert_eq!(all, (0..THINGS).collect::<Vec<_>>());
        assert!(servers
            .iter()
            .all(|s| s.moves.waiting() == 0 && !s.moves.wants_cut()));
    }
}

#[test]
fn a_million_moves_lose_and_double_nothing() {
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let mut world = World::new();
    let mut settled = 0;
    while world.moved < 1_000_000 {
        world.happen(&mut random);
        if world.moved / 50_000 > settled {
            settled = world.moved / 50_000;
            world.settle();
        }
    }
    world.settle();
}

#[test]
fn a_zone_that_begins_anew_takes_what_comes_and_drops_nothing() {
    let mut world = World::new();
    let mut random = Random(7);
    for _ in 0..20_000 {
        world.happen(&mut random);
    }
    world.settle();
    // The store of `a` is lost, and `a` begins with nothing.
    world.kill(0);
    let lost = std::mem::take(&mut world.disks[0]).things;
    world.start(0);
    world.servers[0].as_mut().unwrap().things.clone_from(&lost);
    world.cut(0);
    world.written(0);
    // The first it sends is not taken for one that came before.
    world.depart(0, 1, 5);
    world.written(0);
    world.settle();
    world.depart(1, 0, 40);
    world.written(1);
    world.settle();
    for _ in 0..20_000 {
        world.happen(&mut random);
    }
    world.settle();
}

#[test]
fn a_store_is_one_zones() {
    let map = map();
    let begin = |me: u16, kept| Moves::new(&map, Zone(me), kept, 1);
    let own = begin(1, None).unwrap().own.clone();
    let kept = Kept {
        own,
        ..Kept::default()
    };
    assert!(begin(1, Some(kept.clone())).is_ok());
    assert!(matches!(
        begin(0, Some(kept.clone())),
        Err(ZoneError::OtherZone { .. })
    ));
    // One that was written before stores said how the level is divided.
    let mut own = serde_json::to_value(&kept.own).unwrap();
    own.as_object_mut().unwrap().remove("division").unwrap();
    let mut old = kept.clone();
    old.own = serde_json::from_value(own).unwrap();
    assert_eq!(begin(1, Some(old)).err(), Some(ZoneError::OtherDivision));
    let mut other = kept;
    other.own.ground = "elsewhere".into();
    assert_eq!(begin(1, Some(other)).err(), Some(ZoneError::OtherGround));
    let mut moves = begin(0, None).unwrap();
    moves.met(Zone(1));
    let hello = Word::Hello {
        ground: "elsewhere".into(),
        life: 2,
        yours: 1,
        kept: 0,
        again: false,
    };
    assert_eq!(moves.hear(Zone(1), hello), Err(ZoneError::OtherGround));
}

#[test]
fn what_a_zone_says_before_it_is_in_the_map_is_not_lost() {
    let mut directory = Directory::new("w".into(), 50.0);
    let old = directory.map().unwrap();
    directory.wake().unwrap();
    let new = directory.map().unwrap();
    let (a, b) = (Zone(0), Zone(1));
    let mut one = Moves::new(&old, a, None, 1).unwrap();
    let mut other = Moves::new(&new, b, None, 2).unwrap();
    other.send(a, packed(&[7]));
    other.cut();
    other.kept();

    let hello = other.met(a).unwrap();
    assert_eq!(one.met(b), None);
    assert_eq!(one.hear(b, hello), Ok(None));
    assert!(one.set_map(&old).is_empty());
    let mut answers = Vec::new();
    let mut came = Vec::new();
    for (zone, heard) in one.set_map(&new) {
        match heard {
            Heard::Met => answers.extend(one.met(zone)),
            Heard::Word(word) => came.extend(one.hear(zone, word).unwrap().map(|(_, bytes)| bytes)),
            Heard::Lost => {}
        }
    }
    for word in answers {
        assert_eq!(other.hear(a, word), Ok(None));
    }
    let mut said = Vec::new();
    other.say(|_, word| said.push(word));
    for word in said {
        came.extend(one.hear(b, word).unwrap().map(|(_, bytes)| bytes));
    }
    assert_eq!(came, [packed(&[7])]);
}

/// Two servers that meet for the first time while one of them writes a cut:
/// what goes with that cut is sent when it is written, not with the next one.
#[test]
fn what_goes_is_sent_when_the_other_greets_during_the_cut() {
    let map = map();
    let mut here = Moves::new(&map, Zone(0), None, 1).unwrap();
    let mut there = Moves::new(&map, Zone(1), None, 2).unwrap();
    here.met(Zone(1));
    let hello = there.met(Zone(0)).unwrap();
    here.send(Zone(1), packed(&[7]));
    here.cut();
    here.hear(Zone(1), hello).unwrap();
    let mut said = Vec::new();
    here.say(|zone, word| said.push((zone, word)));
    assert!(said.is_empty(), "the store does not have it yet");
    here.kept();
    here.say(|zone, word| said.push((zone, word)));
    let (number, bytes) = (1, packed(&[7]));
    assert_eq!(said, [(Zone(1), Word::Parcel { number, bytes })]);
}

/// A zone rests when no other waits for it. One that waited for it and crashed
/// after that would send once more what had arrived, to nobody, and as long as it
/// waits it can't rest itself.
#[test]
fn a_zone_is_waited_for_until_the_store_has_that_all_arrived() {
    let map = map();
    let mut here = Moves::new(&map, Zone(0), None, 1).unwrap();
    let mut there = Moves::new(&map, Zone(1), None, 2).unwrap();
    here.met(Zone(1));
    here.hear(Zone(1), there.met(Zone(0)).unwrap()).unwrap();
    here.send(Zone(1), packed(&[7]));
    here.cut();
    here.kept();
    assert_eq!((here.waits_for(), here.waiting()), (vec![Zone(1)], 1));

    here.hear(Zone(1), Word::Kept { number: 1 }).unwrap();
    assert_eq!((here.waits_for(), here.waiting()), (vec![Zone(1)], 1));
    let done = [("b".to_owned(), 1)];
    assert_eq!(here.cut().done, done);
    assert_eq!((here.waits_for(), here.waiting()), (vec![Zone(1)], 1));
    // That cut failed: the next one has it too.
    assert_eq!(here.cut().done, done);
    here.kept();
    assert_eq!((here.waits_for(), here.waiting()), (vec![], 0));
    assert!(here.cut().done.is_empty());
}

/// A server that cannot read what comes does not say it has it: the other one
/// keeps that and all that goes there after it, until one comes that can.
#[test]
fn what_cannot_be_read_stays_where_it_was() {
    let map = map();
    let mut here = Moves::new(&map, Zone(0), None, 1).unwrap();
    let mut there = Moves::new(&map, Zone(1), None, 2).unwrap();
    let meet = |here: &mut Moves, there: &mut Moves| {
        let (ours, theirs) = (here.met(Zone(1)).unwrap(), there.met(Zone(0)).unwrap());
        here.hear(Zone(1), theirs).unwrap();
        there.hear(Zone(0), ours).unwrap();
    };
    let say = |from: &mut Moves| {
        let mut said = Vec::new();
        from.say(|_, word| said.push(word));
        said
    };
    meet(&mut here, &mut there);
    for thing in [7, 8, 9] {
        here.send(Zone(1), packed(&[thing]));
    }
    here.cut();
    here.kept();
    let mut said = say(&mut here).into_iter();
    // The first is read, the second is not, and the third is not looked at.
    let first = there.hear(Zone(0), said.next().unwrap()).unwrap();
    assert_eq!(first, Some((1, packed(&[7]))));
    let second = there.hear(Zone(0), said.next().unwrap()).unwrap();
    assert_eq!(second, Some((2, packed(&[8]))));
    there.cannot_read(Zone(0), 2);
    assert_eq!(there.hear(Zone(0), said.next().unwrap()), Ok(None));
    let store = there.cut();
    there.kept();
    for word in say(&mut there) {
        assert_eq!(word, Word::Kept { number: 1 });
        here.hear(Zone(1), word).unwrap();
    }
    let on_their_way: Vec<&[u8]> = here.parcels().collect();
    assert_eq!(on_their_way, [&*packed(&[8]), &*packed(&[9])]);

    // One that can read it goes on from that store.
    here.lost(Zone(1));
    let kept = Kept {
        own: store.own,
        known: store.known,
        ..Kept::default()
    };
    let mut there = Moves::new(&map, Zone(1), Some(kept), 3).unwrap();
    meet(&mut here, &mut there);
    let came = say(&mut here).into_iter();
    let came: Vec<Came> = came
        .filter_map(|word| there.hear(Zone(0), word).unwrap())
        .collect();
    assert_eq!(came, [(2, packed(&[8])), (3, packed(&[9]))]);
}

/// A zone that is gone takes nothing for long: what waits for it has a limit,
/// and all of it arrives when it is back.
#[test]
fn a_zone_that_is_gone_is_full_until_it_takes_what_waits() {
    let map = map();
    let mut here = Moves::new(&map, Zone(0), None, 1).unwrap();
    let mut there = Moves::new(&map, Zone(1), None, 2).unwrap();
    for thing in 0..3 {
        assert!(here.full_from(3, usize::MAX).is_empty());
        here.send(Zone(1), packed(&[thing]));
    }
    let only = BTreeSet::from([Zone(1)]);
    assert_eq!(here.full_from(3, usize::MAX), only, "by number");
    assert_eq!(here.full_from(usize::MAX, 12), only, "by size");
    assert!(here.full_from(4, 13).is_empty());
    let backlog = here.backlog();
    assert_eq!((backlog.parcels, backlog.bytes), (3, 12));

    here.cut();
    here.kept();
    here.met(Zone(1));
    here.hear(Zone(1), there.met(Zone(0)).unwrap()).unwrap();
    let mut said = Vec::new();
    here.say(|_, word| said.push(word));
    let came = said.into_iter().filter_map(|word| {
        let came = there.hear(Zone(0), word).unwrap();
        came.map(|(number, _)| number)
    });
    assert_eq!(came.collect::<Vec<_>>(), [1, 2, 3]);
    here.hear(Zone(1), Word::Kept { number: 3 }).unwrap();
    assert!(here.full_from(1, 1).is_empty(), "there is room again");
    assert_eq!(here.backlog(), Backlog::default());

    there.cannot_read(Zone(0), 3);
    assert_eq!(there.backlog().unread, 1);
}
