//! Replication by cells against a simulated network: datagrams are lost both
//! ways, arrive late, and stop for a while. Whatever a player is told must be
//! what the server had at that tick, and in the end every player has exactly
//! the objects in range.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use pulsar_state_sync::cells::{
    Ack, Audience, Budget, Fanout, Layout, Mirror, Parcel, Place, Publisher, Range, Said, Value,
    Viewer,
};
use pulsar_state_sync::Schema;

const STEP: f64 = 1.0 / 2048.0;
/// Ticks a datagram takes one way.
const LATENCY: usize = 2;

struct Rng(u64);
impl Rng {
    fn unit(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    fn below(&mut self, n: usize) -> usize {
        (self.unit() * n as f64) as usize
    }
}

type Values = [f64; 9];

struct Object {
    place: Option<Place>,
    values: Values,
    velocity: [f64; 2],
    /// What it says of itself.
    says: BTreeMap<u16, (Audience, Vec<u8>)>,
}

/// What travels to a player. Told and forgotten objects are never lost, and
/// neither are long values.
struct Delivery {
    datagrams: Vec<Vec<u8>>,
    long: Vec<(bool, Vec<u8>)>,
    entered: Vec<u32>,
    left: Vec<u32>,
    dropped: Vec<u32>,
    tick: u32,
}

struct Player {
    viewer: Viewer,
    mirror: Mirror,
    at: [f64; 3],
    knows: HashSet<u32>,
    /// What each object says, as of which tick, and whether that lasts.
    heard: HashMap<(u32, u16), (u32, bool, Vec<u8>)>,
    down: VecDeque<Delivery>,
    up: VecDeque<Option<Ack>>,
    budget: Budget,
    /// What the way there takes with each send.
    limit: usize,
    /// How many sends left something for the limit.
    held_back: usize,
    datagrams: usize,
    bytes: usize,
}

struct World {
    rng: Rng,
    side: f64,
    tick: u32,
    next: u32,
    objects: BTreeMap<u32, Object>,
    /// Every object's state at every tick, as published.
    past: HashMap<(u32, u32), Values>,
    publisher: Publisher,
    fanout: Fanout,
    players: Vec<Player>,
    loss: f64,
    said: Vec<Value>,
    gone: Vec<u32>,
}

fn budget(bytes_per_s: u64) -> Budget {
    Budget {
        bytes_per_s,
        burst: 16_384,
        datagram: 1150,
        overhead: 30,
    }
}

fn close(a: &[f64], b: &[f64]) -> bool {
    (0..3).all(|i| (a[i] - b[i]).abs() <= STEP)
        && (3..6).all(|i| {
            let turn = (a[i] - b[i]).rem_euclid(360.0);
            turn.min(360.0 - turn) < 0.01
        })
        && (6..9).all(|i| (a[i] - b[i]).abs() < 0.001)
}

impl World {
    fn new(objects: usize, players: usize, side: f64, range: Range, loss: f64) -> Self {
        let rest = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let layout = Arc::new(Layout::new(Schema::transform(), 50.0, &rest));
        let publisher = Publisher::new(layout.clone());
        let mut world = Self {
            rng: Rng(42),
            side,
            tick: 0,
            next: 1,
            objects: BTreeMap::new(),
            past: HashMap::new(),
            fanout: Fanout::new(layout.clone(), publisher.arena(), range),
            publisher,
            players: Vec::new(),
            loss,
            said: Vec::new(),
            gone: Vec::new(),
        };
        for _ in 0..objects {
            world.spawn();
        }
        for i in 0..players {
            let at = [world.rng.unit() * side, 0.0, world.rng.unit() * side];
            world.players.push(Player {
                viewer: Viewer::new(at, i as u32),
                mirror: Mirror::new(layout.clone()),
                at,
                knows: HashSet::new(),
                heard: HashMap::new(),
                down: VecDeque::new(),
                up: VecDeque::new(),
                budget: budget(10_000_000),
                limit: usize::MAX,
                held_back: 0,
                datagrams: 0,
                bytes: 0,
            });
        }
        world
    }

    fn spawn(&mut self) {
        let mut unit = || self.rng.unit();
        let values = [
            unit() * self.side,
            unit() * 80.0,
            unit() * self.side,
            0.0,
            unit() * 360.0,
            0.0,
            1.0,
            1.0,
            if unit() < 0.1 { 2.5 } else { 1.0 },
        ];
        let velocity = if unit() < 0.3 {
            [0.0; 2]
        } else {
            [unit() - 0.5, unit() - 0.5]
        };
        self.objects.insert(
            self.next,
            Object {
                place: None,
                values,
                velocity,
                says: BTreeMap::new(),
            },
        );
        let id = self.next;
        self.next += 1;
        self.say(id, 0, Audience::Near, 3);
        match id % 10 {
            0 => self.say(id, 1, Audience::Everyone, 4),
            1 => self.say(id, 2, Audience::Player(id / 10 % 3), 5),
            _ => {}
        }
    }

    /// Object `id` says something new of this length.
    fn say(&mut self, id: u32, field: u16, to: Audience, length: usize) {
        let new = (self.rng.unit() * 250.0) as u8;
        let bytes = vec![new; length];
        self.said.push(Value {
            object: id,
            field,
            to,
            bytes: bytes.as_slice().into(),
        });
        let object = self.objects.get_mut(&id).expect("it exists");
        object.says.insert(field, (to, bytes));
    }

    /// A few objects say something new; now and then it is long, and now and
    /// then one is for another player from now on.
    fn talk(&mut self) {
        let ids: Vec<u32> = self.objects.keys().copied().collect();
        for _ in 0..ids.len() / 20 {
            let id = ids[self.rng.below(ids.len())];
            let length = if self.rng.unit() < 0.02 { 3_000 } else { 2 };
            self.say(id, 0, Audience::Near, length);
            if id % 10 == 1 {
                let player = self.rng.below(self.players.len()) as u32;
                self.say(id, 2, Audience::Player(player), 5);
            }
            if id % 10 == 0 {
                self.say(id, 1, Audience::Everyone, 4);
            }
        }
    }

    fn play(&mut self) {
        for (&id, object) in &mut self.objects {
            // Every seventh one goes away and comes back, tick by tick.
            let sign = if id % 7 == 0 && self.tick % 2 == 0 {
                -1.0
            } else {
                1.0
            };
            for (axis, speed) in [0, 2].into_iter().zip(object.velocity) {
                object.values[axis] = (object.values[axis] + sign * speed).rem_euclid(self.side);
            }
            if object.velocity != [0.0; 2] {
                object.values[4] = (object.values[4] + sign * 3.0).rem_euclid(360.0);
            }
        }
        if self.tick % 3 == 0 {
            let ids: Vec<u32> = self.objects.keys().copied().collect();
            let id = ids[self.rng.below(ids.len())];
            if let Some(place) = self.objects.remove(&id).and_then(|gone| gone.place) {
                self.publisher.remove(place);
            }
            self.gone.push(id);
            self.spawn();
        }
        self.talk();
        for player in &mut self.players {
            player.at[0] = (player.at[0] + 1.5).rem_euclid(self.side);
            player.viewer.look_from(player.at);
        }
    }

    /// One send and everything that arrives. `cut`: this player gets nothing.
    fn step(&mut self, cut: Option<usize>) {
        self.tick += 1;
        let tick = self.tick;
        for (&id, object) in &mut self.objects {
            assert!(self.publisher.set(id, &mut object.place, &object.values));
            self.past.insert((id, tick), object.values);
        }
        let changes = self.publisher.publish(tick);
        let (said, gone) = (self.said.drain(..), self.gone.drain(..));
        self.fanout.begin(tick, changes, said, gone);
        for player in &mut self.players {
            player.viewer.select(&self.fanout);
        }
        self.fanout.encode();
        let now_us = u64::from(tick) * 33_333;
        for (i, player) in self.players.iter_mut().enumerate() {
            let (mut datagrams, mut long) = (Vec::new(), Vec::new());
            let (rng, loss) = (&mut self.rng, self.loss);
            let (mut count, mut bytes) = (0, 0);
            let held_back = player.viewer.pack(
                &self.fanout,
                &player.budget,
                player.limit,
                now_us,
                |parcel| {
                    let datagram = match parcel {
                        Parcel::Datagram(datagram) => datagram,
                        Parcel::Values {
                            lasting,
                            bytes: said,
                            ..
                        } => {
                            count += 1;
                            bytes += said.len();
                            long.push((lasting, said.to_vec()));
                            return;
                        }
                    };
                    assert!(datagram.len() <= player.budget.datagram);
                    count += 1;
                    bytes += datagram.len();
                    if rng.unit() >= loss && cut != Some(i) {
                        datagrams.push(datagram.to_vec());
                    }
                },
            );
            let spent = bytes + count * player.budget.overhead;
            assert!(!long.is_empty() || spent <= player.limit);
            player.held_back += usize::from(held_back);
            player.datagrams += count;
            player.bytes += bytes;
            player.down.push_back(Delivery {
                datagrams,
                long,
                entered: player.viewer.entered().to_vec(),
                left: player.viewer.left().to_vec(),
                dropped: player.viewer.dropped().to_vec(),
                tick,
            });
            if player.down.len() > LATENCY {
                let parcel = player.down.pop_front().unwrap();
                receive(player, parcel, &self.past);
            }
            let ack = player.mirror.ack();
            let heard = rng.unit() >= loss && cut != Some(i);
            player.up.push_back(ack.filter(|_| heard));
            if player.up.len() > LATENCY {
                if let Some(ack) = player.up.pop_front().unwrap() {
                    player.viewer.acknowledge(ack, tick);
                }
            }
        }
    }

    /// Every player has exactly what is in range, where it is.
    fn check(&mut self, range: &Range) {
        for (i, player) in self.players.iter_mut().enumerate() {
            for (id, object) in &self.objects {
                let distance = (0..3)
                    .map(|axis| (object.values[axis] - player.at[axis]).powi(2))
                    .sum::<f64>()
                    .sqrt();
                let knows = player.knows.contains(id);
                assert!(knows || distance > range.enter, "player {i} lacks {id}");
                // A cell's diagonal further at most, and what it overhangs.
                assert!(!knows || distance < range.exit + 100.0);
                if knows {
                    let (_, values) = player.mirror.find(*id).expect("a state");
                    assert!(
                        close(values, &object.values),
                        "player {i}, object {id}: {values:?} for {:?}",
                        object.values
                    );
                }
                for (&field, (to, bytes)) in &object.says {
                    let expected = match *to {
                        Audience::Near => knows,
                        Audience::Everyone => true,
                        Audience::Player(player) => player as usize == i,
                    };
                    let heard = player.heard.get(&(*id, field)).map(|(_, _, heard)| heard);
                    if expected {
                        assert_eq!(heard, Some(bytes), "player {i}, object {id}, {field}");
                    } else if *to == Audience::Near {
                        assert_eq!(heard, None, "player {i}, object {id}");
                    }
                }
            }
            let gone = player
                .knows
                .iter()
                .find(|id| !self.objects.contains_key(id));
            assert_eq!(gone, None, "player {i} still has it");
            assert_eq!(player.knows.len(), player.viewer.objects());
        }
    }
}

fn receive(player: &mut Player, parcel: Delivery, past: &HashMap<(u32, u32), Values>) {
    let heard = &mut player.heard;
    let mut hear = |said: Said<'_>| {
        let new = (said.tick, said.lasting, said.bytes.to_vec());
        let known = heard
            .entry((said.object, said.field))
            .or_insert_with(|| new.clone());
        if known.0 <= said.tick {
            *known = new;
        }
    };
    for (lasting, bytes) in &parcel.long {
        let read = player
            .mirror
            .read_values(parcel.tick, *lasting, bytes, &mut hear);
        assert_eq!(read, Ok(()));
    }
    for datagram in &parcel.datagrams {
        // What cannot be read is a block whose baseline was lost with an
        // earlier subscription; what can be must be the truth.
        let state = |id, tick, values: &[f64]| {
            let truth = &past[&(id, tick)];
            assert!(
                close(values, truth),
                "{id} at {tick}: {values:?}, {truth:?}"
            );
        };
        let _ = player.mirror.read(datagram, state, &mut hear);
    }
    for id in parcel.entered {
        assert!(player.knows.insert(id), "{id} entered twice");
    }
    for id in parcel.left {
        assert!(player.knows.remove(&id), "{id} left twice");
        player
            .heard
            .retain(|(object, _), (_, lasting, _)| *object != id || *lasting);
    }
    player.mirror.forget(parcel.tick, &parcel.dropped);
}

const RANGE: Range = Range {
    enter: 150.0,
    exit: 170.0,
    max_objects: usize::MAX,
};

#[test]
fn every_player_ends_with_what_is_in_range() {
    let mut world = World::new(600, 12, 800.0, RANGE, 0.2);
    for tick in 0..400 {
        world.play();
        // One player hears nothing for longer than the history lasts.
        world.step((100..150).contains(&tick).then_some(3));
    }
    for _ in 0..80 {
        world.step(None);
    }
    world.check(&RANGE);

    // With everything said and acknowledged, silence.
    let said: usize = world.players.iter().map(|p| p.datagrams).sum();
    for _ in 0..20 {
        world.step(None);
    }
    assert_eq!(said, world.players.iter().map(|p| p.datagrams).sum());

    // One object moves after a long rest: a few bytes, not whole segments.
    let bytes: usize = world.players.iter().map(|p| p.bytes).sum();
    let near = world.players[0].at;
    let object = world.objects.values_mut().min_by(|a, b| {
        let far = |o: &Object| (o.values[0] - near[0]).powi(2) + (o.values[2] - near[2]).powi(2);
        far(a).total_cmp(&far(b))
    });
    object.unwrap().values[1] += 0.01;
    world.loss = 0.0;
    for _ in 0..10 {
        world.step(None);
    }
    let sent = world.players.iter().map(|p| p.bytes).sum::<usize>() - bytes;
    assert!(sent > 0 && sent < 40 * world.players.len(), "{sent} bytes");
    world.check(&RANGE);
}

#[test]
fn a_small_budget_is_kept_and_starves_nothing() {
    let mut world = World::new(600, 3, 400.0, RANGE, 0.05);
    let limit = 12_000;
    for player in &mut world.players {
        player.budget = budget(limit);
    }
    for _ in 0..300 {
        world.play();
        world.step(None);
    }
    for player in &world.players {
        let spent = player.bytes + player.datagrams * player.budget.overhead;
        let allowed = limit as f64 * 10.0 + player.budget.burst as f64;
        assert!((spent as f64) < allowed, "{spent} of {allowed}");
        // Even so every object in range was heard of in the last seconds.
        assert!(spent as f64 > allowed * 0.8);
    }
    let newest = world.tick;
    for player in &mut world.players {
        for id in player.knows.clone() {
            let Some((tick, _)) = player.mirror.find(id) else {
                continue;
            };
            let still = world
                .objects
                .get(&id)
                .is_none_or(|o| o.velocity == [0.0; 2]);
            assert!(
                still || newest - tick < 120,
                "{id} is {} old",
                newest - tick
            );
        }
    }
    for _ in 0..300 {
        world.step(None);
    }
    world.check(&RANGE);
}

#[test]
fn a_narrow_way_is_kept_to_and_starves_nothing() {
    let mut world = World::new(600, 3, 400.0, RANGE, 0.05);
    for player in &mut world.players {
        player.limit = 500;
    }
    for _ in 0..300 {
        world.play();
        world.step(None);
    }
    for player in &world.players {
        assert!(player.held_back > 250, "{} times", player.held_back);
    }
    for _ in 0..400 {
        world.step(None);
    }
    world.check(&RANGE);
    // At rest there is nothing left to hold back.
    let held_back: Vec<usize> = world.players.iter().map(|p| p.held_back).collect();
    for _ in 0..100 {
        world.step(None);
    }
    let after = world.players.iter().map(|p| p.held_back);
    assert!(after.eq(held_back));
}

#[test]
fn the_nearest_objects_win_when_a_player_may_have_few() {
    let range = Range {
        max_objects: 60,
        ..RANGE
    };
    let mut world = World::new(600, 4, 400.0, range, 0.0);
    for _ in 0..50 {
        world.play();
        world.step(None);
    }
    for player in &world.players {
        assert!(player.viewer.objects() <= 60 + 8);
        assert!(player.viewer.objects() > 30);
    }
}

#[test]
fn a_player_who_starts_over_gets_everything_again() {
    let mut world = World::new(200, 2, 300.0, RANGE, 0.1);
    for _ in 0..50 {
        world.play();
        world.step(None);
    }
    // What is on its way is from before; the client drops it by tick.
    let layout = {
        let rest = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        Arc::new(Layout::new(Schema::transform(), 50.0, &rest))
    };
    for player in &mut world.players {
        player.viewer.reset();
        player.down.clear();
        player.up.clear();
        player.knows.clear();
        player.heard.clear();
        player.mirror = Mirror::new(layout.clone());
    }
    for _ in 0..60 {
        world.step(None);
    }
    world.check(&RANGE);
}
