//! The server's side in the game: what is replicated, read from the world and
//! published for the network thread ([`super::delivery`]).

use crate::clock::Instant;
use engine_backend::scene::lock::SceneLockExt as _;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use editor_task_queue::{ServiceDescription, ServiceHandle, ThreadRole};
use engine_backend::scene::{SceneWorldExt, StableId};
use parking_lot::Mutex;
use pulsar_class::replication::{self, CopyOf, Owner, PlayerId};
use pulsar_class::{ReplicationComponent, SeenBy};
use pulsar_net::game::Host;
use pulsar_scene_model::piloted::{Ask, Piloted};
use pulsar_scene_model::{attachments, Transform};
use pulsar_scenedb::{ChangeCursor, ChangeRead, Entity, World};
use pulsar_script_runtime::WireEntity;
use pulsar_script_vm::ReplicateTo;
use pulsar_state_sync::cells::{Audience, Fanout, Place, Publisher, Range, Value as CellValue};
use pulsar_traits::builtin::{
    GAME_MODE_ROLE, GAME_STATE_ROLE, PLAYER_CHARACTER_ROLE, PLAYER_CONTROLLER_ROLE,
};

use super::delivery::{Delivery, Heard, Made, Order, Passed, Publication, Shown};
use super::fields::{self, Fields, PropertyWatch};
use super::protocol::{encode, Call, ServerMessage, Stood};
use super::{lanes_of, layout, NetSettings, Replicated, ServerStats};
use crate::roles::RoleEntity;
use crate::scripting::remote::CallTo;
use crate::scripting::{ArrivedCall, ScriptDriver};
use crate::tick::TickLoop;

/// Which players have an object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
    /// Those near it.
    Near,
    Everyone,
    /// This one alone.
    By(u32),
}

impl Seen {
    fn audience(self) -> Audience {
        match self {
            Seen::Near => Audience::Near,
            Seen::Everyone => Audience::Everyone,
            Seen::By(player) => Audience::Player(player),
        }
    }
}

struct Object {
    net: u32,
    /// Where it is in the grid, if only players near it have it.
    place: Option<Place>,
    /// Its transform as last said, if it is not in the grid.
    said_place: Vec<u8>,
    stable_id: String,
    seen: Seen,
    /// The player on another machine it belongs to.
    owner: Option<u32>,
    fields: Fields,
    /// How many values it said at first.
    values: u16,
}

/// A player who is in the level.
#[derive(Default)]
struct Seat {
    /// The number of what they were last told they control, 0 for nothing.
    told: u32,
    /// The object with that number, and how many they had with it.
    pawn: Option<Entity>,
    turn: u32,
    /// The last step of it they were told of.
    answered: u32,
}

/// What a player asks of the character they got in a turn: the turn, the
/// number of the first ask, and the asks.
type Asks = (u32, u32, u32, Vec<Ask>);

/// What one capture found.
#[derive(Default)]
struct News {
    made: Vec<Made>,
    values: Vec<CellValue>,
    gone: Vec<u32>,
    /// Messages for one player.
    mail: Vec<(u32, Vec<u8>)>,
}

impl News {
    fn tell(&mut self, player: u32, message: &ServerMessage) {
        self.mail.push((player, encode(message)));
    }
}

/// The number of a player on another machine, on the network.
fn away(player: PlayerId) -> Option<u32> {
    u32::try_from(player).ok().filter(|player| *player != 0)
}

pub(super) struct Server {
    settings: NetSettings,
    publisher: Publisher,
    objects: HashMap<Entity, Object>,
    /// [`Object::net`] of each.
    numbers: HashMap<Entity, u32>,
    /// Taken in since the last send.
    new: Vec<Entity>,
    /// Follows the [`ReplicationComponent`]s, once it was opened.
    rules: Option<ChangeCursor>,
    /// The object each of them is on: one that is removed cannot tell.
    ruled: HashMap<Entity, Entity>,
    watch: PropertyWatch,
    /// Follows who owns what, once it was opened.
    owners: Option<ChangeCursor>,
    /// Who is in the level.
    players: BTreeMap<u32, Seat>,
    /// The objects that do as players ask ([`Piloted`]).
    piloted: HashSet<Entity>,
    /// Every object is looked at again.
    start_over: bool,
    level: Option<String>,
    /// The tick at which it began.
    since: u32,
    /// The objects the level came with, which clients have too: what they must
    /// be told about when one is destroyed. `None` before the first tick.
    placed: Option<HashSet<String>>,
    next_id: u32,
    tick: u32,
    next_send_us: u64,
    full: bool,
    orders: Option<Sender<Order>>,
    /// What the players said.
    heard: Receiver<Heard>,
    thread: Option<ServiceHandle<()>>,
    shown: Arc<Mutex<Shown>>,
    capture: std::time::Duration,
}

impl Server {
    /// Serve the players of `host` on a thread of its own. `started` is when
    /// the session's clock was 0.
    pub fn new(host: Host, settings: NetSettings, started: Instant) -> std::io::Result<Self> {
        let layout = layout(settings.position_step, settings.cell_size);
        let publisher = Publisher::new(layout.clone());
        let radius = f64::from(settings.radius);
        let range = Range {
            enter: radius,
            exit: radius + f64::from(settings.margin),
            max_objects: settings.max_entities,
        };
        let world = Fanout::new(layout, publisher.arena(), range);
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
        );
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
        Ok(Self {
            settings,
            publisher,
            objects: HashMap::new(),
            numbers: HashMap::new(),
            new: Vec::new(),
            rules: None,
            ruled: HashMap::new(),
            watch: PropertyWatch::new(),
            owners: None,
            players: BTreeMap::new(),
            piloted: HashSet::new(),
            start_over: true,
            level: None,
            since: 0,
            placed: None,
            next_id: 1,
            tick: 0,
            next_send_us: 0,
            full: false,
            orders: Some(orders),
            heard,
            thread: Some(thread),
            shown,
            capture: std::time::Duration::ZERO,
        })
    }

    pub fn stats(&self) -> ServerStats {
        let mut stats = self.shown.lock().stats;
        stats.times.capture = self.capture;
        stats
    }

    pub fn counts(&self) -> (usize, usize) {
        (self.shown.lock().players, self.objects.len())
    }

    fn order(&self, order: Order) {
        // The thread ends only with this side, or by a panic it reports.
        if let Some(orders) = &self.orders {
            let _ = orders.send(order);
        }
    }

    /// Read what moved, changed, appeared and went since the last send, and
    /// publish it.
    fn capture(&mut self, game: &TickLoop) {
        let mut driver = game
            .scripts
            .as_ref()
            .map(|driver| driver.lock().unwrap_or_else(|p| p.into_inner()));
        let mut driver = driver.as_deref_mut();
        let store = game.scene_store.read_traced();
        let world = &store.world;
        let mut news = News::default();
        for entity in self.candidates(world, driver.as_deref_mut()) {
            self.judge(world, driver.as_deref(), entity, &mut news);
        }
        self.drop_lost(world, game, &mut news);
        self.read_owners(world, &mut news);
        self.read_places(world, &mut news);
        self.read_fields(world, driver.as_deref(), &mut news);
        if let Some(driver) = driver.as_deref_mut() {
            let new = self.new.iter();
            let new = new.filter_map(|entity| Some((*self.numbers.get(entity)?, *entity)));
            driver.number(new, &news.gone);
        }
        for entity in std::mem::take(&mut self.new) {
            let Some(object) = self.objects.get(&entity) else {
                continue;
            };
            let spawn = introduction(world, driver.as_deref(), entity, object);
            match object.seen {
                // Before what is said of it there.
                Seen::By(player) => news.mail.insert(0, (player, spawn)),
                seen => news.made.push(Made {
                    net: object.net,
                    spawn,
                    everywhere: seen == Seen::Everyone,
                }),
            }
        }
        let views = self.read_players(world, driver.as_deref(), &mut news);
        let stood = self.read_stands(world);
        let calls = driver.map_or_else(Vec::new, |driver| self.read_calls(world, driver));
        let changes = self.publisher.publish(self.tick);
        self.order(Order::Publish(Publication {
            tick: self.tick,
            changes,
            made: news.made,
            values: news.values,
            gone: news.gone,
            mail: news.mail,
            calls,
            stood,
            views,
        }));
    }

    /// The objects that may have to be replicated, or not any more, since the
    /// last call.
    fn candidates(&mut self, world: &World, driver: Option<&mut ScriptDriver>) -> Vec<Entity> {
        let marked = world.query::<&Replicated>().map(|(entity, _)| entity);
        let roles = world.query::<&RoleEntity>().map(|(entity, _)| entity);
        let mut all: Vec<Entity> = marked
            .chain(roles)
            .filter(|entity| !self.objects.contains_key(entity))
            .collect();
        if let Some(driver) = driver {
            all.extend(driver.take_starts(std::mem::take(&mut self.start_over)));
        }
        let mut changes = Vec::new();
        let complete = self.rules.as_mut().is_some_and(|cursor| {
            matches!(
                world.read_changes(cursor, &mut changes),
                ChangeRead::Complete
            )
        });
        if complete {
            let owners = changes.iter().filter_map(|change| {
                let owner = attachments::owner_of(world, change.entity);
                owner.or_else(|| self.ruled.remove(&change.entity))
            });
            all.extend(owners);
        } else {
            self.rules = Some(world.open_change_cursor::<ReplicationComponent>());
            self.ruled.clear();
            let rules = world.query::<&ReplicationComponent>();
            all.extend(rules.filter_map(|(rule, _)| attachments::owner_of(world, rule)));
        }
        all.sort_unstable_by_key(|entity| entity.bits());
        all.dedup();
        all
    }

    /// Take `entity` in, or let it go, by what it says now.
    fn judge(
        &mut self,
        world: &World,
        driver: Option<&ScriptDriver>,
        entity: Entity,
        news: &mut News,
    ) {
        let rule = world.is_alive(entity).then(|| {
            for instance in attachments::instances(world, entity) {
                if world.get::<ReplicationComponent>(instance).is_some() {
                    self.ruled.insert(instance, entity);
                }
            }
            seen(world, driver, entity)
        });
        let rule = rule.flatten();
        if self.objects.get(&entity).map(|object| object.seen) == rule {
            return;
        }
        if let Some(object) = self.objects.remove(&entity) {
            self.let_go(entity, object, news);
        }
        let (Some(seen), Some(stable_id)) = (rule, world.stable_id_of(entity)) else {
            return;
        };
        let object = Object {
            net: self.next_id,
            place: None,
            said_place: Vec::new(),
            stable_id: stable_id.to_owned(),
            seen,
            owner: replication::owner_of(world, entity).and_then(away),
            fields: Fields::new(world, driver, entity, &mut self.watch),
            values: 0,
        };
        self.next_id += 1;
        if let Some(owner) = object.owner {
            let net = object.net;
            news.tell(owner, &ServerMessage::Owns { net, yours: true });
        }
        self.numbers.insert(entity, object.net);
        self.objects.insert(entity, object);
        self.new.push(entity);
    }

    fn let_go(&mut self, entity: Entity, object: Object, news: &mut News) {
        self.numbers.remove(&entity);
        news.gone.push(object.net);
        object.fields.unwatch(&mut self.watch);
        if let Some(place) = object.place {
            self.publisher.remove(place);
        }
        if let Seen::By(player) = object.seen {
            let gone = ServerMessage::Gone {
                tick: self.tick,
                objects: vec![object.net],
            };
            news.tell(player, &gone);
        }
    }

    /// Tell the players what became theirs, and what is not any more.
    fn read_owners(&mut self, world: &World, news: &mut News) {
        let mut changes = Vec::new();
        let same = self.owners.as_mut().is_some_and(|cursor| {
            let read = world.read_changes(cursor, &mut changes);
            matches!(read, ChangeRead::Complete) && changes.is_empty()
        });
        if same {
            return;
        }
        if self.owners.is_none() {
            self.owners = Some(world.open_change_cursor::<Owner>());
        }
        for (entity, object) in &mut self.objects {
            let owner = replication::owner_of(world, *entity).and_then(away);
            if owner == object.owner {
                continue;
            }
            object.fields.change_owner();
            let net = object.net;
            if let Some(before) = std::mem::replace(&mut object.owner, owner) {
                news.tell(before, &ServerMessage::Owns { net, yours: false });
            }
            if let Some(owner) = owner {
                news.tell(owner, &ServerMessage::Owns { net, yours: true });
            }
        }
    }

    /// Tell the players what they control; where each of them is.
    fn read_players(
        &mut self,
        world: &World,
        driver: Option<&ScriptDriver>,
        news: &mut News,
    ) -> Vec<(u32, [f64; 3])> {
        let mut views = Vec::new();
        for (player, seat) in &mut self.players {
            let pawn = driver.and_then(|driver| driver.character_of(PlayerId::from(*player)));
            let transform = pawn.and_then(|pawn| world.get::<Transform>(pawn));
            if let Some(transform) = transform {
                views.push((
                    *player,
                    pulsar_scenedb::SharedCell::load(transform).position,
                ));
            }
            let net = pawn.and_then(|pawn| self.numbers.get(&pawn).copied());
            let net = net.unwrap_or(0);
            if net != seat.told {
                *seat = Seat {
                    told: net,
                    pawn: pawn.filter(|_| net != 0),
                    turn: seat.turn + 1,
                    answered: 0,
                };
                let turn = seat.turn;
                news.tell(*player, &ServerMessage::Controls { net, turn });
            }
        }
        views
    }

    /// How the players' characters stand after what they asked.
    fn read_stands(&mut self, world: &World) -> Vec<(u32, Stood)> {
        let seats = self.players.iter_mut();
        let stood = seats.filter_map(|(player, seat)| {
            let (number, stand) = world.get::<Piloted>(seat.pawn?)?.stand()?;
            let new = number > std::mem::replace(&mut seat.answered, number);
            new.then(|| (*player, Stood::new(seat.turn, number, stand)))
        });
        stood.collect()
    }

    /// Have the players' characters do as they ask, and nobody else's: a
    /// player does not say whose character they mean.
    fn pilot(&mut self, world: &mut World, asks: Vec<Asks>) {
        let pawns: HashSet<Entity> = self.players.values().filter_map(|seat| seat.pawn).collect();
        for before in self.piloted.difference(&pawns) {
            if world.is_alive(*before) {
                world.remove::<Piloted>(*before);
            }
        }
        for pawn in pawns.difference(&self.piloted) {
            if world.is_alive(*pawn) {
                world.insert(*pawn, Piloted::followed());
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

    /// What scripts called that runs on the players' machines.
    fn read_calls(&self, world: &World, driver: &mut ScriptDriver) -> Vec<Passed> {
        let mut calls = Vec::new();
        for (function, call) in driver.take_calls() {
            let to = match call.to {
                CallTo::Everyone => None,
                CallTo::Player(player) => away(player),
                CallTo::Server => continue,
            };
            let Some(net) = self.numbers.get(&call.entity).copied() else {
                tracing::debug!(function = %call.function, "Not called elsewhere: no player has the object");
                continue;
            };
            let name = |entity: Entity| self.numbers.get(&entity).copied();
            let Some(args) = fields::write_args(world, &call, name) else {
                continue;
            };
            calls.push(Passed {
                net,
                to,
                reliable: call.reliable,
                call: Call {
                    net,
                    function,
                    args,
                },
            });
        }
        calls
    }

    /// Let go of the objects that are not there any more.
    fn drop_lost(&mut self, world: &World, game: &TickLoop, news: &mut News) {
        let lost: Vec<(Entity, Object)> = self
            .objects
            .extract_if(|entity, _| world.get::<Transform>(*entity).is_none())
            .collect();
        for (entity, object) in lost {
            let placed = self.placed.as_ref();
            let destroyed = !world.is_alive(entity)
                && placed.is_some_and(|placed| placed.contains(&object.stable_id))
                // Absent, but only because the server's own view is elsewhere.
                && !game
                    .level_streaming()
                    .is_some_and(|level| level.is_streamed_out(&object.stable_id));
            if destroyed {
                self.order(Order::Destroyed {
                    stable_id: object.stable_id.clone(),
                });
            }
            self.let_go(entity, object, news);
        }
    }

    /// Where every object is.
    fn read_places(&mut self, world: &World, news: &mut News) {
        for (entity, object) in &mut self.objects {
            let Some(transform) = world.get::<Transform>(*entity) else {
                continue;
            };
            let lanes = lanes_of(&pulsar_scenedb::SharedCell::load(transform));
            if object.seen != Seen::Near {
                let place = fields::write_place(&lanes);
                if place != object.said_place {
                    news.values.push(CellValue {
                        object: object.net,
                        field: fields::PLACE,
                        to: object.seen.audience(),
                        bytes: place.as_slice().into(),
                    });
                    object.said_place = place;
                }
            } else if !self.publisher.set(object.net, &mut object.place, &lanes) && !self.full {
                self.full = true;
                tracing::error!("Too many replicated objects; players do not see all of them");
            }
        }
    }

    /// What the objects say of themselves that they did not say before.
    fn read_fields(&mut self, world: &World, driver: Option<&ScriptDriver>, news: &mut News) {
        let changed: Vec<Entity> = self.watch.poll(world);
        let numbers = &self.numbers;
        let name = |entity: Entity, put: &mut dyn FnMut(WireEntity<'_>)| {
            fields::name_of(world, numbers.get(&entity).copied(), entity, put);
        };
        let new: HashSet<Entity> = self.new.iter().copied().collect();
        for (entity, object) in &mut self.objects {
            let (net, seen, owner) = (object.net, object.seen, object.owner);
            let values = &mut news.values;
            let mut count = 0;
            let mut say = |said: fields::Said| {
                let to = match said.to {
                    ReplicateTo::Everyone => {
                        count += 1;
                        seen.audience()
                    }
                    // No player is number 0. It comes apart from the others,
                    // so the object does not wait for it.
                    ReplicateTo::Owner => Audience::Player(owner.unwrap_or(0)),
                };
                values.push(CellValue {
                    object: net,
                    field: said.field,
                    to,
                    bytes: said.bytes.into(),
                });
            };
            if let Some(driver) = driver {
                object
                    .fields
                    .changed_variables(driver, *entity, &name, &mut say);
            }
            if new.contains(entity) {
                object.fields.properties_of(world, None, &mut say);
                object.values = count;
            }
        }
        for instance in changed {
            let owner = attachments::owner_of(world, instance);
            let object = owner.filter(|owner| !new.contains(owner));
            let Some(object) = object.and_then(|owner| self.objects.get(&owner)) else {
                continue;
            };
            let to = object.seen.audience();
            object.fields.properties_of(world, Some(instance), |said| {
                news.values.push(CellValue {
                    object: object.net,
                    field: said.field,
                    to,
                    bytes: said.bytes.into(),
                });
            });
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
        self.placed = Some(ids.map(|(_, id)| id.0.clone()).collect());
        if same {
            return;
        }
        for (_, object) in self.objects.drain() {
            object.fields.unwatch(&mut self.watch);
            if let Some(place) = object.place {
                self.publisher.remove(place);
            }
        }
        self.numbers.clear();
        self.rules = None;
        self.start_over = true;
        // They join again when they have loaded it.
        self.players.clear();
        self.piloted.clear();
        self.level = game.current_level().map(str::to_owned);
        // The next one published.
        self.since = self.tick + 1;
        self.order(Order::Level {
            tick: self.since,
            level: self.level.clone(),
        });
    }

    /// Take what the players said since the last tick to the scripts.
    fn hear(&mut self, game: &TickLoop) {
        let Some(driver) = &game.scripts else {
            return;
        };
        let (mut asked, mut known) = (Vec::new(), Vec::new());
        let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
        for heard in self.heard.try_iter() {
            match heard {
                Heard::Ready {
                    player,
                    since,
                    identity,
                } if since == self.since => {
                    self.players.entry(player).or_default();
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
                Heard::Call { player, call } => {
                    if let Some(entity) = driver.numbered(call.net) {
                        driver.hear_call(ArrivedCall {
                            entity,
                            function: call.function,
                            args: call.args,
                            from: Some(PlayerId::from(player)),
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
        drop(driver);
        if !players.is_empty() || !self.piloted.is_empty() || !known.is_empty() {
            let mut store = game.scene_store.write_traced();
            for (player, identity) in known {
                replication::set_identity(&mut store.world, PlayerId::from(player), Some(identity));
            }
            self.pilot(&mut store.world, asked);
        }
    }

    /// Publish the world when a send is due. While a level loads there is
    /// nothing to publish; the players are kept by the network thread.
    pub fn tick(&mut self, game: &mut TickLoop, now: u64, loading: bool) {
        if loading {
            return;
        }
        self.follow_level(game);
        self.hear(game);
        if now < self.next_send_us {
            return;
        }
        let start = Instant::now();
        self.next_send_us = now.max(self.next_send_us + self.settings.send_interval_us);
        self.tick += 1;
        self.capture(game);
        self.capture = start.elapsed();
    }

    /// Tell the players, and wait until that is sent.
    pub fn close(&mut self) {
        self.orders = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The message that introduces an object to a player.
fn introduction(
    world: &World,
    driver: Option<&ScriptDriver>,
    entity: Entity,
    object: &Object,
) -> Vec<u8> {
    encode(&ServerMessage::Spawn {
        net: object.net,
        stable_id: object.stable_id.clone(),
        name: world
            .get::<pulsar_scene_model::Name>(entity)
            .map_or_else(String::new, |name| name.0.clone()),
        class: pulsar_class::world::class_instance_of(world, entity)
            .map_or_else(String::new, |class| class.class_name),
        copy_of: world
            .get::<CopyOf>(entity)
            .map_or_else(String::new, |copy| copy.0.clone()),
        role: world
            .get::<RoleEntity>(entity)
            // Whose character it is, they are told (`read_players`).
            .filter(|marker| marker.role != PLAYER_CHARACTER_ROLE)
            .map_or_else(String::new, |marker| marker.role.to_owned()),
        values: object.values,
        schema: fields::schema_of(driver, entity),
    })
}

/// Which players have `entity`; `None`: the server keeps it to itself.
fn seen(world: &World, driver: Option<&ScriptDriver>, entity: Entity) -> Option<Seen> {
    let rule = replication::rule(world, entity);
    let role = world.get::<RoleEntity>(entity).map(|marker| marker.role);
    if role == Some(GAME_MODE_ROLE) || rule.as_ref().is_some_and(|rule| !rule.replicated) {
        return None;
    }
    if role == Some(PLAYER_CONTROLLER_ROLE) {
        return replication::owner_of(world, entity)
            .and_then(away)
            .map(Seen::By);
    }
    if let Some(rule) = rule {
        return Some(match rule.seen_by {
            SeenBy::Nearby => Seen::Near,
            SeenBy::Everyone => Seen::Everyone,
        });
    }
    if role == Some(GAME_STATE_ROLE) {
        return Some(Seen::Everyone);
    }
    let says = || {
        let module = fields::module_of(driver?, entity)?;
        (!module.replicated.is_empty() || !module.remote.is_empty()).then_some(())
    };
    let marked = role == Some(PLAYER_CHARACTER_ROLE) || world.get::<Replicated>(entity).is_some();
    (marked || says().is_some()).then_some(Seen::Near)
}
