//! The server's side in the game: who plays, what they said, and when the
//! world is published ([`super::capture`]) for the side that talks to the
//! players: the network thread ([`super::delivery`]), or, in a world in zones,
//! the gateways ([`crate::zones::post`]).

use crate::clock::Instant;
use engine_backend::scene::lock::SceneLockExt as _;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use editor_task_queue::{ServiceDescription, ServiceHandle, ThreadRole};
use engine_backend::scene::level_streaming::layers::{self, LayerSetting};
use engine_backend::scene::StableId;
use parking_lot::Mutex;
use pulsar_class::replication::{self, PlayerId};
use pulsar_net::game::Host;
use pulsar_scene_model::helm::Helm;
use pulsar_scene_model::past::Lies;
use pulsar_scene_model::piloted::{Ask, Piloted};
use pulsar_scene_model::talk;
use pulsar_scenedb::cells::{Fanout, Place, Range};
use pulsar_scenedb::{ChangeCursor, Entity, World};

use super::across::{Across, Near};
use super::delivery::{Delivery, Shown};
use super::door::Door;
use super::fields::{Fields, PropertyWatch};
use super::frames::Frames;
use super::grid::{Complaints, Grid};
use super::logs::Told;
use super::on::{Base, On};
use super::orders::{Heard, Order, Speaks, Spot, To, Unloaded};
use super::protocol::{ServerMessage, Steered};
use super::refused::RefusedPlayers;
use super::status::ServerStatus;
use super::{layout, schema, Lanes, NetSettings, PlayerLoad, ServerStats};
use crate::scripting::{ArrivedCall, Caller, ScriptDriver};
use crate::tick::TickLoop;
use crate::zones::{Zone, ZoneMap};

/// Which players have an object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Seen {
    /// Those near it.
    Near,
    Everyone,
    /// This one alone.
    By(u32),
}

impl Seen {
    pub fn audience(self) -> To {
        match self {
            Seen::Near => To::Near,
            Seen::Everyone => To::Everyone,
            Seen::By(player) => To::Player(player),
        }
    }
}

pub(super) struct Object {
    pub net: u32,
    /// Where it is in the grid, if only players near it have it.
    pub place: Option<Place>,
    /// It was logged that the grid does not take it where it is.
    pub complained: bool,
    /// Where it was in the world at the last send.
    pub stood: Option<Stood>,
    /// What its plugin last had to say to the player who steers it.
    pub answered: Vec<u8>,
    /// Where it is, as players are told.
    pub spot: Option<Spot>,
    /// Its transform as last said, if it is not in the grid.
    pub said_place: Vec<u8>,
    /// What that was relative to.
    pub on: On,
    /// What it is loose on.
    pub base: Option<Base>,
    pub stable_id: String,
    pub seen: Seen,
    /// The player on another machine it belongs to.
    pub owner: Option<u32>,
    pub fields: Fields,
    /// How many values it said at first.
    pub values: u16,
}

/// Where an object is, as [`Server::remember`] last saw it.
#[derive(Clone, Copy)]
pub(super) struct Stood {
    /// Its own transform, if that is where it is in the world.
    pub free: Option<Lanes>,
    pub lies: Lies,
}

/// A player who is in the level.
#[derive(Default)]
pub(super) struct Seat {
    /// The number of what they were last told they control, 0 for nothing.
    pub told: u32,
    /// The object with that number, and how many they had with it.
    pub pawn: Option<Entity>,
    pub turn: u32,
    /// The last step of it they were told of.
    pub answered: u32,
    /// Who they are.
    pub identity: String,
}

/// What a player asks of the character they got in a turn: the turn, the
/// number of the first ask, and the asks.
type Asks = (u32, u32, u32, Vec<Ask>);

/// `player` asks something of `object`: heard where it is theirs, and its
/// plugin has them steer it.
fn steer(world: &mut World, player: PlayerId, number: u32, object: Entity, asks: Vec<u8>) {
    if replication::owner_of(world, object) != Some(player) {
        return;
    }
    if let Some(mut helm) = world.get_mut::<Helm>(object) {
        helm.hear(player, number, asks);
    }
}

/// The number of a player on another machine, on the network.
pub(super) fn away(player: PlayerId) -> Option<u32> {
    u32::try_from(player).ok().filter(|player| *player != 0)
}

pub(super) struct Server {
    pub(super) settings: NetSettings,
    pub(super) grid: Grid,
    pub(super) objects: HashMap<Entity, Object>,
    /// [`Object::net`] of each.
    pub(super) numbers: HashMap<Entity, u32>,
    /// Taken in since the last send.
    pub(super) new: Vec<Entity>,
    /// Follows the [`ReplicationComponent`]s, once it was opened.
    pub(super) rules: Option<ChangeCursor>,
    /// The object each of them is on: one that is removed cannot tell.
    pub(super) ruled: HashMap<Entity, Entity>,
    pub(super) watch: PropertyWatch,
    /// Follows who owns what, once it was opened.
    pub(super) owners: Option<ChangeCursor>,
    /// What was told of the components' logs. In a zone `tick::zones::logs`
    /// tells of them.
    pub(super) logs: Told,
    /// The players were told of what plugins simulate.
    pub(super) told_states: bool,
    /// Whether there was a player at this send.
    pub(super) has_players: bool,
    /// What play changed in the level's scenery.
    pub(super) scenery: super::scenery::Told,
    /// It was said that a zone does not tell of that.
    pub(super) said_no_states: bool,
    /// Where the copies of the objects next to this zone were at the last send.
    pub(super) copies: HashMap<Entity, Stood>,
    /// Who is in the level.
    pub(super) players: BTreeMap<u32, Seat>,
    /// Who must leave, and what they are told.
    pub(super) turned_away: Vec<(u32, ServerMessage)>,
    /// Who is not let in. A zone's is empty: its gateways have it.
    refused: Arc<RefusedPlayers>,
    /// The objects that do as players ask ([`Piloted`]).
    pub(super) piloted: HashSet<Entity>,
    /// Who may hear each player, as last said.
    pub(super) speaks: BTreeMap<u32, Speaks>,
    /// Somebody plays on this machine too.
    pub(super) someone_plays: bool,
    /// Every object is looked at again.
    pub(super) start_over: bool,
    pub(super) level: Option<String>,
    /// The tick at which it began.
    pub(super) since: u32,
    /// The objects the level came with, which clients have too: what they must
    /// be told about when one is destroyed. `None` before the first tick.
    pub(super) placed: Option<HashSet<String>>,
    /// The layers of the level that play set, as last told.
    layers: BTreeMap<String, LayerSetting>,
    /// What the level began with, from a save.
    layers_before: BTreeMap<String, LayerSetting>,
    pub(super) next_id: u32,
    pub(super) tick: u32,
    pub(super) next_send_us: u64,
    pub(super) complaints: Complaints,
    pub(super) orders: Option<Sender<Order>>,
    /// What the players said.
    pub(super) heard: Receiver<Heard>,
    pub(super) thread: Option<ServiceHandle<()>>,
    pub(super) shown: Arc<Mutex<Shown>>,
    pub(super) capture: Duration,
    /// This server has one zone of its world: gateways talk to the players,
    /// with numbers of their own for the objects.
    pub(super) zone: bool,
    /// What replicated objects are relative to, as the players know it.
    pub(super) frames: Frames,
    /// Where the rigid frames that are not replicated were at the last send.
    pub(super) stood_frames: HashMap<Entity, Stood>,
    /// What it and the zones next to it tell each other.
    pub(super) across: Option<Across>,
    /// The span of time of the last send, which servers of one world count
    /// alike.
    pub(super) slot: u64,
}

impl Server {
    /// Serve the players of `host` on a thread of its own. `started` is when
    /// the session's clock was 0.
    /// Those of `refused` are not let in.
    pub fn new(
        host: Host,
        settings: NetSettings,
        started: Instant,
        refused: Arc<RefusedPlayers>,
        about: ServerStatus,
    ) -> std::io::Result<Self> {
        let layout = layout(settings.position_step, settings.cell_size);
        let grid = Grid::arena(&layout);
        let radius = f64::from(settings.radius);
        let range = Range {
            enter: radius,
            exit: radius + f64::from(settings.margin),
            max_objects: settings.max_entities,
        };
        let world = Fanout::new(&layout, range);
        let (orders, receiver) = channel();
        let (hear, heard) = channel();
        let shown = Arc::new(Mutex::new(Shown::default()));
        let delivery = Delivery::new(
            host,
            settings,
            world,
            (receiver, hear),
            shown.clone(),
            started,
        )
        .refusing(Arc::clone(&refused))
        .telling(about);
        let description = ServiceDescription::new(
            "Multiplayer server",
            "multiplayer",
            "Game server net",
            ThreadRole::Io,
        )
        .owner("game");
        let thread = editor_task_queue::spawn_service(description, move |ctx| {
            delivery.run(|| ctx.heartbeat());
        })?;
        let mut server = Self::of(settings, grid, (orders, heard), shown);
        server.thread = Some(thread);
        server.refused = refused;
        Ok(server)
    }

    /// The server of a zone: what it tells goes to `orders`, and what players
    /// say comes from `heard`.
    pub fn of_zone(
        settings: NetSettings,
        across: Across,
        ends: (Sender<Order>, Receiver<Heard>),
        thread: ServiceHandle<()>,
    ) -> Self {
        let grid = Grid::told(schema(settings.position_step));
        let mut server = Self::of(settings, grid, ends, Arc::default());
        server.zone = true;
        server.across = Some(across);
        server.thread = Some(thread);
        server
    }

    fn of(
        settings: NetSettings,
        grid: Grid,
        (orders, heard): (Sender<Order>, Receiver<Heard>),
        shown: Arc<Mutex<Shown>>,
    ) -> Self {
        Self {
            settings,
            grid,
            objects: HashMap::new(),
            numbers: HashMap::new(),
            new: Vec::new(),
            rules: None,
            ruled: HashMap::new(),
            watch: PropertyWatch::new(),
            owners: None,
            logs: Told::default(),
            told_states: false,
            has_players: false,
            scenery: Default::default(),
            said_no_states: false,
            copies: HashMap::new(),
            players: BTreeMap::new(),
            turned_away: Vec::new(),
            refused: Arc::default(),
            piloted: HashSet::new(),
            speaks: BTreeMap::new(),
            someone_plays: false,
            start_over: true,
            level: None,
            since: 0,
            placed: None,
            layers: BTreeMap::new(),
            layers_before: BTreeMap::new(),
            next_id: 1,
            tick: 0,
            next_send_us: 0,
            complaints: Complaints::default(),
            orders: Some(orders),
            heard,
            thread: None,
            shown,
            capture: Duration::ZERO,
            zone: false,
            across: None,
            frames: Frames::default(),
            stood_frames: HashMap::new(),
            slot: 0,
        }
    }

    pub fn player_loads(&self) -> Vec<PlayerLoad> {
        self.shown.lock().loads.clone()
    }

    pub fn stats(&self) -> ServerStats {
        let mut stats = self.shown.lock().stats;
        stats.times.capture = self.capture;
        stats
    }

    pub fn counts(&self) -> (usize, usize) {
        let players = if self.zone {
            let seats = self.players.values();
            seats.filter(|seat| seat.pawn.is_some()).count()
        } else {
            self.shown.lock().players
        };
        (players, self.objects.len())
    }

    pub(super) fn order(&self, order: Order) {
        // The thread ends only with this side, or by a panic it reports.
        if let Some(orders) = &self.orders {
            let _ = orders.send(order);
        }
    }

    /// Start over when the game changed level.
    fn follow_level(&mut self, game: &TickLoop) {
        let same = game.current_level() == self.level.as_deref();
        if same && self.placed.is_some() {
            return;
        }
        let store = game.scene_store.read_traced();
        let ids = store.world.query::<&StableId>();
        self.placed = Some(match game.objects_of_zones() {
            Some(objects) => objects.clone(),
            None => ids.map(|(_, id)| id.0.clone()).collect(),
        });
        if same {
            return;
        }
        for (_, object) in self.objects.drain() {
            object.fields.unwatch(&mut self.watch);
            self.grid.remove(object.net, object.place);
        }
        self.numbers.clear();
        self.copies.clear();
        self.stood_frames.clear();
        self.frames = Frames::default();
        self.rules = None;
        self.logs = Told::default();
        self.told_states = false;
        self.start_over = true;
        let across = self.across.as_mut();
        let says = across
            .map(|across| across.start_over(game.folders_of_zones().cloned().unwrap_or_default()));
        for (zone, says) in says.unwrap_or_default() {
            self.order(Order::Near(zone, says));
        }
        // They join again when they have loaded it.
        self.players.clear();
        self.piloted.clear();
        self.speaks.clear();
        self.layers.clear();
        self.layers_before = layers::set_by_play(&store.world);
        self.level = game.current_level().map(str::to_owned);
        // The next one published.
        self.since = self.tick + 1;
        let start = game.scripts.as_ref().is_some_and(|driver| {
            let driver = driver.lock().unwrap_or_else(|p| p.into_inner());
            driver.has_start()
        });
        self.order(Order::Level {
            tick: self.since,
            level: self.level.clone(),
            hash: game.level_hash(),
            start,
        });
        for stable_id in game.ended_before() {
            self.order(Order::Destroyed { stable_id });
        }
    }

    /// Have the players' characters do as they ask, and nobody else's: a
    /// player does not say whose character they mean.
    fn pilot(&mut self, game: &TickLoop, world: &mut World, asks: Vec<Asks>) {
        let pawns: HashSet<Entity> = self.players.values().filter_map(|seat| seat.pawn).collect();
        for before in self.piloted.difference(&pawns) {
            if world.is_alive(*before) {
                world.remove::<Piloted>(*before);
            }
        }
        for pawn in pawns.difference(&self.piloted) {
            if world.is_alive(*pawn) {
                let stood = self.zone.then(|| Self::stood_before(game, world, *pawn));
                let stood = stood.flatten();
                world.insert(*pawn, stood.unwrap_or_else(Piloted::followed));
            }
        }
        self.piloted = pawns;
        for (player, turn, first, asks) in asks {
            let seat = self.players.get(&player).filter(|seat| seat.turn == turn);
            let pawn = seat.and_then(|seat| seat.pawn);
            if let Some(mut piloted) = pawn.and_then(|pawn| world.get_mut::<Piloted>(pawn)) {
                piloted.hear(first, asks);
            }
        }
    }

    /// The character `pawn` of a player who came from another zone, as it was
    /// there.
    fn stood_before(game: &TickLoop, world: &World, pawn: Entity) -> Option<Piloted> {
        let player = replication::owner_of(world, pawn)?;
        let identity = replication::identity_of(world, player)?;
        let driver = game.scripts.as_ref()?;
        let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
        Some(driver.take_stood(world, identity)?.go_on())
    }

    /// The borders between the zones of the world are those of `map` now.
    pub fn set_zone_map(
        &mut self,
        map: &Arc<ZoneMap>,
        world: &mut World,
        driver: &mut ScriptDriver,
    ) {
        let servers = map.zones().map(|zone| (zone, map.address(zone).to_owned()));
        self.order(Order::Servers(servers.collect()));
        let Some(across) = &mut self.across else {
            return;
        };
        for (zone, says) in across.set_map(Arc::clone(map), world, driver) {
            self.order(Order::Near(zone, says));
        }
    }

    /// Take what the zones next to this one said.
    fn hear_neighbours(
        &mut self,
        game: &TickLoop,
        driver: &mut ScriptDriver,
        near: Vec<(Zone, Near)>,
    ) {
        let Some(across) = &mut self.across else {
            return;
        };
        if self.level.is_none() || (near.is_empty() && across.is_settled()) {
            return;
        }
        let seconds = self.settings.send_interval_us as f32 / 1e6;
        let mut store = game.scene_store.write_traced();
        for (zone, says) in near {
            across.hear(zone, says, (&mut store.world, driver), seconds);
        }
        let says = across.settle(&mut store.world, driver);
        drop(store);
        for (zone, says) in says {
            self.order(Order::Near(zone, says));
        }
    }

    /// Take what the players said since the last tick to the scripts.
    fn hear(&mut self, game: &TickLoop) {
        let Some(driver) = &game.scripts else {
            return;
        };
        let (mut asked, mut known) = (Vec::new(), Vec::new());
        let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
        let (mut near, mut voices, mut steers) = (Vec::new(), Vec::new(), Vec::new());
        for heard in self.heard.try_iter() {
            match heard {
                Heard::Near(zone, says) => near.push((zone, says)),
                Heard::Met(zone) => {
                    if let Some(across) = &mut self.across {
                        across.met(zone);
                    }
                }
                Heard::Lost(zone) => {
                    if let Some(across) = &mut self.across {
                        across.lost(zone);
                    }
                }
                Heard::Ready {
                    player,
                    since,
                    identity,
                } if since.is_none_or(|since| since == self.since) => {
                    // Whoever plays has what is theirs once; within one
                    // server or gateway, the network thread sees to that.
                    let mut seats = self.players.iter();
                    let before = seats
                        .find(|(other, seat)| **other != player && seat.identity == identity)
                        .map(|(other, _)| *other);
                    if let Some(before) = before {
                        self.players.remove(&before);
                        let reason = "You joined again from somewhere else".to_owned();
                        let refused = ServerMessage::Refused { reason };
                        self.turned_away.push((before, refused));
                        driver.part_with(PlayerId::from(before));
                    }
                    self.players.entry(player).or_default().identity = identity.clone();
                    known.push((player, identity));
                }
                // It has not heard yet that the level is another one.
                Heard::Ready { .. } => {}
                Heard::Left { player } => {
                    self.players.remove(&player);
                    driver.part_with(PlayerId::from(player));
                }
                Heard::Asks {
                    player,
                    turn,
                    first,
                    asks,
                } => asked.push((player, turn, first, asks)),
                Heard::Steers {
                    player,
                    number,
                    steered,
                } => {
                    let there = |one: Steered| Some((driver.numbered(one.net)?, one.asks));
                    let player = PlayerId::from(player);
                    let known = steered.into_iter().filter_map(there);
                    steers.extend(known.map(|(object, asks)| (player, number, object, asks)));
                }
                Heard::Voice(voice) => voices.push(voice),
                // Of a gateway's network thread, not a game's.
                Heard::Speech(_) => {}
                Heard::Call { player, call } => {
                    if let Some(entity) = driver.numbered(call.net) {
                        driver.hear_call(ArrivedCall {
                            entity,
                            function: call.function,
                            args: call.args,
                            from: Caller::Player(PlayerId::from(player)),
                            seen: call.seen,
                        });
                    }
                }
            }
        }
        let players: BTreeSet<PlayerId> = self
            .players
            .keys()
            .map(|player| PlayerId::from(*player))
            .collect();
        driver.seat_players(&players);
        self.hear_neighbours(game, &mut driver, near);
        drop(driver);
        if !players.is_empty() || !self.piloted.is_empty() || !known.is_empty() {
            let mut store = game.scene_store.write_traced();
            for (player, identity) in known {
                replication::set_identity(&mut store.world, PlayerId::from(player), Some(identity));
            }
            self.pilot(game, &mut store.world, asked);
            for (player, number, object, asks) in steers {
                steer(&mut store.world, player, number, object, asks);
            }
        }
        if self.someone_plays {
            let heard = voices.into_iter().map(|voice| talk::Heard {
                player: i64::from(voice.player),
                character: self.players.get(&voice.player).and_then(|seat| seat.pawn),
                by_channel: voice.by_channel,
                packet: voice.packet,
            });
            let said = talk::exchange(&mut game.scene_store.write_traced().world, heard);
            if !said.is_empty() {
                self.order(Order::Say(said));
            }
        }
    }

    /// Tell the players of the layers play set since the last time.
    fn tell_layers(&mut self, game: &TickLoop) {
        let set = layers::set_by_play(&game.scene_store.read_traced().world);
        if set == self.layers {
            return;
        }
        for (layer, to) in &set {
            let before = self.layers.get(layer);
            if before == Some(to) {
                continue;
            }
            // What was unloaded before the level began is no news.
            let known = before.or_else(|| self.layers_before.get(layer));
            let unloads = known.map_or(0, |known| known.unloads);
            let is_unloaded = to.unloads > unloads;
            let level = game.level_streaming().filter(|_| is_unloaded);
            let objects = level.map(|level| {
                let (back, elsewhere) = level.objects_of_layer(layer);
                Unloaded { back, elsewhere }
            });
            self.order(Order::Layer {
                layer: layer.clone(),
                to: *to,
                is_unloaded,
                objects: objects.unwrap_or_default(),
            });
        }
        self.layers = set;
    }

    /// Publish the world when a send is due. While a level loads there is
    /// nothing to publish; the players are kept by the network thread.
    pub fn tick(&mut self, game: &mut TickLoop, now: u64, loading: bool) {
        if loading {
            return;
        }
        self.follow_level(game);
        self.hear(game);
        for stable_id in game.take_told_of_ended() {
            self.order(Order::Destroyed { stable_id });
        }
        self.tell_layers(game);
        if self.zone {
            let slot = super::slots::slot_now(self.settings.send_interval_us);
            if slot == self.slot {
                return;
            }
            self.slot = slot;
        } else if now < self.next_send_us {
            return;
        } else {
            self.next_send_us = now.max(self.next_send_us + self.settings.send_interval_us);
        }
        let start = Instant::now();
        self.tick += 1;
        self.look_at_scenery(game, now);
        let destroyed = self.capture(game);
        self.capture = start.elapsed();
        game.note_ended(destroyed);
    }

    /// The player leaves, and with `for_good` is not let in again.
    pub fn remove(&mut self, player: PlayerId, reason: &str, for_good: bool) -> Result<(), String> {
        if player == 0 && self.someone_plays {
            return Err("The player who hosts the game cannot be removed".to_owned());
        }
        let number = away(player).filter(|number| self.players.contains_key(number));
        let Some(number) = number else {
            return Err(format!("There is no player {player}"));
        };
        let reason = reason.to_owned();
        let refused = match for_good {
            true => ServerMessage::RefusedForGood { reason },
            false => ServerMessage::Refused { reason },
        };
        self.turned_away.push((number, refused));
        Ok(())
    }

    /// The session ends: every player leaves the level.
    pub fn part_all(&mut self, driver: &mut ScriptDriver) {
        let players: Vec<_> = self.players.keys().copied().collect();
        self.players.clear();
        for player in players {
            driver.part_with(PlayerId::from(player));
        }
    }

    /// Tell the players, and wait until that is sent.
    pub fn close(&mut self) {
        self.orders = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Door for Server {
    fn who(&self) -> Vec<(u32, Option<String>)> {
        self.shown.lock().who.clone()
    }

    fn refused(&self) -> &RefusedPlayers {
        &self.refused
    }

    fn tell(&self, order: Order) {
        self.order(order);
    }
}
