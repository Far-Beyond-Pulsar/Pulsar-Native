//! What a gateway makes of what the zones of its world say: one world, for
//! the players whose connections it has.
//!
//! An object has a number here whichever zone it is in, and keeps it when it
//! goes from one to the next or its zone's server starts again: it is known by
//! its stable id. So the players do not notice either. An object that no zone
//! has for a moment stays where it was, for [`GRACE_US`]; one whose zone is not
//! there stays until the zone is back.
//!
//! Every zone knows every player, and one of them has their character. What
//! they ask of it goes there. The turns that zones count
//! (`ServerMessage::Controls`) are counted anew here, and one that goes on with
//! the same character is none.
//!
//! The zones send at the same time ([`super::slots`]), and what they
//! send at once becomes one tick here, when all have said theirs or
//! half the time between two sends after the first.
//!
//! Nothing here knows a network: [`Merge`] says what to tell whom.

mod grounds;
mod logs;
mod players;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use engine_backend::scene::level_streaming::layers::LayerSetting;
use pulsar_scene_model::frames::{FrameKey, LEVEL_FRAME};
use pulsar_scenedb::cells::Place;
use pulsar_state_sync::Schema;
use pulsar_traits::builtin::GAME_STATE_ROLE;

use grounds::Grounds;
use logs::Logs;

use super::feed::{GatewaySays, ZoneSays};
use super::fields::{read_place, write_place, PLACE};
use super::frames::Moves;
use super::grid::{widen, Cells, Complaints};
use super::orders::{
    Heard, Made, News, Order, Placed, Publication, Said, Speaks, Speech, Spot, To, Unloaded,
};
use super::protocol::{write_ask_bytes, ServerMessage, Steered};
use super::{layout, schema, NetSettings};
use crate::logs::rules::Says;
use crate::zones::Zone;

/// How long an object stays that no zone has any more, but none destroyed.
const GRACE_US: u64 = 10_000_000;

/// How many ticks back it knows which slot each was: a second of the most sends
/// there are, which is as far as a zone looks back.
const KEPT_SLOTS: usize = 240;

/// The number of a player, as the servers have it: which gateway, and which of
/// its connections.
const PLAYER_BITS: u32 = 24;

struct Object {
    stable_id: String,
    /// How players are introduced to it, but for the number.
    spawn: ServerMessage,
    seen: Seen,
    zone: Zone,
    /// What that zone calls it.
    there: u32,
    /// Where it is in the grid, if only players near it have it.
    place: Option<Place>,
    /// The same for all who have it, as it was last said.
    spot: Option<Spot>,
    /// It was logged that the grid does not take it where it is.
    complained: bool,
    owner: Option<u32>,
    /// No zone has it since then.
    lost: Option<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Seen {
    Near,
    Everyone,
    By(u32),
}

#[derive(Default)]
struct ZoneState {
    /// It says something: it is there, and its level is this one.
    speaks: bool,
    /// It has other gateways than this one.
    others: bool,
    start: bool,
    /// The number here of what it numbers.
    numbers: HashMap<u32, u32>,
    /// How often each layer was unloaded when it last said which objects are
    /// back. Kept while it is away.
    unloads: HashMap<String, u32>,
    /// The last send that is in [`Merge::next`], or was published.
    slot: u64,
    /// Its slots that became the last ticks, the newest last. Each zone
    /// counts by its own clock, which may be off.
    slots: VecDeque<u64>,
}

struct Player {
    identity: String,
    /// What they control, 0 for nothing, and how many they had with it.
    pawn: u32,
    turn: u32,
    /// The zone that has it, and which turn it is there.
    at: Option<(Zone, u32)>,
    view: Option<Spot>,
}

/// See the module doc.
pub(super) struct Merge {
    base: u32,
    schema: Arc<Schema>,
    cells: Cells,
    complaints: Complaints,
    zones: BTreeMap<Zone, ZoneState>,
    objects: HashMap<u32, Object>,
    ids: HashMap<String, u32>,
    /// What objects are relative to.
    grounds: Grounds,
    last_number: u32,
    players: BTreeMap<u32, Player>,
    destroyed: HashSet<String>,
    layers: BTreeMap<String, LayerSetting>,
    level: Option<String>,
    /// [`TickLoop::level_hash`](crate::tick::TickLoop::level_hash) of it.
    hash: Option<u64>,
    /// The tick at which it began.
    since: u32,
    tick: u32,
    /// What is new since the last tick.
    next: News,
    /// Told in order, before the next tick.
    orders: Vec<Order>,
    /// When the oldest news in `next` came.
    waits: Option<u64>,
    /// How long what one zone sent waits for the others.
    patience: u64,
    /// To be said to the zones.
    say: Vec<(Zone, GatewaySays)>,
    /// What players here said, by the zone that passes it on.
    speech: BTreeMap<Zone, Vec<(u16, Speech)>>,
    logs: Logs,
}

impl Merge {
    /// The world of `zones`, for the gateway `number` (from 1).
    pub fn new(number: u8, settings: &NetSettings, zones: impl Iterator<Item = Zone>) -> Self {
        let layout = layout(settings.position_step, settings.cell_size);
        Self {
            base: u32::from(number) << PLAYER_BITS,
            schema: schema(settings.position_step),
            cells: Cells::new(&layout),
            complaints: Complaints::default(),
            zones: zones.map(|zone| (zone, ZoneState::default())).collect(),
            objects: HashMap::new(),
            ids: HashMap::new(),
            grounds: Grounds::default(),
            last_number: 0,
            players: BTreeMap::new(),
            destroyed: HashSet::new(),
            layers: BTreeMap::new(),
            level: None,
            hash: None,
            since: 0,
            tick: 0,
            next: News::default(),
            orders: Vec::new(),
            waits: None,
            patience: settings.send_interval_us / 2,
            say: Vec::new(),
            speech: BTreeMap::new(),
            logs: Logs::default(),
        }
    }

    /// The zones of the world are these now. What one had that rests is
    /// another's, or was nothing to keep.
    pub fn set_zones(&mut self, zones: &HashSet<Zone>, now: u64) {
        for zone in zones {
            self.zones.entry(*zone).or_default();
        }
        let (logs, grounds) = (&mut self.logs, &mut self.grounds);
        self.zones.retain(|zone, _| {
            let stays = zones.contains(zone);
            if !stays {
                logs.lost(*zone);
                grounds.begin(*zone);
            }
            stays
        });
        for object in self.objects.values_mut() {
            if !zones.contains(&object.zone) {
                object.lost.get_or_insert(now);
            }
        }
    }

    /// What the zones add to the number of a player here.
    pub fn base(&self) -> u32 {
        self.base
    }

    pub fn zones(&self) -> usize {
        self.zones.len()
    }

    /// The zones that say something now.
    pub fn speaking(&self) -> usize {
        self.zones.values().filter(|zone| zone.speaks).count()
    }

    pub fn objects(&self) -> usize {
        self.objects.len()
    }

    /// What there is to say to the zones.
    pub fn take_says(&mut self) -> Vec<(Zone, GatewaySays)> {
        let speech = std::mem::take(&mut self.speech).into_iter();
        let speech = speech.map(|(zone, speech)| (zone, GatewaySays::Speech(speech)));
        self.say.extend(speech);
        let logs = self.logs.take_says();
        self.say.extend(logs);
        std::mem::take(&mut self.say)
    }

    fn say_all(&mut self, says: &GatewaySays) {
        let zones = self.zones.iter().filter(|(_, zone)| zone.speaks);
        self.say
            .extend(zones.map(|(zone, _)| (*zone, says.clone())));
    }

    /// The server of `zone` is not there any more.
    pub fn lost(&mut self, zone: Zone) {
        self.logs.lost(zone);
        if let Some(zone) = self.zones.get_mut(&zone) {
            (zone.speaks, zone.others) = (false, false);
        }
    }

    // ---- the players ----

    // ---- the zones ----

    /// Take what the server of `zone` said.
    pub fn hear_zone(&mut self, zone: Zone, says: ZoneSays, now: u64) {
        match says {
            ZoneSays::Begin { level, hash, start } => self.begin(zone, level, hash, start, now),
            ZoneSays::Others(others) => {
                if let Some(zone) = self.zones.get_mut(&zone) {
                    zone.others = others;
                }
            }
            _ if !self.zones.get(&zone).is_some_and(|zone| zone.speaks) => {}
            ZoneSays::News { slot, frames, news } => {
                self.waits.get_or_insert(now);
                if let Some(zone) = self.zones.get_mut(&zone) {
                    zone.slot = slot;
                }
                self.take(zone, *news, frames, now);
            }
            ZoneSays::Speech(speech) => self.take_speech(speech),
            ZoneSays::Log(says) => self.logs.hear(zone, says, now),
            ZoneSays::Layer {
                layer,
                to,
                mut objects,
            } => {
                let before = self.layers.get(&layer).copied();
                let unloads = before.map_or(0, |before| before.unloads);
                // Every zone says it, and players hear it once, also when this was
                // cut off as it happened.
                let is_unloaded = to.unloads > unloads;
                // Each knows only its own objects.
                let zone = self.zones.get_mut(&zone);
                let heard = zone.map(|zone| zone.unloads.insert(layer.clone(), to.unloads));
                if to.unloads > heard.flatten().unwrap_or(0) {
                    objects.back.retain(|id| self.destroyed.remove(id));
                    let destroyed = &self.destroyed;
                    objects.elsewhere.retain(|id| destroyed.contains(id));
                } else {
                    objects = Unloaded::default();
                }
                let to = LayerSetting {
                    unloads: to.unloads.max(unloads),
                    ..to
                };
                self.layers.insert(layer.clone(), to);
                if before != Some(to) || objects != Unloaded::default() {
                    self.orders.push(Order::Layer {
                        layer,
                        to,
                        is_unloaded,
                        objects,
                    });
                }
            }
            ZoneSays::Destroyed { stable_id } => {
                let known = self.ids.get(&stable_id).copied();
                let object = known.and_then(|net| self.objects.get(&net));
                // Another zone that has it knows better.
                let elsewhere = object.is_some_and(|o| o.zone != zone && o.lost.is_none());
                if !elsewhere && self.destroyed.insert(stable_id.clone()) {
                    if let Some(net) = known {
                        self.end(net);
                    }
                    self.orders.push(Order::Destroyed { stable_id });
                }
            }
        }
    }

    fn begin(&mut self, id: Zone, level: Option<String>, hash: Option<u64>, start: bool, now: u64) {
        let Some(zone) = self.zones.get_mut(&id) else {
            return;
        };
        zone.numbers.clear();
        zone.speaks = false;
        self.logs.lost(id);
        self.grounds.begin(id);
        for object in self.objects.values_mut().filter(|object| object.zone == id) {
            object.lost.get_or_insert(now);
        }
        let Some(level) = level else {
            return;
        };
        let is_other = self.level.as_ref().is_some_and(|here| *here != level);
        let is_changed = self.hash.zip(hash).is_some_and(|(here, its)| here != its);
        if is_other || is_changed {
            tracing::error!(
                zone = id.0,
                level,
                "A zone plays another level, or another version of it; it is left out"
            );
            return;
        }
        (zone.speaks, zone.start) = (true, start);
        if self.level.is_none() {
            self.since = self.tick + 1;
            self.level = Some(level.clone());
            self.hash = hash;
            self.orders.push(Order::Level {
                tick: self.since,
                level: Some(level),
                hash,
                start,
            });
        }
        let base = self.base;
        let players = self.players.iter();
        let joined = players.map(|(player, known)| GatewaySays::Joined {
            player: base + player,
            identity: known.identity.clone(),
        });
        self.say.extend(joined.map(|says| (id, says)));
        self.say.push((id, GatewaySays::Log(Says::Hello)));
    }

    fn take(&mut self, zone: Zone, mut news: News, frames: Moves, now: u64) {
        // First, what the rest is relative to.
        let (last, next) = (&mut self.last_number, &mut self.next);
        let grounds = &mut self.grounds;
        news.values
            .retain(|said| !grounds.hear(zone, said, last, next));
        self.grounds.take(zone, frames);
        // Those that are here already, from another zone or from before.
        let mut known = Vec::new();
        for Made {
            net,
            spawn,
            everywhere,
        } in news.made
        {
            let seen = if everywhere {
                Seen::Everyone
            } else {
                Seen::Near
            };
            known.extend(self.meet(zone, net, spawn, seen));
        }
        let mut mail = Vec::new();
        for (player, message) in news.mail {
            match message {
                ServerMessage::Spawn { net, .. } => {
                    known.extend(self.meet(zone, net, message, Seen::By(player)));
                }
                message => mail.push((player, message)),
            }
        }
        for net in known {
            self.check_owner(zone, net, &mail);
        }
        for placed in news.placed {
            self.put(zone, placed);
        }
        for mut said in news.values {
            let Some(net) = self.number(zone, said.net) else {
                continue;
            };
            if let To::Player(player) = said.to {
                // Number 0 is nobody, and so is who plays through another one.
                said.to = To::Player(self.here(player).unwrap_or(0));
            }
            said.net = net;
            if said.field == PLACE && !self.place(zone, &mut said) {
                continue;
            }
            self.next.values.push(said);
        }
        // The same in every zone: the last one to say it counts.
        self.next.states.pieces.extend(news.states.pieces);
        for net in news.gone {
            if let Some(net) = self.leaves(zone, net) {
                self.end(net);
            }
        }
        for net in news.went {
            let left = self.leaves(zone, net);
            if let Some(object) = left.and_then(|net| self.objects.get_mut(&net)) {
                object.lost = Some(now);
            }
        }
        for (player, message) in mail {
            if let Some(player) = self.here(player) {
                self.tell(zone, player, message);
            }
        }
        self.take_players(zone, news.views, news.stood);
        self.take_answers(zone, news.answers);
        self.take_speaks(zone, news.speaks);
        for mut call in news.calls {
            let to = call.to.map(|player| self.here(player));
            let (Some(net), Some(to)) = (
                self.number(zone, call.net),
                to.map_or(Some(None), |to| to.map(Some)),
            ) else {
                continue;
            };
            (call.net, call.call.net, call.to) = (net, net, to);
            self.next.calls.push(call);
        }
    }

    fn number(&self, zone: Zone, there: u32) -> Option<u32> {
        self.zones.get(&zone)?.numbers.get(&there).copied()
    }

    /// `zone` has the object it calls `there`. Returns the number of one that
    /// is not new.
    fn meet(&mut self, zone: Zone, there: u32, spawn: ServerMessage, seen: Seen) -> Option<u32> {
        let ServerMessage::Spawn {
            stable_id, role, ..
        } = &spawn
        else {
            return None;
        };
        // The world has one: that of the zone with the start.
        let start = self.zones.get(&zone).is_some_and(|zone| zone.start);
        if role == GAME_STATE_ROLE && !start {
            return None;
        }
        let stable_id = stable_id.clone();
        self.destroyed.remove(&stable_id);
        if let Some(net) = self.ids.get(&stable_id).copied() {
            let object = self.objects.get_mut(&net)?;
            if object.seen == seen && is_same(&object.spawn, &spawn) {
                (object.zone, object.there, object.lost) = (zone, there, None);
                self.zones.get_mut(&zone)?.numbers.insert(there, net);
                return Some(net);
            }
            self.end(net);
        }
        self.last_number += 1;
        let net = self.last_number;
        self.zones.get_mut(&zone)?.numbers.insert(there, net);
        let mut told = spawn.clone();
        if let ServerMessage::Spawn { net: number, .. } = &mut told {
            *number = net;
        }
        match seen {
            Seen::By(player) => {
                if let Some(player) = self.here(player) {
                    self.next.tell(player, told);
                }
            }
            _ => self.next.made.push(Made {
                net,
                spawn: told,
                everywhere: seen == Seen::Everyone,
            }),
        }
        self.ids.insert(stable_id.clone(), net);
        let object = Object {
            stable_id,
            spawn,
            seen,
            zone,
            there,
            place: None,
            spot: None,
            complained: false,
            owner: None,
            lost: None,
        };
        self.objects.insert(net, object);
        None
    }

    /// Object `net` came to `zone`, which says in `mail` who owns it. It may
    /// be nobody any more.
    fn check_owner(&mut self, zone: Zone, net: u32, mail: &[(u32, ServerMessage)]) {
        let Some(object) = self.objects.get(&net) else {
            return;
        };
        let (Some(owner), there) = (object.owner, object.there) else {
            return;
        };
        let owned = ServerMessage::Owns {
            net: there,
            yours: true,
        };
        let still = mail
            .iter()
            .any(|(player, message)| self.here(*player) == Some(owner) && *message == owned);
        if !still {
            let yours = false;
            self.tell(zone, owner, ServerMessage::Owns { net: there, yours });
        }
    }

    /// What `zone` says of a place, as it is said here.
    fn spot(&self, zone: Zone, there: Spot) -> Option<Spot> {
        let on = self.grounds.key(zone, there.on)?.0;
        Some(Spot { on, ..there })
    }

    /// `said` of `zone` is where an object is that players have wherever it is.
    /// Have it say so by what things are called here.
    fn place(&mut self, zone: Zone, said: &mut Said) -> bool {
        let Some((there, lanes)) = read_place(&said.bytes) else {
            return false;
        };
        let at = [lanes[0], lanes[1], lanes[2]];
        let Some(spot) = self.spot(zone, Spot { on: there.0, at }) else {
            return false;
        };
        said.bytes = write_place(FrameKey(spot.on), &lanes);
        if let Some(object) = self.objects.get_mut(&said.net) {
            object.spot = Some(spot);
        }
        true
    }

    fn put(&mut self, zone: Zone, Placed { net, on, lanes }: Placed) {
        let (there, key) = (net, self.grounds.key(zone, on));
        let net = self.number(zone, there);
        let Some((net, object)) = net.and_then(|net| Some((net, self.objects.get_mut(&net)?)))
        else {
            return;
        };
        let Some(lanes) = lanes else {
            // Its zone's server logged why.
            object.spot = None;
            return self.cells.take_out(&mut object.place);
        };
        let Some(key) = key else {
            // It says what that is before it says that something is on it.
            tracing::debug!(on, "An object is on something that no zone named");
            return;
        };
        let lanes = widen(&self.schema, &lanes);
        object.spot = Some(Spot {
            on: key.0,
            at: [lanes[0], lanes[1], lanes[2]],
        });
        if let Err(why) = self.cells.set(net, key, &mut object.place, &lanes) {
            let said = &mut object.complained;
            self.complaints.hear(why, &object.stable_id, said);
        }
    }

    /// `zone` does not have the object it calls `there` any more. Returns its
    /// number, unless another zone has it by now.
    fn leaves(&mut self, zone: Zone, there: u32) -> Option<u32> {
        let net = self.zones.get_mut(&zone)?.numbers.remove(&there)?;
        let object = self.objects.get(&net)?;
        (object.zone == zone && object.there == there).then_some(net)
    }

    /// Object `net` is no more.
    fn end(&mut self, net: u32) {
        let Some(mut object) = self.objects.remove(&net) else {
            return;
        };
        self.ids.remove(&object.stable_id);
        self.cells.take_out(&mut object.place);
        // A zone that begins again does not know that they had it.
        let mut players = self.players.iter_mut();
        if let Some((here, player)) = players.find(|(_, player)| player.pawn == net) {
            self.next.tell(*here, player.control(0));
        }
        if let Seen::By(player) = object.seen {
            if let Some(player) = self.here(player) {
                let (tick, objects) = (self.tick + 1, vec![net]);
                self.next
                    .tell(player, ServerMessage::Gone { tick, objects });
            }
        }
        let made = self.next.made.len();
        self.next.made.retain(|made| made.net != net);
        if self.next.made.len() == made {
            self.next.gone.push(net);
        } else {
            self.next.values.retain(|said| said.net != net);
        }
    }

    // ---- the ticks ----

    /// What to tell the players' side now, in order.
    pub fn publish(&mut self, now: u64) -> Vec<Order> {
        let logs = self.logs.take_in(now);
        if !logs.is_empty() {
            self.waits.get_or_insert(now);
            self.next.logs.extend(logs);
        }
        let mut orders = std::mem::take(&mut self.orders);
        let Some(waits) = self.waits else {
            return orders;
        };
        let speaking = || self.zones.values().filter(|zone| zone.speaks);
        let newest = speaking().map(|zone| zone.slot).max().unwrap_or(0);
        let all = speaking().all(|zone| zone.slot == newest);
        if !all && now < waits + self.patience {
            return orders;
        }
        self.waits = None;
        self.forget_lost(now);
        self.tick += 1;
        let tick = self.tick;
        for zone in self.zones.values_mut() {
            if !zone.speaks {
                zone.slots.clear();
                continue;
            }
            if zone.slots.len() == KEPT_SLOTS {
                zone.slots.pop_front();
            }
            zone.slots.push_back(zone.slot);
        }
        let mut news = std::mem::take(&mut self.next);
        let views = self.players.iter();
        let views = views.filter_map(|(player, known)| Some((*player, known.view?)));
        news.views = views.collect();
        let has = |id: &str| {
            let object = self.objects.get(self.ids.get(id)?)?;
            object.lost.is_none().then_some(object.zone)
        };
        let speaks = |zone: Zone| self.zones.get(&zone).is_some_and(|zone| zone.speaks);
        let last = &mut self.last_number;
        let frames = self.grounds.publish(now, has, speaks, last, &mut news);
        orders.push(Order::Publish(Box::new(Publication {
            tick,
            slot: newest,
            frame: Some(self.cells.publish()),
            frames,
            news,
        })));
        orders
    }

    /// What `zone` calls the moment `seen` between two ticks here.
    fn slot_of(&self, zone: Zone, seen: f64) -> Option<f64> {
        let slots = &self.zones.get(&zone)?.slots;
        let newest = slots.len().checked_sub(1)?;
        let oldest = f64::from(self.tick) - newest as f64;
        let place = Some((seen - oldest).clamp(0.0, newest as f64));
        let place = place.filter(|place| !place.is_nan())?;
        let at = place as usize;
        let slot = *slots.get(at)?;
        let next = slots.get(at + 1).copied().unwrap_or(slot);
        Some(slot as f64 + next.saturating_sub(slot) as f64 * place.fract())
    }

    /// End what no zone has for too long.
    fn forget_lost(&mut self, now: u64) {
        let waited = |object: &Object| {
            let zone = self.zones.get(&object.zone);
            let speaks = zone.is_none_or(|zone| zone.speaks);
            speaks && object.lost.is_some_and(|since| now > since + GRACE_US)
        };
        let over = self.objects.iter().filter(|(_, object)| waited(object));
        #[expect(
            clippy::needless_collect,
            reason = "ending an object removes it from the map"
        )]
        for net in over.map(|(net, _)| *net).collect::<Vec<_>>() {
            self.end(net);
        }
    }
}

/// Whether players who have one need not be told of the other.
fn is_same(one: &ServerMessage, other: &ServerMessage) -> bool {
    let key = |spawn: &ServerMessage| match spawn {
        ServerMessage::Spawn {
            name,
            class,
            copy_of,
            role,
            schema,
            ..
        } => Some(([name, class, copy_of, role].map(String::clone), *schema)),
        _ => None,
    };
    let (Some((one, before)), Some((other, now))) = (key(one), key(other)) else {
        return false;
    };
    // 0: its script does not run yet.
    one == other && (before == now || before == 0 || now == 0)
}

#[cfg(test)]
#[path = "merge_tests.rs"]
mod tests;
