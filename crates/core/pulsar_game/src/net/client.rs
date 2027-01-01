//! A client's side: mirror what the server says into the local world.

use engine_backend::scene::lock::SceneLockExt as _;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use engine_backend::scene::level_streaming::layers;
use engine_backend::scene::{SceneWorldExt, SpawnObject};
use glam::{DMat3, DMat4, DVec3};
use pulsar_class::replication::{self, PlayerId};
use pulsar_net::player::PlayerKey;
use pulsar_scene_model::frames::{frame_time, FrameKey, RigidFrame, LEVEL_FRAME};
use pulsar_scene_model::helm::Helm;
use pulsar_scene_model::hierarchy_transform::{
    from_matrix, local_for_entity, to_matrix, world_matrix_of, world_transform_of, write_transforms,
};
use pulsar_scene_model::motion::Mirrored;
use pulsar_scene_model::piloted::Piloted;
use pulsar_scene_model::talk;
use pulsar_scene_model::{Parent, Transform};
use pulsar_scenedb::{Entity, World};

use super::copies::Copies;
use super::failure::FailureKind;
use super::fields;
use super::heard::Bearings;
use super::logs::Waiting;
use super::on::{frame_around, seen_from, Bases, On};
use super::protocol::{
    Call, ClientMessage, ServerMessage, Steered, MAX_STEERED, MAX_STEERED_BYTES,
};
use super::remote::Remote;
use super::scenery::SCENERY;
use super::shown::Shown;
use super::states;
use super::{lanes_of, transform_of, Lanes};
use crate::scripting::{ArrivedCall, Caller};
use crate::tick::TickLoop;

/// Calls that wait for their objects to be here, at most.
const MAX_HELD: usize = 256;
/// How often a second it says what the player asks of what is theirs, at least,
/// and at most where that is not what it said last.
pub(super) const STEERS_PER_S: u64 = 60;
const NEW_STEERS_PER_S: u64 = 120;
/// Time that is further off than this is set at once, in seconds.
const FAR_S: f64 = 1.0;

#[derive(Clone, Copy)]
struct Object {
    entity: Entity,
    /// Made here because the server said so (not part of the level).
    created: bool,
    /// What it is on here.
    on: On,
    /// Where it was put last, and what that is relative to.
    last: Option<(FrameKey, DVec3)>,
}

impl Object {
    fn new(entity: Entity, created: bool) -> Self {
        Self {
            entity,
            created,
            on: On::Level,
            last: None,
        }
    }
}

/// An object the server introduced that is not all here yet.
struct Expected {
    stable_id: String,
    name: String,
    class: String,
    copy_of: String,
    role: String,
    /// How many values it needs.
    values: u16,
    schema: u32,
}

pub(super) struct Client {
    remote: Remote,
    /// Who plays here, as servers know them.
    identity: String,
    expected: HashMap<u32, Expected>,
    objects: HashMap<u32, Object>,
    copies: Copies,
    /// Since this side joined.
    shown: Option<Shown>,
    /// What objects are relative to.
    heard: Bearings,
    /// The frames here go by the server's time.
    has_time: bool,
    /// The number of the player here.
    player: PlayerId,
    /// The level is here, and the server does not know: when it began there.
    ready: Option<u32>,
    /// The objects that belong to the player here, by number.
    owned: HashSet<u32>,
    /// The one they control, 0 for none, and how many they had with it.
    pawn: u32,
    turn: u32,
    /// Their character, if the server tells nobody where it is, and since
    /// when: too far away for that, it still does as they ask.
    kept: Option<(u32, u32)>,
    /// The object here that does as they ask ([`Piloted`]).
    piloted: Option<Entity>,
    /// The number of the last ask that was sent.
    asked: u32,
    /// How often it was sent what they ask of other objects of theirs, and
    /// when last.
    steers: u32,
    steered: u64,
    /// What that was.
    steered_so: Vec<Steered>,
    /// When the objects were last put where they belong.
    enforced: u64,
    /// How often their character was not where it should be.
    corrections: usize,
    /// Calls on objects that are expected.
    held: Vec<Call>,
    /// When the level the server is in began there.
    since: u32,
    /// The server's level and what it holds there, until this one is compared.
    server_level: Option<(String, u64)>,
    logs: Waiting,
    states: states::Waiting,
}

impl Client {
    pub fn new(connection: pulsar_net::game::Client, key: Arc<PlayerKey>) -> Self {
        Self {
            identity: key.identity(),
            remote: Remote::new(connection, key),
            expected: HashMap::new(),
            objects: HashMap::new(),
            copies: Copies::default(),
            shown: None,
            heard: Bearings::default(),
            has_time: false,
            player: 0,
            ready: None,
            owned: HashSet::new(),
            pawn: 0,
            turn: 0,
            kept: None,
            piloted: None,
            asked: 0,
            steers: 0,
            steered: 0,
            steered_so: Vec::new(),
            enforced: 0,
            corrections: 0,
            held: Vec::new(),
            since: 0,
            server_level: None,
            logs: Waiting::default(),
            states: states::Waiting::default(),
        }
    }

    pub fn counts(&self) -> (usize, usize) {
        (usize::from(self.remote.joined()), self.objects.len())
    }

    /// Why the server is gone, once it is.
    pub fn gone(&self) -> Option<&str> {
        self.remote.gone()
    }

    /// What kind of thing [`Self::gone`] is.
    pub fn gone_kind(&self) -> Option<FailureKind> {
        self.remote.gone_kind()
    }

    /// The session's service cannot help this player to the server, which has
    /// not answered.
    pub fn give_up(&mut self, why: &str) {
        self.remote.give_up(why);
    }

    /// Keep the connection while nothing is applied.
    pub fn wait(&mut self, now: u64) {
        self.remote.receive(now);
        self.remote.send(now);
    }

    /// Whether the server took this player: `None` while it has not said.
    pub fn poll_join(&mut self, now: u64) -> Option<Result<(), (FailureKind, String)>> {
        self.wait(now);
        match self.remote.gone() {
            Some(reason) => {
                let kind = self.remote.gone_kind().unwrap_or(FailureKind::Closed);
                Some(Err((kind, reason.to_owned())))
            }
            None => self.remote.joined().then_some(Ok(())),
        }
    }

    pub fn corrections(&self) -> usize {
        self.corrections
    }

    fn remove(game: &mut TickLoop, world: &mut World, entity: Entity) {
        if !world.is_alive(entity) {
            return;
        }
        match &game.scripts {
            Some(driver) => {
                let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
                driver.destroy_mirrored(world, entity);
            }
            None => world.despawn_tree(entity),
        }
    }

    /// Make the object a spawn message names, or find the level's.
    fn spawn(
        game: &mut TickLoop,
        world: &mut World,
        copies: &Copies,
        object: Expected,
        lanes: &Lanes,
    ) -> Option<Object> {
        let Expected {
            stable_id,
            name,
            class,
            copy_of,
            ..
        } = object;
        // The level's own, if it only waits for someone to come near it.
        game.mirror_from_streaming(world, &stable_id);
        if let Some(entity) = world.entity_for(&stable_id) {
            return Some(Object::new(entity, false));
        }
        if let Some(entity) = copies.make(world, &copy_of, &stable_id) {
            return Some(Object::new(entity, true));
        }
        let entity = match (&game.scripts, class.is_empty()) {
            (Some(driver), false) => {
                let entity = world.spawn();
                let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
                driver.spawn_mirrored(
                    world,
                    entity,
                    &class,
                    stable_id,
                    [lanes[0], lanes[1], lanes[2]],
                );
                world.is_alive(entity).then_some(entity)?
            }
            _ => world
                .spawn_object(
                    SpawnObject::new(name)
                        .with_id(stable_id)
                        .with_transform(transform_of(lanes)),
                )
                .map_err(|error| tracing::warn!("Could not mirror an object: {error}"))
                .ok()?,
        };
        Some(Object::new(entity, true))
    }

    /// Leave a server whose level holds something else than the one here.
    fn compare_level(&mut self, game: &TickLoop) {
        let Some((level, hash)) = &self.server_level else {
            return;
        };
        // Not loaded yet.
        if game.current_level() != Some(level.as_str()) {
            return;
        }
        if game.level_hash().is_some_and(|here| here != *hash) {
            let why = format!("The server has another version of the level {level}");
            self.remote.turn_back(FailureKind::Version, why);
        }
        self.server_level = None;
    }

    /// Apply queued messages, in order, until one needs a level loaded.
    fn apply(&mut self, game: &mut TickLoop) {
        let store = game.scene_store.clone();
        while !game.level_load_pending() {
            let Some(message) = self.remote.next_message() else {
                break;
            };
            match message {
                ServerMessage::Welcome {
                    player,
                    level,
                    hash,
                    since,
                    ..
                } => {
                    self.server_level = level.clone().zip(hash);
                    self.become_player(game, PlayerId::from(player));
                    self.ready = Some(since);
                    self.since = since;
                    if level.is_some() {
                        self.change_level(game, level, since);
                    }
                }
                ServerMessage::Level { tick, level, hash } => {
                    self.server_level = level.clone().zip(hash);
                    self.ready = Some(tick);
                    self.since = tick;
                    self.change_level(game, level, tick);
                }
                ServerMessage::Spawn {
                    net,
                    stable_id,
                    name,
                    class,
                    copy_of,
                    role,
                    values,
                    schema,
                } => {
                    if self.kept.take_if(|(kept, _)| *kept == net).is_some() {
                        continue;
                    }
                    self.remote.follow(net);
                    let object = Expected {
                        stable_id,
                        name,
                        class,
                        copy_of,
                        role,
                        values,
                        schema,
                    };
                    self.expected.insert(net, object);
                }
                ServerMessage::Left { tick, objects, .. } => {
                    for net in objects {
                        if net == self.pawn && self.objects.contains_key(&net) {
                            self.kept = Some((net, tick));
                            continue;
                        }
                        self.remote.unfollow(net, tick);
                        self.let_go(game, net);
                    }
                }
                ServerMessage::Gone { objects, .. } => {
                    for net in objects {
                        self.remote.end(net);
                        self.heard.end(net);
                        self.let_go(game, net);
                    }
                }
                ServerMessage::Destroyed { stable_id } => {
                    let mut store = store.write_traced();
                    if let Some(entity) = store.world.entity_for(&stable_id) {
                        self.take_out_of(&mut store.world, entity);
                        Self::remove(game, &mut store.world, entity);
                    }
                    // Also one that was here: its layer may be about to bring it
                    // back.
                    game.destroyed_elsewhere(&store.world, &stable_id);
                }
                ServerMessage::Layer {
                    layer,
                    state,
                    unloaded,
                } => {
                    let store = store.read_traced();
                    if unloaded {
                        layers::unload(&store.world, &layer);
                    }
                    if !layers::set(&store.world, &layer, state) {
                        tracing::warn!(layer, "The level here does not have this layer");
                    }
                }
                ServerMessage::Refused { reason } => {
                    tracing::error!("The server refused: {reason}")
                }
                ServerMessage::Bye => tracing::info!("The server closed the session"),
                ServerMessage::Owns { net, yours } => self.own(game, net, yours),
                ServerMessage::Controls { net, turn } => self.control(game, net, turn),
                ServerMessage::Call(call) => self.call(game, call),
                ServerMessage::Log { since, piece } => self.logs.add(since, piece),
                ServerMessage::State { since, piece } => self.states.add(since, piece),
                ServerMessage::Values { .. } | ServerMessage::RefusedForGood { .. } => {}
            }
        }
    }

    fn become_player(&mut self, game: &mut TickLoop, player: PlayerId) {
        self.player = player;
        if let Some(driver) = &game.scripts {
            let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
            driver.set_local_player_id(player);
        }
        let mut store = game.scene_store.write_traced();
        replication::mirror_server(&mut store.world, player);
        replication::set_identity(&mut store.world, player, Some(self.identity.clone()));
    }

    fn own(&mut self, game: &TickLoop, net: u32, yours: bool) {
        if yours {
            self.owned.insert(net);
        } else {
            self.owned.remove(&net);
        }
        if let Some(object) = self.objects.get(&net) {
            let mut store = game.scene_store.write_traced();
            let owner = yours.then_some(self.player);
            replication::set_owner(&mut store.world, object.entity, owner);
        }
    }

    /// The player controls object `net` now, 0 for none.
    fn control(&mut self, game: &mut TickLoop, net: u32, turn: u32) {
        (self.pawn, self.turn) = (net, turn);
        self.take_control(game);
        if let Some((kept, tick)) = self.kept.take_if(|(kept, _)| *kept != net) {
            self.remote.unfollow(kept, tick);
            self.let_go(game, kept);
        }
    }

    /// Control the object the server said, once it is here.
    fn take_control(&mut self, game: &TickLoop) {
        let mut store = game.scene_store.write_traced();
        if let Some(before) = self.piloted.take() {
            store.world.remove::<Piloted>(before);
            if store.world.is_alive(before) {
                store.world.insert(before, Mirrored::along());
            }
        }
        let (Some(object), Some(driver)) = (self.objects.get(&self.pawn), &game.scripts) else {
            return;
        };
        store.world.remove::<Mirrored>(object.entity);
        store.world.insert(object.entity, Piloted::ahead());
        self.piloted = Some(object.entity);
        self.asked = 0;
        let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
        driver.take_control(&mut store.world, object.entity);
    }

    /// The server said how the player's character stood: where it did not here,
    /// it goes back.
    fn hear_stood(&mut self, world: &mut World) {
        let piloted = self
            .piloted
            .filter(|pawn| world.get::<Piloted>(*pawn).is_some());
        let Some(pawn) = piloted else {
            return;
        };
        let Some(stood) = self.remote.take_stood(self.turn) else {
            return;
        };
        if let Some(mut piloted) = world.get_mut::<Piloted>(pawn) {
            if piloted.answer(stood.number, stood.stand()) {
                self.corrections += 1;
            }
        }
    }

    /// Send what the player asks of their character.
    fn ask(&mut self, game: &TickLoop, now: u64) {
        let store = game.scene_store.read_traced();
        let piloted = self
            .piloted
            .and_then(|pawn| store.world.get::<Piloted>(pawn));
        let Some(asks) = piloted.map(Piloted::unanswered) else {
            return;
        };
        // They go again with the next one.
        let newest = asks.clone().next_back().map_or(0, |(number, _)| number);
        if newest > self.asked {
            self.asked = newest;
            self.remote.ask(self.turn, asks, now);
        }
    }

    /// Send what the player asks of the other objects that are theirs. All of
    /// it goes each time, whether it changed or not: one may get lost.
    fn steer(&mut self, game: &TickLoop, now: u64) {
        let since = now.saturating_sub(self.steered);
        if since < 1_000_000 / NEW_STEERS_PER_S {
            return;
        }
        let store = game.scene_store.read_traced();
        let world = &store.world;
        if world.query::<&Helm>().next().is_none() {
            return;
        }
        let asked = self.objects.iter().filter_map(|(net, object)| {
            let helm = world.get::<Helm>(object.entity)?;
            // Not of one that is another player's by now.
            let mine = replication::owner_of(world, object.entity) == Some(self.player);
            (mine && !helm.asks().is_empty()).then(|| Steered {
                net: *net,
                asks: helm.asks().to_vec(),
            })
        });
        let mut asked: Vec<Steered> = asked.collect();
        asked.sort_unstable_by_key(|steered| steered.net);
        if since < 1_000_000 / STEERS_PER_S && asked == self.steered_so {
            return;
        }
        self.steered = now;
        let mut left = &asked[..];
        while !left.is_empty() {
            let mut bytes = 0;
            let fits = left.iter().take(MAX_STEERED).take_while(|steered| {
                bytes += steered.asks.len();
                bytes <= MAX_STEERED_BYTES
            });
            let (some, rest) = left.split_at(fits.count());
            left = rest;
            self.steers += 1;
            self.remote.steer(self.steers, some.to_vec(), now);
        }
        self.steered_so = asked;
    }

    /// The server said how objects go that the player steers: their plugins
    /// know what to do with it.
    fn hear_answers(&mut self, world: &mut World) {
        for (net, answer) in self.remote.take_answers() {
            let object = self.objects.get(&net).map(|object| object.entity);
            if let Some(mut helm) = object.and_then(|object| world.get_mut::<Helm>(object)) {
                helm.hear_answer(answer);
            }
        }
    }

    /// Run a call of the server's, or keep it until its object is here.
    fn call(&mut self, game: &TickLoop, call: Call) {
        match (self.objects.get(&call.net), &game.scripts) {
            (Some(object), Some(driver)) => {
                let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
                driver.hear_call(ArrivedCall {
                    entity: object.entity,
                    function: call.function,
                    args: call.args,
                    from: Caller::Server,
                    seen: None,
                });
            }
            (None, _) if self.expected.contains_key(&call.net) && self.held.len() < MAX_HELD => {
                self.held.push(call);
            }
            // Out of range again.
            _ => {}
        }
    }

    /// Bring what other players say, and send what the one here does.
    fn talk(&mut self, world: &mut World, now: u64) {
        let voices = self.remote.take_voices().into_iter();
        let heard = voices.map(|voice| talk::Heard {
            player: PlayerId::from(voice.player),
            character: self.objects.get(&voice.net).map(|object| object.entity),
            by_channel: voice.by_channel,
            packet: voice.packet,
        });
        for packet in talk::exchange(world, heard) {
            self.remote.say_aloud(packet, now);
        }
    }

    /// Send the calls that run on the server. Who made them was shown its tick
    /// `seen`.
    fn pass_on(&mut self, game: &TickLoop, seen: Option<f64>, now: u64) {
        let Some(driver) = &game.scripts else {
            return;
        };
        let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
        let calls = driver.take_calls();
        drop(driver);
        if calls.is_empty() {
            return;
        }
        let objects = self.objects.iter();
        let numbers: HashMap<Entity, u32> = objects.map(|(net, o)| (o.entity, *net)).collect();
        let store = game.scene_store.read_traced();
        let by_name = self.remote.rules().is_some_and(|rules| rules.by_name);
        for (function, call) in calls {
            let number = |entity: Entity| numbers.get(&entity).copied();
            let Some(net) = number(call.entity) else {
                tracing::warn!(function = %call.function, "Not called: the server does not have the object");
                continue;
            };
            let name = |entity: Entity| number(entity).filter(|_| !by_name);
            if let Some(args) = fields::write_args(&store.world, &call, name) {
                let sent = Call {
                    net,
                    function,
                    args,
                    seen,
                };
                self.remote.call(sent, call.reliable, now);
            }
        }
    }

    /// The server tells no more of object `net`.
    fn let_go(&mut self, game: &mut TickLoop, net: u32) {
        let store = game.scene_store.clone();
        self.let_go_in(game, &mut store.write_traced().world, net);
    }

    /// The server has one object of a stable id. What still has `stable_id`
    /// under another number than `net` is gone there, though that was not heard
    /// yet: word of one that only those near see waits for their next look. Let
    /// it go now, or both numbers name one entity and that word removes it.
    ///
    /// Numbers only grow, so the higher one is the newer. `false` when what is
    /// here is newer than `net`, which then must not be made: it was all here
    /// only after the one that took its place.
    fn replace(
        &mut self,
        game: &mut TickLoop,
        world: &mut World,
        net: u32,
        stable_id: &str,
    ) -> bool {
        let Some(entity) = world.entity_for(stable_id) else {
            return true;
        };
        let mut objects = self.objects.iter();
        let held = objects.find(|(other, object)| **other != net && object.entity == entity);
        match held.map(|(other, _)| *other) {
            Some(newer) if newer > net => return false,
            Some(older) => self.let_go_in(game, world, older),
            None => {}
        }
        true
    }

    /// `going` is about to go with all that is under it. What the server tells of
    /// apart from that stays where it is, until that is heard of too: it may have
    /// been taken out there.
    fn take_out_of(&mut self, world: &mut World, going: Entity) {
        for object in self.objects.values_mut() {
            let above = |object: &Entity| world.parent_of(*object);
            let mut above = std::iter::successors(above(&object.entity), above);
            if !above.any(|above| above == going) {
                continue;
            }
            let there = world_transform_of(world, object.entity);
            let taken = world.reparent(object.entity, None).is_ok();
            if let Some(there) = there.filter(|_| taken) {
                write_transforms(world, &[(object.entity, there)]);
            }
            object.on = On::Level;
        }
    }

    fn let_go_in(&mut self, game: &mut TickLoop, world: &mut World, net: u32) {
        self.expected.remove(&net);
        if let Some(shown) = &mut self.shown {
            shown.forget(net);
        }
        let Some(object) = self.objects.remove(&net) else {
            return;
        };
        if let Some(driver) = &game.scripts {
            let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
            driver.unmirror(net);
        }
        if object.created {
            self.take_out_of(world, object.entity);
            Self::remove(game, world, object.entity);
        }
    }

    /// Every mirrored object is gone; the load of `level`, which began in tick
    /// `since`, replaces the world.
    fn change_level(&mut self, game: &mut TickLoop, level: Option<String>, since: u32) {
        self.heard.forget_before(since);
        self.has_time = false;
        self.expected.clear();
        self.owned.clear();
        self.held.clear();
        self.copies = Copies::default();
        self.pawn = 0;
        self.kept = None;
        self.piloted = None;
        self.shown = None;
        self.remote.unfollow_all();
        let objects = std::mem::take(&mut self.objects);
        if let Some(driver) = &game.scripts {
            let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
            driver.unmirror_all();
        }
        match level {
            Some(level) if game.current_level() != Some(level.as_str()) => {
                game.request_level(level);
            }
            Some(_) => {}
            None => {
                let store = game.scene_store.clone();
                let mut store = store.write_traced();
                for object in objects.into_values().filter(|o| o.created) {
                    Self::remove(game, &mut store.world, object.entity);
                }
            }
        }
    }

    /// Make the expected objects whose state and values have arrived.
    fn spawn_arrived(&mut self, game: &mut TickLoop) {
        let (remote, copies, heard) = (&self.remote, &mut self.copies, &self.heard);
        // One that waits for a part of the level to come near is here with it.
        let bases = self.expected.keys().filter_map(|net| {
            let (_, on, _) = remote.state(*net)?;
            heard.name(On::of(*on)?.number()?)
        });
        let bases: HashSet<&str> = bases.collect();
        let bases: HashSet<&str> = {
            let store = game.scene_store.read_traced();
            let mut bases = bases;
            bases.retain(|id| store.world.entity_for(id).is_none());
            bases
        };
        if !bases.is_empty() {
            let store = game.scene_store.clone();
            let mut store = store.write_traced();
            for id in bases {
                game.mirror_from_streaming(&mut store.world, id);
            }
        }
        let is_here = {
            let store = game.scene_store.read_traced();
            let waits = self.expected.keys().filter(|net| {
                let base = remote.state(**net).map(|(_, on, _)| *on);
                base.is_some_and(|on| heard.base(&store.world, on).is_none())
            });
            let waits: HashSet<u32> = waits.copied().collect();
            move |net: &u32| !waits.contains(net)
        };
        let mut arrived: Vec<_> = self
            .expected
            .extract_if(|net, object| {
                remote.state(*net).is_some()
                    && is_here(net)
                    && remote.values(*net).count() >= usize::from(object.values)
                    && (object.copy_of.is_empty() || copies.ready(game, &object.copy_of))
            })
            .collect();
        // An object before what the server made in it.
        arrived.sort_unstable_by_key(|(net, _)| *net);
        if arrived.is_empty() {
            return;
        }
        let store = game.scene_store.clone();
        let mut store = store.write_traced();
        let mut came = Vec::new();
        for (net, object) in arrived {
            if !self.replace(game, &mut store.world, net, &object.stable_id) {
                continue;
            }
            let Some((_, on, lanes)) = self.remote.state(net) else {
                continue;
            };
            // It begins where it is in the world.
            let Some(base) = self.heard.base(&store.world, *on) else {
                continue;
            };
            let lanes = if *on == LEVEL_FRAME {
                *lanes
            } else {
                lanes_of(&from_matrix(base * to_matrix(&transform_of(lanes))))
            };
            let (role, schema) = (object.role.clone(), object.schema);
            let world = &mut store.world;
            let Some(object) = Self::spawn(game, world, &self.copies, object, &lanes) else {
                continue;
            };
            world.insert(object.entity, Mirrored::along());
            self.objects.insert(net, object);
            if let Some(driver) = &game.scripts {
                let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
                driver.mirror(net, object.entity, schema);
                if !role.is_empty() {
                    driver.adopt_role(world, object.entity, &role);
                }
            }
            if self.owned.contains(&net) {
                replication::set_owner(world, object.entity, Some(self.player));
            }
            came.push(net);
            for (field, bytes) in self.remote.values(net) {
                Self::write(game, world, object.entity, field, bytes);
            }
        }
        drop(store);
        if came.contains(&self.pawn) {
            self.take_control(game);
        }
        for call in std::mem::take(&mut self.held) {
            self.call(game, call);
        }
    }

    /// Hand on the values that came for objects that are here.
    fn write_fresh(&mut self, game: &TickLoop) {
        let mut fresh = self.remote.take_fresh();
        if fresh.is_empty() {
            return;
        }
        fresh.sort_unstable();
        fresh.dedup();
        let mut store = game.scene_store.write_traced();
        for (net, field) in fresh {
            // One that is only expected gets all its values when it is made.
            let (Some(object), Some(bytes)) =
                (self.objects.get(&net), self.remote.value(net, field))
            else {
                continue;
            };
            Self::write(game, &mut store.world, object.entity, field, bytes);
        }
    }

    fn write(game: &TickLoop, world: &mut World, entity: Entity, field: u16, bytes: &Arc<[u8]>) {
        if fields::is_property(field) {
            fields::write_property(world, entity, field, bytes);
        } else if let Some(driver) = &game.scripts {
            let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
            driver.hear(entity, field, bytes.clone());
        }
    }

    /// Take in what the server said of what objects are relative to, and have
    /// the frames go as they do there.
    fn hear_frames(&mut self, game: &mut TickLoop, now: u64) {
        let news = self.remote.take_news();
        let Some(rules) = self.remote.rules() else {
            return;
        };
        let shown = self
            .shown
            .get_or_insert_with(|| Shown::new(rules.schema.clone(), rules.send_hz));
        for (tick, time) in self.heard.hear(news) {
            shown.hear_time(tick, time);
        }
        {
            let store = game.scene_store.read_traced();
            let (world, heard) = (&store.world, &self.heard);
            let on = |entity| {
                let mut objects = self.objects.values();
                Some(objects.find(|object| object.entity == entity)?.on)
            };
            let seen_from = |from, to, at, lanes: &Lanes| {
                let there = to_matrix(&transform_of(lanes));
                let there = heard.base_at(world, from, at, on)? * there;
                let base = heard.base_at(world, to, at, on)?;
                Some(lanes_of(&seen_from(&base, &there)))
            };
            for net in self.objects.keys() {
                // Until what it is on is here, it stays where it is.
                let state = self.remote.state(*net);
                let state = state.filter(|(_, on, _)| heard.base(world, *on).is_some());
                if let Some(state) = state {
                    shown.hear(*net, state, &seen_from);
                }
            }
        }
        shown.advance(now);
        let time = shown.time();
        let before = frame_time(&game.scene_store.read_traced().world);
        if let Some(time) = time {
            let is_far = time.seconds_since(before).abs() > FAR_S;
            if is_far || !std::mem::replace(&mut self.has_time, true) {
                game.start_frame_time(time, None);
            } else {
                game.set_frame_time(time);
            }
        }
        if self.heard.has_frames() {
            let store = game.scene_store.clone();
            let mut store = store.write_traced();
            self.heard
                .lead(&mut store.world, time.unwrap_or(before), |tick| {
                    shown.time_of(tick)
                });
        }
    }

    /// The frames went on, and what the server moves on them goes along, before
    /// anything of this tick runs.
    pub fn go_along(&mut self, game: &TickLoop) {
        if self.shown.as_ref().is_some_and(|it| it.time().is_some()) {
            self.put(&mut game.scene_store.write_traced().world, None);
        }
    }

    /// The server's state wins: write it wherever the local world differs.
    fn enforce(&mut self, world: &mut World, now: u64) {
        let seconds = now.saturating_sub(self.enforced) as f32 / 1e6;
        self.enforced = now;
        self.put(world, Some(seconds));
    }

    /// Put the objects where they are shown. `after`: the time since this was
    /// last done at the end of a tick, where the frames are as they were in the
    /// middle of it; `None`: they just went on.
    fn put(&mut self, world: &mut World, after: Option<f32>) {
        let (Some(rules), Some(shown)) = (self.remote.rules(), &self.shown) else {
            return;
        };
        let schema = &rules.schema;
        let place = |net: u32| match after {
            Some(_) => shown.place_before(net),
            None => shown.place(net),
        };
        // What others are on comes first.
        let mut order: Vec<(On, FrameKey, u32, Lanes)> = Vec::with_capacity(self.objects.len());
        for net in self.objects.keys() {
            let Some((key, lanes)) = place(*net) else {
                continue;
            };
            if let Some(on) = On::of(key) {
                order.push((on, key, *net, lanes));
            }
        }
        order.sort_unstable_by_key(|(on, _, net, _)| (on.depth(), *net));
        let mut still = HashMap::new();
        for (on, key, net, lanes) in order {
            let Some(object) = self.objects.get_mut(&net) else {
                continue;
            };
            let entity = object.entity;
            self.heard.relate(world, entity, &mut object.on, on);
            // Where the player's own character is, its steps say, and where
            // something is that a plugin moves for them, that does.
            let walks = world.get::<Piloted>(entity);
            let goes = world.get::<Helm>(entity);
            if walks.is_some_and(Piloted::walks) || goes.is_some_and(Helm::is_ahead) {
                object.last = None;
                continue;
            }
            let is_frame = world.get::<RigidFrame>(entity).is_some();
            if is_frame
                && world
                    .stable_id_of(entity)
                    .is_some_and(|id| self.heard.is_led(id))
            {
                continue;
            }
            let Some(local) = world
                .get::<Transform>(entity)
                .map(|t| pulsar_scenedb::SharedCell::load(t))
            else {
                continue;
            };
            let parent = world.get::<Parent>(entity).map(|parent| parent.0);
            let base = match on {
                On::Level | On::Under(_) => None,
                On::Aboard(_) | On::Ground(_) => {
                    let Some(base) = self.heard.base(world, key) else {
                        continue;
                    };
                    Some(base)
                }
            };
            // Where it is in the world, or under its parent if it is under that
            // on the server.
            let there = match base {
                Some(base) => from_matrix(base * to_matrix(&transform_of(&lanes))),
                None => transform_of(&lanes),
            };
            let is_as_there = matches!(on, On::Under(_)) || {
                parent.is_none_or(|parent| {
                    *still.entry(parent).or_insert_with(|| {
                        world_matrix_of(world, parent).is_none_or(|it| it == DMat4::IDENTITY)
                    })
                })
            };
            let there = if is_as_there {
                there
            } else {
                local_for_entity(world, entity, there)
            };
            let (from, to) = (lanes_of(&local), lanes_of(&there));
            let differs = |i| schema.quantise(i, from[i]) != schema.quantise(i, to[i]);
            if (0..9).any(differs) {
                if let Some(mut transform) = world.get_mut::<Transform>(entity) {
                    *transform.get_mut() = there;
                }
            }
            let Some(seconds) = after else {
                continue;
            };
            // On a planet it goes as fast as it walks there. What carries it in
            // a ship is known apart from that ([`Mirrored::carried`]).
            let (at, axes) = match (on, base) {
                (On::Ground(_), Some(base)) => (lanes, DMat3::from_mat4(base)),
                _ => (to, DMat3::IDENTITY),
            };
            let at = DVec3::new(at[0], at[1], at[2]);
            let last = object.last.replace((key, at));
            let Some(before) = world.get::<Mirrored>(entity).copied() else {
                continue;
            };
            let last = last.filter(|(before, _)| *before == key);
            let Some((_, last)) = last else {
                continue;
            };
            let mut mirrored = before;
            mirrored.moved((axes * (at - last)).as_vec3().to_array(), seconds);
            if mirrored != before {
                world.insert(entity, mirrored);
            }
        }
    }

    fn look(&mut self, game: &TickLoop) {
        let store = game.scene_store.read_traced();
        let camera =
            crate::camera_selection::select_world_camera(&store, game.view_targets().local_view());
        let Some(camera) = camera else {
            return;
        };
        let at = camera.position;
        let world = &store.world;
        let ground = self.heard.has_frames().then(|| {
            let rides = camera
                .identity
                .and_then(|it| frame_around(world, it.object));
            let pulls = || Some(Bases::of(world).pulls_at(at, None)?.object());
            let ground = rides.or_else(pulls)?;
            let number = self.heard.number_of(world.stable_id_of(ground)?)?;
            let there = world_matrix_of(world, ground)?;
            let seen = seen_from(&there, &DMat4::from_translation(at));
            Some((On::Ground(number).key(), seen.position))
        });
        let (frame, view) = ground.flatten().unwrap_or((LEVEL_FRAME, at.to_array()));
        self.remote.look_from(frame, view);
    }

    pub fn tick(&mut self, game: &mut TickLoop, now: u64, loading: bool) {
        self.remote.receive(now);
        // Scripts ran before this: what they called for is of the last tick shown.
        let seen = self.shown.as_ref().map(Shown::tick);
        if !loading {
            self.apply(game);
            if !game.level_load_pending() {
                self.compare_level(game);
                if let Some(since) = self.ready.take() {
                    self.remote.say(&ClientMessage::Ready { since });
                }
                self.write_fresh(game);
                self.spawn_arrived(game);
                self.hear_frames(game, now);
                let mut store = game.scene_store.write_traced();
                self.logs.take_in(&mut store.world, self.since);
                let told = self.states.take(SCENERY, self.since);
                self.states.take_in(&mut store.world, self.since);
                self.hear_stood(&mut store.world);
                self.hear_answers(&mut store.world);
                self.enforce(&mut store.world, now);
                self.talk(&mut store.world, now);
                drop(store);
                for piece in told {
                    if !game.hear_scenery(&piece) {
                        self.states.add(self.since, piece);
                    }
                }
                self.ask(game, now);
                self.steer(game, now);
            }
            self.look(game);
            self.pass_on(game, seen, now);
        } else {
            // Nobody hears it in a level that is not here.
            self.remote.take_voices();
        }
        self.remote.send(now);
    }

    /// Send `message` whatever this side thinks of it.
    #[cfg(test)]
    pub fn forge(&mut self, message: &ClientMessage) {
        self.remote.say(message);
    }

    /// Ask for what no character here does.
    #[cfg(test)]
    pub fn forge_asks(
        &mut self,
        turn: u32,
        asks: &[(u32, pulsar_scene_model::piloted::Ask)],
        now: u64,
    ) {
        self.remote.ask(turn, asks.iter().copied(), now);
    }

    /// The tick of the newest state of the object `id`.
    #[cfg(test)]
    pub fn heard_in(&self, world: &World, id: &str) -> Option<u32> {
        let entity = world.entity_for(id)?;
        let mut objects = self.objects.iter();
        let (net, _) = objects.find(|(_, object)| object.entity == entity)?;
        Some(self.remote.state(*net)?.0)
    }

    #[cfg(test)]
    pub fn turn(&self) -> u32 {
        self.turn
    }

    pub fn close(&mut self, now: u64) {
        self.remote.close(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a client hears, one thing at a time.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Heard {
        /// The server introduces number 1 or 2 of the one stable id.
        Spawn(u32),
        /// The state of that number arrives.
        State(u32),
        /// The server says the older number went out of range.
        LeftOld,
    }

    fn orders(rest: &[Heard], so_far: &mut Vec<Heard>, all: &mut Vec<Vec<Heard>>) {
        if rest.is_empty() {
            all.push(so_far.clone());
        }
        for (i, next) in rest.iter().enumerate() {
            // Nothing is heard of a number before it is introduced.
            let introduced = match *next {
                Heard::Spawn(_) => true,
                Heard::State(net) => so_far.contains(&Heard::Spawn(net)),
                Heard::LeftOld => so_far.contains(&Heard::Spawn(1)),
            };
            if introduced {
                let mut left = rest.to_vec();
                left.remove(i);
                so_far.push(*next);
                orders(&left, so_far, all);
                so_far.pop();
            }
        }
    }

    fn client() -> Client {
        let nobody = "127.0.0.1:9".parse().expect("an address");
        let socket = pulsar_net::game::bind("127.0.0.1:0".parse().expect("an address"));
        let socket = Box::new(socket.expect("a socket"));
        let connection = pulsar_net::game::Client::new(socket, nobody, None, 1_000_000);
        let (key, _) = PlayerKey::new().expect("a key");
        Client::new(connection.expect("a client"), Arc::new(key))
    }

    /// An object goes out of relevance and another number of its stable id
    /// comes: whatever order that is heard in, the newer one stays.
    #[test]
    fn the_newer_number_of_a_stable_id_stays_in_every_order() {
        use Heard::{LeftOld, Spawn, State};
        let events = [Spawn(1), Spawn(2), State(1), State(2), LeftOld];
        let mut all = Vec::new();
        orders(&events, &mut Vec::new(), &mut all);
        for order in all {
            let mut game = crate::net::tests::game();
            let mut client = client();
            for heard in &order {
                match *heard {
                    Spawn(net) => client.remote.tell(ServerMessage::Spawn {
                        net,
                        stable_id: "thing".into(),
                        name: "thing".into(),
                        class: String::new(),
                        copy_of: String::new(),
                        role: String::new(),
                        values: 0,
                        schema: 0,
                    }),
                    State(net) => client
                        .remote
                        .place(net, [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0]),
                    LeftOld => client.remote.tell(ServerMessage::Left {
                        tick: 1,
                        objects: vec![1],
                        segments: Vec::new(),
                    }),
                }
                client.apply(&mut game);
                client.spawn_arrived(&mut game);
            }
            let here = game.scene_store.read_traced().world.entity_for("thing");
            let object = client.objects.get(&2).map(|object| object.entity);
            assert!(here.is_some() && here == object, "{order:?}");
            assert_eq!(client.objects.len(), 1, "{order:?}");
        }
    }

    /// Without it they could not ask it to come back.
    #[test]
    fn the_players_own_character_stays_when_it_is_out_of_reach() {
        let mut game = crate::net::tests::game();
        let mut client = client();
        let spawn = || ServerMessage::Spawn {
            net: 1,
            stable_id: "ann".into(),
            name: "ann".into(),
            class: String::new(),
            copy_of: String::new(),
            role: String::new(),
            values: 0,
            schema: 0,
        };
        let left = || ServerMessage::Left {
            tick: 1,
            objects: vec![1],
            segments: Vec::new(),
        };
        let controls = |net, turn| ServerMessage::Controls { net, turn };
        let mut hear = |client: &mut Client, message| {
            client.remote.tell(message);
            client.apply(&mut game);
            let lanes = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
            client.remote.place(1, lanes);
            client.spawn_arrived(&mut game);
            game.scene_store.read_traced().world.entity_for("ann")
        };
        let ann = hear(&mut client, spawn());
        assert!(ann.is_some());
        hear(&mut client, controls(1, 1));
        assert_eq!(hear(&mut client, left()), ann, "she is out of reach");
        assert_eq!(hear(&mut client, spawn()), ann, "she is back");
        assert!(client.expected.is_empty() && client.objects[&1].created);
        assert_eq!(hear(&mut client, left()), ann, "and away again");
        // She was destroyed there, or the player has another character.
        assert_eq!(hear(&mut client, controls(0, 2)), None);
        assert!(client.objects.is_empty());
    }
}
