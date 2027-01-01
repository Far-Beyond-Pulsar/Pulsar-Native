//! Servers with copies of two logs, a gateway that listens, their stores and
//! the wires between them, all of which fail at any moment. The entries are
//! numbers.

use std::collections::VecDeque;

use super::*;
use crate::zones::test_random::Random;

/// The servers of zones, which write.
const ZONES: usize = 4;
/// The last one is a gateway.
const ALL: usize = ZONES + 1;
const LOGS: [&str; 2] = ["ground", "rocks"];
const PIECE: usize = 3;

/// An entry: its place in the order of all, and what it says.
type Entry = (u32, u32);

/// A copy of a log.
#[derive(Clone, Default)]
struct Copy {
    by_author: BTreeMap<u32, Vec<Entry>>,
    heads: Arc<Heads>,
}

impl Copy {
    fn put(&mut self, author: u32, entry: Entry) {
        let entries = self.by_author.entry(author).or_default();
        entries.push(entry);
        let count = entries.len() as u32;
        Arc::make_mut(&mut self.heads).set(author, count);
    }

    /// All of it in the order that counts.
    fn all(&self) -> Vec<(u32, u32, u32)> {
        let of = |(author, entries): (&u32, &Vec<Entry>)| {
            let author = *author;
            let named = move |(order, value): &Entry| (*order, author, *value);
            entries.iter().map(named).collect::<Vec<_>>()
        };
        let mut all: Vec<_> = self.by_author.iter().flat_map(of).collect();
        all.sort_unstable();
        all
    }

    fn since(&self, from: &Heads, say: &mut dyn FnMut(Entries)) {
        for (author, entries) in &self.by_author {
            let first = from.of(*author) as usize;
            for (n, piece) in entries[first.min(entries.len())..]
                .chunks(PIECE)
                .enumerate()
            {
                let words = piece.iter().flat_map(|(order, value)| [*order, *value]);
                say(Entries {
                    author: *author,
                    first: (first + n * PIECE + 1) as u32,
                    count: piece.len() as u32,
                    bytes: words.flat_map(u32::to_le_bytes).collect(),
                });
            }
        }
    }

    fn hear(&mut self, all: &[Entries]) {
        for entries in all {
            let known = entries.known_to(&self.heads).expect("it goes on") as usize;
            let words = entries.bytes.as_chunks::<4>().0;
            let words: Vec<u32> = words.iter().map(|word| u32::from_le_bytes(*word)).collect();
            assert_eq!(words.len(), entries.count as usize * 2);
            for entry in words.chunks_exact(2).skip(known) {
                self.put(entries.author, (entry[0], entry[1]));
            }
        }
    }
}

type Copies = BTreeMap<Name, Copy>;

struct Copied<'a>(&'a Copies);

impl Shelf for Copied<'_> {
    fn look(&mut self, here: &mut dyn FnMut(&Name, Here)) {
        for (name, copy) in self.0 {
            let heads = Arc::clone(&copy.heads);
            here(name, Here { base: 1, heads });
        }
    }

    fn digest(&self, name: &Name) -> u64 {
        let all = self.0[name].all().into_iter();
        all.fold(0, |hash, (order, author, value)| {
            let words = [order, author, value].into_iter();
            words.fold(hash, |hash: u64, word| {
                (hash ^ u64::from(word)).wrapping_mul(0x100_0000_01b3)
            })
        })
    }

    fn since(&self, name: &Name, from: &Heads, say: &mut dyn FnMut(Entries)) {
        self.0[name].since(from, say);
    }
}

struct Server {
    author: u32,
    copies: Copies,
    rules: Rules<usize>,
    /// Handed to the store and not written.
    writing: Option<Copies>,
}

struct World {
    disks: Vec<Copies>,
    servers: Vec<Option<Server>>,
    /// What is on its way from one to the other; none: they do not talk.
    wires: BTreeMap<(usize, usize), VecDeque<Says>>,
    /// Pairs that never reach each other.
    apart: Vec<(usize, usize)>,
    authors: u32,
    written: u32,
    now: u64,
    /// Entries that were said, one by one.
    said: u64,
}

fn empty() -> Copies {
    let names = LOGS.iter().map(|object| Name {
        object: object.to_string(),
        class: "Log".into(),
        nth: 0,
    });
    names.map(|name| (name, Copy::default())).collect()
}

impl World {
    fn new() -> Self {
        let mut world = Self {
            disks: vec![empty(); ALL],
            servers: (0..ALL).map(|_| None).collect(),
            wires: BTreeMap::new(),
            apart: Vec::new(),
            authors: 0,
            written: 0,
            now: 0,
            said: 0,
        };
        (0..ALL).for_each(|server| world.start(server));
        world
    }

    fn start(&mut self, server: usize) {
        self.authors += 1;
        self.servers[server] = Some(Server {
            author: self.authors,
            copies: self.disks[server].clone(),
            rules: if server == ZONES {
                Rules::listener()
            } else {
                Rules::default()
            },
            writing: None,
        });
    }

    fn kill(&mut self, server: usize) {
        self.servers[server] = None;
        (0..ALL).for_each(|other| self.cut_wire(server, other));
    }

    fn cut_wire(&mut self, a: usize, b: usize) {
        for (from, to) in [(a, b), (b, a)] {
            if self.wires.remove(&(from, to)).is_some() {
                if let Some(server) = &mut self.servers[from] {
                    server.rules.lost(to);
                }
            }
        }
    }

    fn connect(&mut self, a: usize, b: usize) {
        let up = |server: usize| self.servers[server].is_some();
        let apart = self.apart.contains(&(a.min(b), a.max(b)));
        if a == b || apart || !up(a) || !up(b) || self.wires.contains_key(&(a, b)) {
            return;
        }
        for pair in [(a, b), (b, a)] {
            self.wires.insert(pair, VecDeque::from([Says::Hello]));
        }
    }

    /// The server writes something, somewhere in the order of what it knows.
    fn write(&mut self, server: usize, log: usize, many: usize) {
        let Some(server) = self.servers[server..].first_mut().and_then(Option::as_mut) else {
            return;
        };
        let copy = server.copies.values_mut().nth(log).unwrap();
        for _ in 0..many {
            let last = copy.all().last().map_or(0, |(order, ..)| *order);
            self.written += 1;
            copy.put(server.author, (last + 1, self.written));
        }
    }

    fn tick(&mut self, zone: usize, words: usize) {
        let Some(server) = &mut self.servers[zone] else {
            return;
        };
        let mut sent = Vec::new();
        let mut say = |to, says| sent.push((to, says));
        let rules = &mut server.rules;
        rules.look(&mut Copied(&server.copies), self.now, &mut say);
        for from in 0..ALL {
            let Some(wire) = self.wires.get_mut(&(from, zone)) else {
                continue;
            };
            for says in wire.drain(..words.min(wire.len())).collect::<Vec<_>>() {
                if let Says::Heads { log, stored, .. } = &says {
                    // As long as it runs, its store has no less.
                    assert!(self.disks[from][log].heads.covers(stored));
                }
                rules.hear(from, says, &Copied(&server.copies), self.now, &mut say);
            }
        }
        for (name, came) in rules.came() {
            let copy = server.copies.get_mut(&name).unwrap();
            copy.hear(&came);
            rules.took(&name, Some(&came));
        }
        for (to, says) in sent {
            if let Says::Entries { entries, .. } = &says {
                self.said += u64::from(entries.count);
            }
            if zone == ZONES {
                assert!(!matches!(says, Says::Heads { .. }), "{says:?}");
            }
            if let Some(wire) = self.wires.get_mut(&(zone, to)) {
                wire.push_back(says);
            }
        }
    }

    /// Whether a zone may rest as far as its logs go: the first one has them.
    fn may_rest(&self, zone: usize) -> bool {
        let Some(server) = &self.servers[zone] else {
            return false;
        };
        let mut logs = server.copies.iter();
        logs.all(|(name, copy)| server.rules.is_stored_by(0, name, &copy.heads))
    }

    fn cut(&mut self, server: usize) {
        // A gateway has no store.
        if let Some(server) = self.servers[..ZONES]
            .get_mut(server)
            .and_then(Option::as_mut)
        {
            if server.writing.is_none() {
                server.writing = Some(server.copies.clone());
                server.rules.cut();
            }
        }
    }

    fn written(&mut self, server: usize) {
        if let Some(running) = &mut self.servers[server] {
            if let Some(copies) = running.writing.take() {
                self.disks[server] = copies;
                running.rules.kept();
            }
        }
    }

    fn happen(&mut self, random: &mut Random) {
        self.now += random.below(20_000) as u64;
        let (a, b) = (random.below(ALL), random.below(ALL));
        match random.below(1000) {
            0..=2 => self.kill(a),
            3..=12 if self.servers[a].is_none() => self.start(a),
            13..=19 => self.cut_wire(a, b),
            20..=69 => self.connect(a, b),
            70..=199 if a < ZONES => {
                let (log, many) = (random.below(LOGS.len()), 1 + random.below(8));
                self.write(a, log, many);
            }
            200..=249 => self.cut(a),
            250..=349 => self.written(a),
            _ => self.tick(a, random.below(6)),
        }
    }

    /// Every entry any store or server has.
    fn all(&self) -> Vec<Vec<(u32, u32, u32)>> {
        let servers = self.servers.iter().flatten().map(|server| &server.copies);
        let mut all = vec![Vec::new(); LOGS.len()];
        for copies in servers.chain(&self.disks) {
            for (all, copy) in all.iter_mut().zip(copies.values()) {
                all.extend(copy.all());
            }
        }
        for all in &mut all {
            all.sort_unstable();
            all.dedup();
        }
        all
    }

    /// Everyone is there and hears everything.
    fn settle(&mut self) {
        let expected = self.all();
        for server in 0..ALL {
            if self.servers[server].is_none() {
                self.start(server);
            }
            (0..server).for_each(|other| self.connect(server, other));
        }
        for _ in 0..60 {
            self.now += APART_US / 4;
            (0..ALL).for_each(|server| self.tick(server, usize::MAX));
        }
        for (n, server) in self.servers.iter().enumerate() {
            let copies = server.as_ref().unwrap().copies.values();
            let has: Vec<_> = copies.map(Copy::all).collect();
            for (log, (has, all)) in has.iter().zip(&expected).enumerate() {
                let differs = has.iter().zip(all).find(|(has, all)| has != all);
                assert!(
                    has == all,
                    "server {n} has {} of {} in log {log}, first {differs:?}",
                    has.len(),
                    all.len()
                );
            }
        }
        let quiet = self.wires.values().all(VecDeque::is_empty);
        assert!(quiet, "they go on talking when nothing is new");
        let mut servers = self.servers.iter().flatten();
        assert!(servers.all(|server| !server.rules.is_behind(self.now)));
    }
}

fn errors_are_logged(rules: &Rules<usize>) -> bool {
    rules.logs.values().any(|log| log.complained)
}

fn play(seed: u64, apart: &[(usize, usize)], events: usize) {
    let mut random = Random(seed);
    let mut world = World::new();
    world.apart = apart.to_vec();
    let mut rests = 0;
    for round in 0..10 {
        for _ in 0..events {
            world.happen(&mut random);
            for zone in 1..ZONES {
                if world.may_rest(zone) {
                    let copies = &world.servers[zone].as_ref().unwrap().copies;
                    let stored = |(name, copy): (&Name, &Copy)| {
                        world.disks[0][name].heads.covers(&copy.heads)
                    };
                    assert!(copies.iter().all(stored), "zone {zone} may rest");
                    rests += u32::from(copies.values().any(|copy| !copy.heads.is_empty()));
                }
            }
        }
        world.settle();
        // Once the first one stores them, all may.
        world.written(0);
        world.cut(0);
        world.written(0);
        world.settle();
        assert!((1..ZONES).all(|zone| world.may_rest(zone)) || !apart.is_empty());
        let mut servers = world.servers.iter().flatten();
        let complained = servers.any(|server| errors_are_logged(&server.rules));
        assert!(!complained, "round {round}: copies are not the same");
    }
    assert!(world.written > 1000 && rests > 0);
}

#[test]
fn whatever_fails_every_copy_becomes_the_same() {
    for seed in [0x9E37_79B9_7F4A_7C15, 7, 123_456_789] {
        play(seed, &[], 5_000);
    }
}

/// The first two servers reach each other only through the others, and the
/// gateway does not reach the first.
#[test]
fn servers_that_do_not_reach_each_other_hear_of_each_other() {
    play(99, &[(0, 1), (0, ZONES)], 5_000);
}

#[test]
fn what_is_missing_is_sent_once_and_what_is_new_to_everyone() {
    let mut world = World::new();
    world.settle();
    world.write(0, 0, 10);
    world.settle();
    assert_eq!(world.said, 10 * (ALL as u64 - 1));

    // One that was away asks one of the others.
    world.kill(1);
    world.write(0, 0, 100);
    for _ in 0..8 {
        world.now += APART_US;
        for server in [0, 2, 3, ZONES] {
            world.tick(server, usize::MAX);
        }
    }
    world.said = 0;
    world.settle();
    assert_eq!(world.said, 110);
}

/// The only server that is up tells a gateway what it writes and crashes: the
/// players saw that, so the servers get it back.
#[test]
fn what_only_a_gateway_still_has_is_not_lost() {
    let mut world = World::new();
    world.settle();
    (0..3).for_each(|server| world.kill(server));
    world.write(3, 0, 5);
    world.tick(3, usize::MAX);
    world.tick(ZONES, usize::MAX);
    world.kill(3);
    world.settle();
    let all = world.servers[0].as_ref().unwrap().copies.values().next();
    assert_eq!(all.unwrap().all().len(), 5);

    // Once a store has it, a gateway does not keep it.
    let kept = |world: &World| {
        let logs = world.servers[ZONES].as_ref().unwrap().rules.logs.values();
        logs.map(|log| log.kept.len()).sum::<usize>()
    };
    assert!(kept(&world) > 0);
    world.cut(1);
    world.written(1);
    world.settle();
    assert_eq!(kept(&world), 0);
}

#[test]
fn who_does_not_answer_is_not_waited_for() {
    let name = empty().into_keys().next().unwrap();
    let copies = Copies::from([(name.clone(), Copy::default())]);
    let mut rules: Rules<usize> = Rules::default();
    let shelf = Copied(&copies);
    rules.look(&mut Copied(&copies), 0, |_, _| {});
    for (other, count) in [(1, 9), (2, 5)] {
        rules.met(other, &shelf, 0, |_, _| {});
        let says = Says::Heads {
            log: name.clone(),
            base: 1,
            heads: Heads::from_iter([(7, count)]),
            stored: Heads::default(),
            digest: 0,
        };
        rules.hear(other, says, &shelf, 0, |_, _| {});
    }
    let mut asked = |now| -> Vec<usize> {
        let mut asked = Vec::new();
        rules.look(&mut Copied(&copies), now, |other, says| {
            if matches!(says, Says::Want { .. }) {
                asked.push(other);
            }
        });
        asked
    };
    assert_eq!(asked(1), [1], "it has more");
    assert!(asked(PATIENCE_US).is_empty());
    assert_eq!(asked(PATIENCE_US + 1), [2]);
    assert_eq!(asked(2 * PATIENCE_US + 1), [1]);
}

/// What comes from a server that knows more waits until that is here, but not
/// for ever.
#[test]
fn a_server_is_behind_until_it_has_what_those_it_meets_have() {
    let name = empty().into_keys().next().unwrap();
    let mut copies = Copies::from([(name.clone(), Copy::default())]);
    let mut rules: Rules<usize> = Rules::default();
    rules.look(&mut Copied(&copies), 0, |_, _| {});
    let heads = |count, stored| Says::Heads {
        log: name.clone(),
        base: 1,
        heads: Heads::from_iter([(7, count)]),
        stored: Heads::from_iter([(7, stored)]),
        digest: 0,
    };
    rules.met(1, &Copied(&copies), 10, |_, _| {});
    assert!(!rules.is_behind(10), "nothing says so");
    rules.hear(1, heads(2, 0), &Copied(&copies), 10, |_, _| {});
    assert!(rules.is_behind(10) && rules.is_behind(10 + CATCH_UP_US - 1));
    assert!(!rules.is_behind(10 + CATCH_UP_US));

    let mut theirs = Copy::default();
    theirs.put(7, (1, 1));
    theirs.put(7, (2, 2));
    theirs.since(&Heads::default(), &mut |entries| {
        let (log, base) = (name.clone(), 1);
        let says = Says::Entries { log, base, entries };
        rules.hear(1, says, &Copied(&copies), 11, |_, _| {});
    });
    for (name, came) in rules.came() {
        copies.get_mut(&name).unwrap().hear(&came);
        rules.took(&name, Some(&came));
    }
    assert!(!rules.is_behind(11));

    // Whether it is stored there is another thing.
    let here = Arc::clone(&copies[&name].heads);
    assert!(!rules.is_stored_by(1, &name, &here) && !rules.is_stored_by(2, &name, &here));
    rules.hear(1, heads(2, 1), &Copied(&copies), 12, |_, _| {});
    assert!(!rules.is_stored_by(1, &name, &here));
    rules.hear(1, heads(2, 2), &Copied(&copies), 13, |_, _| {});
    assert!(rules.is_stored_by(1, &name, &here));
    // It is another server now, whose store may be another.
    rules.met(1, &Copied(&copies), 14, |_, _| {});
    assert!(!rules.is_stored_by(1, &name, &here));
    assert!(rules.is_stored_by(1, &name, &Heads::default()));
}

#[test]
fn logs_that_began_as_others_do_not_mix() {
    let name = empty().into_keys().next().unwrap();
    let mut mine = Copy::default();
    mine.put(3, (1, 1));
    let copies = Copies::from([(name.clone(), mine)]);
    let shelf = Copied(&copies);
    let mut rules: Rules<usize> = Rules::default();
    let mut said = Vec::new();
    let mut say = |other, says| said.push((other, says));
    rules.look(&mut Copied(&copies), 0, &mut say);
    rules.met(1, &shelf, 0, |_, _| {});
    let (log, base) = (name.clone(), 2);
    let entries = Entries {
        author: 9,
        first: 1,
        count: 1,
        bytes: vec![0; 8],
    };
    let (heads, stored) = (Heads::from_iter([(9, 4)]), Heads::default());
    let of_another = [
        Says::Heads {
            log: log.clone(),
            base,
            heads: heads.clone(),
            stored,
            digest: 0,
        },
        Says::Entries {
            log: log.clone(),
            base,
            entries,
        },
        Says::Want { log, base, heads },
    ];
    for says in of_another {
        rules.hear(1, says, &shelf, 0, &mut say);
    }
    assert!(rules.came().is_empty());
    rules.look(&mut Copied(&copies), 0, &mut say);
    let only_heads = |(_, says): &(usize, Says)| matches!(says, Says::Heads { base: 1, .. });
    assert!(said.iter().all(only_heads), "{said:?}");
    assert!(errors_are_logged(&rules));
}

#[test]
fn entries_that_are_gone_are_an_error() {
    let name = empty().into_keys().next().unwrap();
    let mut rules: Rules<usize> = Rules::default();
    let mut look = |entries: u32| {
        let mut copy = Copy::default();
        (0..entries).for_each(|n| copy.put(3, (n, n)));
        let copies = Copies::from([(name.clone(), copy)]);
        rules.look(&mut Copied(&copies), 0, |_, _| {});
        errors_are_logged(&rules)
    };
    assert!(!look(2) && !look(3));
    assert!(look(1));
}
