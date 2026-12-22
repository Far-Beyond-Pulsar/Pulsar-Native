//! One player's side of the server: what it is subscribed to, what it
//! acknowledged, and what it is sent.

use std::collections::VecDeque;

use rustc_hash::FxHashMap;

use super::fanout::{Fanout, Segment};
use super::mirror::Ack;
use super::{Cell, SLOTS};
use crate::wire::{put_varint, varint_len};

/// Sends between two looks at what is in range.
const LOOK_EVERY: u32 = 3;
/// Datagrams remembered until they are acknowledged.
const MAX_FLIGHTS: usize = 64;
/// Bytes of a block that are not the segment's: the segment's number.
const HEAD: usize = 5;

/// What one player may be sent.
#[derive(Clone, Copy, Debug)]
pub struct Budget {
    pub bytes_per_s: u64,
    /// How much of it may be saved up.
    pub burst: u64,
    /// Largest datagram.
    pub datagram: usize,
    /// Bytes the transport adds to each.
    pub overhead: usize,
}

/// A segment the player is told about.
struct Subscription {
    segment: u32,
    /// Where the segment was at the last look. One that moved since is left
    /// alone until the next.
    cell: Cell,
    /// Newest version the player has, 0 for none.
    acked: u32,
    /// Version last sent, 0 for none, and when.
    sent: u32,
    sent_tick: u32,
    /// Datagrams before this one are from an earlier subscription.
    since: u32,
    /// Sends from one update to the next.
    period: u32,
    /// The objects the player was counted to know through this segment.
    roster: u32,
    ids: [u32; SLOTS],
}

/// A datagram on its way.
#[derive(Default)]
struct Flight {
    number: u32,
    tick: u32,
    blocks: Vec<(u32, u32)>,
}

struct Pick {
    subscription: u32,
    age: u32,
    /// How overdue it is, 1 being just due.
    due: f32,
}

/// One player.
pub struct Viewer {
    position: [f64; 3],
    subscriptions: Vec<Subscription>,
    flights: VecDeque<Flight>,
    number: u32,
    tokens: f64,
    spent_us: u64,
    look_at: u32,
    /// Ticks from a send to its acknowledgement.
    delay: f32,
    /// How many subscribed segments hold each object the player knows.
    known: FxHashMap<u32, u8>,
    /// Known objects that were in none at some point.
    missing: Vec<u32>,
    picks: Vec<Pick>,
    entered: Vec<u32>,
    left: Vec<u32>,
    dropped: Vec<u32>,
}

/// How often a segment this far away is sent: every tick in the nearest third
/// of the range, every second tick in the next, then every fourth.
fn period(distance: f64, range: f64) -> u32 {
    match distance / range.max(1.0) {
        near if near < 1.0 / 3.0 => 1,
        middle if middle < 2.0 / 3.0 => 2,
        _ => 4,
    }
}

impl Viewer {
    /// `spread` is any number that differs from player to player, so their
    /// work does not fall on the same ticks.
    pub fn new(position: [f64; 3], spread: u32) -> Self {
        Self {
            position,
            subscriptions: Vec::new(),
            flights: VecDeque::new(),
            number: 0,
            tokens: 0.0,
            spent_us: 0,
            look_at: spread % LOOK_EVERY,
            delay: 3.0,
            known: FxHashMap::default(),
            missing: Vec::new(),
            picks: Vec::new(),
            entered: Vec::new(),
            left: Vec::new(),
            dropped: Vec::new(),
        }
    }

    /// Where the player looks from. Not a finite place: ignored.
    pub fn look_from(&mut self, position: [f64; 3]) {
        if position.iter().all(|v| v.is_finite()) {
            self.position = position;
        }
    }

    /// Start over, as a player who knows nothing (the level changed).
    pub fn reset(&mut self) {
        self.subscriptions.clear();
        self.flights.clear();
        self.known.clear();
        self.missing.clear();
        self.entered.clear();
        self.left.clear();
        self.dropped.clear();
        self.look_at = 0;
    }

    /// Objects the player was told about.
    pub fn objects(&self) -> usize {
        self.known.len()
    }

    /// Objects that came into range since [`Viewer::select`].
    pub fn entered(&self) -> &[u32] {
        &self.entered
    }

    /// Objects that went out of range or are gone.
    pub fn left(&self) -> &[u32] {
        &self.left
    }

    /// Segments the client can forget, as of this tick.
    pub fn dropped(&self) -> &[u32] {
        &self.dropped
    }

    /// The client has these datagrams.
    pub fn acknowledge(&mut self, ack: Ack, tick: u32) {
        let mut flights = std::mem::take(&mut self.flights);
        flights.retain_mut(|flight| {
            let age = ack.newest.wrapping_sub(flight.number);
            if age >= 1 << 31 {
                return true;
            }
            if age < 64 && ack.received >> age & 1 == 1 {
                let took = tick.wrapping_sub(flight.tick) as f32;
                self.delay += (took.min(64.0) - self.delay) * 0.1;
                self.arrived(flight);
                return false;
            }
            age < 64
        });
        self.flights = flights;
    }

    fn arrived(&mut self, flight: &Flight) {
        for &(segment, version) in &flight.blocks {
            let found = self
                .subscriptions
                .binary_search_by_key(&segment, |s| s.segment);
            if let Ok(at) = found {
                let subscription = &mut self.subscriptions[at];
                if flight.number >= subscription.since {
                    subscription.acked = subscription.acked.max(version);
                }
            }
        }
    }

    /// Decide what this player is due at the fanout's tick, and ask for the
    /// blocks. Many players may do so at once.
    pub fn select(&mut self, world: &Fanout) {
        self.entered.clear();
        self.left.clear();
        self.dropped.clear();
        self.picks.clear();
        let opened = |cell: &Cell| {
            let exit = world.range.exit;
            world.layout().distance2(self.position, *cell) <= exit * exit
        };
        let look = world.tick.wrapping_sub(self.look_at) < 1 << 31 || self.number == 0;
        if look || world.opened.iter().any(opened) {
            self.look_at = world.tick.wrapping_add(LOOK_EVERY);
            self.look(world);
            self.meet(world);
            self.part();
        } else {
            self.meet(world);
        }
        let again = self.delay.ceil() as u32 + 2;
        for (at, subscription) in self.subscriptions.iter().enumerate() {
            let segment = &world.segments[subscription.segment as usize];
            let here = segment.open && segment.cell == subscription.cell;
            if !here || subscription.acked == segment.version {
                continue;
            }
            let waited = world.tick.wrapping_sub(subscription.sent_tick);
            let first = subscription.sent == 0;
            // Said already and on its way: only again once it must be lost.
            let period = if subscription.sent == segment.version {
                subscription.period.max(again)
            } else {
                subscription.period
            };
            if !first && waited < period {
                continue;
            }
            let age = segment.age(subscription.acked);
            segment.ask(age);
            self.picks.push(Pick {
                subscription: at as u32,
                age,
                due: waited as f32 / period as f32 + if first { 4.0 } else { 0.0 },
            });
        }
    }

    /// Subscribe to what is in range and drop what is not.
    fn look(&mut self, world: &Fanout) {
        let mut near: Vec<(u32, f64)> = Vec::with_capacity(self.subscriptions.len() + 8);
        world.near(self.position, world.range.exit, |segment, distance| {
            let has = || {
                self.subscriptions
                    .binary_search_by_key(&segment, |s| s.segment)
                    .is_ok()
            };
            if distance <= world.range.enter || has() {
                near.push((segment, distance));
            }
        });
        limit(&mut near, world);
        near.sort_unstable_by_key(|(segment, _)| *segment);

        let mut old = std::mem::take(&mut self.subscriptions)
            .into_iter()
            .peekable();
        let mut next = Vec::with_capacity(near.len());
        for (segment, distance) in near {
            while let Some(gone) = old.next_if(|s| s.segment < segment) {
                self.drop_segment(&gone);
            }
            let period = period(distance, world.range.enter);
            let Segment { cell, roster, .. } = world.segments[segment as usize];
            match old.next_if(|s| s.segment == segment) {
                Some(kept) => next.push(Subscription {
                    cell,
                    period,
                    ..kept
                }),
                None => next.push(Subscription {
                    segment,
                    cell,
                    acked: 0,
                    sent: 0,
                    sent_tick: world.tick,
                    since: self.number.wrapping_add(1),
                    period,
                    // Differs, so its objects are counted.
                    roster: roster.wrapping_sub(1),
                    ids: [0; SLOTS],
                }),
            }
        }
        for gone in old {
            self.drop_segment(&gone);
        }
        self.subscriptions = next;
    }

    fn drop_segment(&mut self, gone: &Subscription) {
        self.dropped.push(gone.segment);
        for id in gone.ids.into_iter().filter(|&id| id != 0) {
            forget(&mut self.known, &mut self.missing, id);
        }
    }

    /// Count the objects of the segments whose objects changed.
    fn meet(&mut self, world: &Fanout) {
        for subscription in &mut self.subscriptions {
            let segment: &Segment = &world.segments[subscription.segment as usize];
            if subscription.roster == segment.roster || subscription.cell != segment.cell {
                continue;
            }
            subscription.roster = segment.roster;
            for (had, has) in subscription.ids.iter_mut().zip(segment.ids) {
                if *had == has {
                    continue;
                }
                if has != 0 {
                    let entered = &mut self.entered;
                    *self.known.entry(has).or_insert_with(|| {
                        entered.push(has);
                        0
                    }) += 1;
                }
                if *had != 0 {
                    forget(&mut self.known, &mut self.missing, *had);
                }
                *had = has;
            }
        }
    }

    /// The known objects that are in no subscribed segment are gone. Only
    /// right after a look: until then one may have moved to a new segment.
    fn part(&mut self) {
        for id in self.missing.drain(..) {
            if self.known.get(&id) == Some(&0) {
                self.known.remove(&id);
                self.left.push(id);
            }
        }
    }

    /// Put the blocks asked for into datagrams, within the budget, and hand
    /// each to `send`. Call after [`Fanout::encode`].
    pub fn pack(
        &mut self,
        world: &Fanout,
        budget: &Budget,
        now_us: u64,
        mut send: impl FnMut(&[u8]),
    ) {
        let passed = now_us.saturating_sub(self.spent_us) as f64 / 1e6;
        self.spent_us = now_us;
        let burst = budget.burst as f64;
        self.tokens = (self.tokens + passed * budget.bytes_per_s as f64).min(burst);

        let mut picks = std::mem::take(&mut self.picks);
        let mut cost = 0;
        picks.retain(|pick| {
            let subscription = &mut self.subscriptions[pick.subscription as usize];
            let segment = &world.segments[subscription.segment as usize];
            let bytes = segment.block(pick.age).len();
            if bytes == 0 {
                // Changed and changed back: there is nothing to say, and the
                // player does not have this version to build on.
                subscription.sent = segment.version;
                subscription.sent_tick = world.tick;
            }
            cost += bytes + HEAD;
            bytes != 0
        });
        if cost as f64 > self.tokens {
            picks.sort_unstable_by(|a, b| b.due.total_cmp(&a.due));
        }
        let mut datagram = Vec::with_capacity(budget.datagram);
        let mut flight = Flight::default();
        for pick in &picks {
            let subscription = &mut self.subscriptions[pick.subscription as usize];
            let segment = &world.segments[subscription.segment as usize];
            let block = segment.block(pick.age);
            let size = varint_len(u64::from(subscription.segment)) + block.len();
            if datagram.len() + size > budget.datagram && !datagram.is_empty() {
                self.tokens -= (datagram.len() + budget.overhead) as f64;
                send(&datagram);
                self.launch(std::mem::take(&mut flight));
                datagram.clear();
            }
            let spent = (datagram.len() + size + budget.overhead) as f64;
            if spent > self.tokens {
                break;
            }
            if datagram.is_empty() {
                self.number = self.number.wrapping_add(1);
                flight.number = self.number;
                flight.tick = world.tick;
                put_varint(&mut datagram, u64::from(world.tick));
                put_varint(&mut datagram, u64::from(self.number));
            }
            let subscription = &mut self.subscriptions[pick.subscription as usize];
            put_varint(&mut datagram, u64::from(subscription.segment));
            datagram.extend_from_slice(block);
            flight.blocks.push((subscription.segment, segment.version));
            subscription.sent = segment.version;
            subscription.sent_tick = world.tick;
        }
        if !datagram.is_empty() {
            self.tokens -= (datagram.len() + budget.overhead) as f64;
            send(&datagram);
            self.launch(flight);
        }
        self.picks = picks;
    }

    fn launch(&mut self, flight: Flight) {
        if self.flights.len() == MAX_FLIGHTS {
            self.flights.pop_front();
        }
        self.flights.push_back(flight);
    }
}

/// One segment less holds `id`.
fn forget(known: &mut FxHashMap<u32, u8>, missing: &mut Vec<u32>, id: u32) {
    if let Some(count) = known.get_mut(&id) {
        *count = count.saturating_sub(1);
        if *count == 0 {
            missing.push(id);
        }
    }
}

/// Keep the nearest segments, up to the most objects a player may have.
fn limit(near: &mut Vec<(u32, f64)>, world: &Fanout) {
    let objects = |segment: u32| {
        let ids = &world.segments[segment as usize].ids;
        ids.iter().filter(|&&id| id != 0).count()
    };
    if near.len() * SLOTS <= world.range.max_objects {
        return;
    }
    near.sort_unstable_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
    let mut total = 0;
    let fit = near.iter().take_while(|(segment, _)| {
        total += objects(*segment);
        total <= world.range.max_objects
    });
    let fit = fit.count();
    near.truncate(fit);
}
