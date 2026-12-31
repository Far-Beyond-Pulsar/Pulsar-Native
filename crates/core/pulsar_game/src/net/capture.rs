//! The server's side in the game: what is replicated, read from the world.

use engine_backend::scene::SceneWorldExt;
use std::collections::{BTreeMap, HashSet};

use engine_backend::scene::lock::SceneLockExt as _;
use pulsar_class::replication::{self, is_same_everywhere, Copied, CopyOf, Owner, PlayerId};
use pulsar_class::{ReplicationComponent, SeenBy};
use pulsar_scene_model::frames::RigidFrame;
use pulsar_scene_model::helm::Helm;
use pulsar_scene_model::hierarchy_transform::world_transform_of;
use pulsar_scene_model::past::{Lies, Past};
use pulsar_scene_model::piloted::Piloted;
use pulsar_scene_model::talk::Speaker;
use pulsar_scene_model::{attachments, Parent, Transform};
use pulsar_scenedb::{ChangeRead, Entity, World};
use pulsar_script_runtime::WireEntity;
use pulsar_script_vm::ReplicateTo;
use pulsar_traits::builtin::{
    GAME_MODE_ROLE, GAME_STATE_ROLE, PLAYER_CHARACTER_ROLE, PLAYER_CONTROLLER_ROLE,
};

use super::across::{Near, Shown};
use super::fields::{self, Fields};
use super::frames::Placed;
use super::on::{Base, Bases, On};
use super::orders::{Made, News, Order, Passed, Publication, Said, Speaks, Spot, To};
use super::protocol::{Answered, Call, ServerMessage, Stood as Answer};
use super::server::{away, Object, Seat, Seen, Server, Stood};
use super::{lanes_of, states, Replicated};
use crate::roles::RoleEntity;
use crate::scripting::remote::CallTo;
use crate::scripting::ScriptDriver;
use crate::tick::TickLoop;
use crate::zones::Zone;

impl Server {
    /// Read what moved, changed, appeared and went since the last send, and
    /// publish it.
    /// Returns those of the level's objects that were destroyed.
    pub(super) fn capture(&mut self, game: &TickLoop) -> Vec<String> {
        let mut driver = game
            .scripts
            .as_ref()
            .map(|driver| driver.lock().unwrap_or_else(|p| p.into_inner()));
        let mut driver = driver.as_deref_mut();
        let store = game.scene_store.read_traced();
        let world = &store.world;
        let mut news = News::default();
        for (player, refused) in self.turned_away.drain(..) {
            news.tell(player, refused);
        }
        for entity in self.candidates(world, driver.as_deref_mut()) {
            self.judge(world, driver.as_deref(), entity, &mut news);
        }
        let went = driver.as_deref_mut().map(ScriptDriver::take_gone_on);
        let went = went.unwrap_or_default();
        let mut destroyed = self.drop_lost(world, game, &went, &mut news);
        // What came and went between two sends was never told of.
        let came = driver.as_deref_mut().map(ScriptDriver::take_came);
        for stable_id in came.unwrap_or_default() {
            let is_level = self.is_placed(game, &stable_id);
            let is_there = world.entity_for(&stable_id).is_some() || went.contains(&stable_id);
            if is_level && !is_there && !destroyed.contains(&stable_id) {
                destroyed.push(stable_id);
            }
        }
        for stable_id in destroyed.iter().cloned() {
            self.order(Order::Destroyed { stable_id });
        }
        self.read_owners(world, &mut news);
        let bases = self.read_places(world, game, &mut news);
        if let Some(driver) = driver.as_deref_mut() {
            self.remember(world, &bases, driver.past());
        }
        self.read_fields(world, driver.as_deref(), &mut news);
        if !self.zone {
            news.logs = self.logs.news(world);
        }
        // The gateway has players this server does not know of: those with no
        // body, or with one elsewhere.
        let is_heard = self.has_players;
        if is_heard || self.zone {
            let anew = !std::mem::replace(&mut self.told_states, true);
            // Zones keep no match together: say nothing rather than complain.
            let unsaid = self
                .zone
                .then_some(crate::scripting::driver::match_state::STATE);
            news.states = states::news(world, anew, |state| {
                is_same_everywhere(state) || (is_heard && Some(state) != unsaid)
            });
            news.states.pieces.append(&mut self.scenery.news);
        } else {
            self.told_states = false;
        }
        if self.zone {
            // The other zones would not have the rest, nor who comes from them.
            let pieces = &mut news.states.pieces;
            let all = pieces.len();
            pieces.retain(|(piece, _)| is_same_everywhere(&piece.state));
            if pieces.len() < all && !std::mem::replace(&mut self.said_no_states, true) {
                tracing::error!(
                    "Players of a world in zones do not see what is simulated for all of it"
                );
            }
        }
        if let Some(driver) = driver.as_deref_mut() {
            let new = self.new.iter();
            let new = new.filter_map(|entity| Some((*self.numbers.get(entity)?, *entity)));
            driver.number(new, &news.gone);
            driver.number(std::iter::empty(), &news.went);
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
        news.answers = self.read_answers(world);
        news.speaks = self.read_speakers(world, driver.as_deref());
        let mut near = Vec::new();
        let mut calls = Vec::new();
        if let Some(driver) = driver {
            if let Some(across) = &mut self.across {
                let near_ones = self.objects.iter();
                let near_ones = near_ones.filter(|(_, object)| object.seen == Seen::Near);
                near = across.tell(&Shown {
                    world,
                    driver,
                    objects: &near_ones
                        .map(|(entity, object)| (*entity, object.net))
                        .collect(),
                    values: &news.values,
                });
            }
            calls = self.read_calls(world, driver, &mut near);
        }
        (news.views, news.stood, news.calls) = (views, stood, calls);
        for (zone, near) in near {
            self.order(Order::Near(zone, near));
        }
        let (frame, placed) = self.grid.publish();
        news.placed = placed;
        let frames = self.frames.take_news();
        self.order(Order::Publish(Box::new(Publication {
            tick: self.tick,
            slot: self.slot,
            frame,
            frames,
            news,
        })));
        destroyed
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
        if !world.is_alive(entity) {
            // Its component went with it: `drop_lost` says what became of it.
            return;
        }
        for instance in attachments::instances(world, entity) {
            if world.get::<ReplicationComponent>(instance).is_some() {
                self.ruled.insert(instance, entity);
            }
        }
        let rule = seen(world, driver, entity);
        if self.objects.get(&entity).map(|object| object.seen) == rule {
            return;
        }
        if let Some(object) = self.objects.remove(&entity) {
            self.let_go(entity, object, false, news);
        }
        let (Some(seen), Some(stable_id)) = (rule, world.stable_id_of(entity)) else {
            return;
        };
        let object = Object {
            net: self.next_id,
            place: None,
            complained: false,
            stood: None,
            spot: None,
            answered: Vec::new(),
            said_place: Vec::new(),
            on: On::Level,
            base: None,
            stable_id: stable_id.to_owned(),
            seen,
            owner: replication::owner_of(world, entity).and_then(away),
            fields: Fields::new(world, driver, entity, &mut self.watch),
            values: 0,
        };
        self.next_id += 1;
        if let Some(owner) = object.owner {
            let net = object.net;
            news.tell(owner, ServerMessage::Owns { net, yours: true });
        }
        self.numbers.insert(entity, object.net);
        self.objects.insert(entity, object);
        self.new.push(entity);
    }

    /// `went`: it goes on in another zone.
    fn let_go(&mut self, entity: Entity, object: Object, went: bool, news: &mut News) {
        self.numbers.remove(&entity);
        object.fields.unwatch(&mut self.watch);
        self.grid.remove(object.net, object.place);
        if went {
            news.went.push(object.net);
            return;
        }
        news.gone.push(object.net);
        if let Seen::By(player) = object.seen {
            let gone = ServerMessage::Gone {
                tick: self.tick,
                objects: vec![object.net],
            };
            news.tell(player, gone);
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
                news.tell(before, ServerMessage::Owns { net, yours: false });
            }
            if let Some(owner) = owner {
                news.tell(owner, ServerMessage::Owns { net, yours: true });
            }
        }
    }

    /// Tell the players what they control; where each of them is.
    fn read_players(
        &mut self,
        world: &World,
        driver: Option<&ScriptDriver>,
        news: &mut News,
    ) -> Vec<(u32, Spot)> {
        let mut views = Vec::new();
        let objects = &self.objects;
        let place = |pawn: Entity| {
            let told = objects.get(&pawn).and_then(|object| object.spot);
            told.or_else(|| {
                let at = world_transform_of(world, pawn)?.position;
                let on = On::Level.key().0;
                Some(Spot { on, at })
            })
        };
        if self.someone_plays {
            let pawn = driver.and_then(|driver| driver.character_of(0));
            views.extend(pawn.and_then(place).map(|place| (0, place)));
        }
        for (player, seat) in &mut self.players {
            let pawn = driver.and_then(|driver| driver.character_of(PlayerId::from(*player)));
            views.extend(pawn.and_then(place).map(|place| (*player, place)));
            let net = pawn.and_then(|pawn| self.numbers.get(&pawn).copied());
            let net = net.unwrap_or(0);
            if net != seat.told {
                // Whose character went to another zone has it still.
                let went = net == 0 && news.went.contains(&seat.told);
                *seat = Seat {
                    told: net,
                    pawn: pawn.filter(|_| net != 0),
                    turn: seat.turn + 1,
                    answered: 0,
                    identity: std::mem::take(&mut seat.identity),
                };
                let turn = seat.turn;
                if !went {
                    news.tell(*player, ServerMessage::Controls { net, turn });
                }
            }
        }
        views
    }

    /// Who may hear the players, where that changed.
    fn read_speakers(
        &mut self,
        world: &World,
        driver: Option<&ScriptDriver>,
    ) -> Vec<(u32, Option<Speaks>)> {
        let here = driver.and_then(|driver| driver.character_of(0));
        let here = here.filter(|_| self.someone_plays).map(|pawn| (0, pawn));
        let away = self.players.iter();
        let away = away.filter_map(|(player, seat)| Some((*player, seat.pawn?)));
        let now: BTreeMap<u32, Speaks> = here
            .into_iter()
            .chain(away)
            .filter_map(|(player, pawn)| {
                let Speaker { reach, channel } = world.get::<Speaker>(pawn)?.clone();
                let net = self.numbers.get(&pawn).copied().unwrap_or(0);
                Some((
                    player,
                    Speaks {
                        net,
                        reach,
                        channel,
                    },
                ))
            })
            .collect();
        if now == self.speaks {
            return Vec::new();
        }
        let silent = self
            .speaks
            .keys()
            .filter(|player| !now.contains_key(player));
        let mut changed: Vec<_> = silent.map(|player| (*player, None)).collect();
        for (player, speaks) in &now {
            if self.speaks.get(player) != Some(speaks) {
                changed.push((*player, Some(speaks.clone())));
            }
        }
        self.speaks = now;
        changed
    }

    /// How the players' characters stand after what they asked.
    fn read_stands(&mut self, world: &World) -> Vec<(u32, Answer)> {
        let seats = self.players.iter_mut();
        let stood = seats.filter_map(|(player, seat)| {
            let (number, stand) = world.get::<Piloted>(seat.pawn?)?.stand()?;
            let new = number > std::mem::replace(&mut seat.answered, number);
            new.then(|| (*player, Answer::new(seat.turn, number, stand)))
        });
        stood.collect()
    }

    /// What plugins say of the objects that players steer.
    fn read_answers(&mut self, world: &World) -> Vec<(u32, Answered)> {
        let helms = world.query::<&Helm>();
        let answers = helms.filter_map(|(entity, helm)| {
            let object = self.objects.get_mut(&entity)?;
            let new = !helm.answers().is_empty() && object.answered != helm.answers();
            let player = replication::owner_of(world, entity).and_then(away);
            let player = player.filter(|_| new)?;
            object.answered = helm.answers().to_vec();
            let answered = Answered {
                net: object.net,
                answer: object.answered.clone(),
            };
            Some((player, answered))
        });
        answers.collect()
    }

    /// What values call `entity`; `None`: its stable id.
    fn number_for_players(&self, entity: Entity) -> Option<u32> {
        // The number a player has for it is the gateway's.
        let numbers = (!self.zone).then_some(&self.numbers)?;
        numbers.get(&entity).copied()
    }

    /// What scripts called that runs on the players' machines.
    fn read_calls(
        &self,
        world: &World,
        driver: &mut ScriptDriver,
        near: &mut Vec<(Zone, Near)>,
    ) -> Vec<Passed> {
        let mut calls = Vec::new();
        for (function, call) in driver.take_calls() {
            let to = match call.to {
                CallTo::Everyone => None,
                CallTo::Player(player) => away(player),
                // Of an object that another zone has.
                CallTo::Server => {
                    let name = |_| None;
                    let args = fields::write_args(world, &call, name);
                    let id = world.stable_id_of(call.entity);
                    if let (Some(across), Some(args), Some(id)) = (&self.across, args, id) {
                        near.extend(across.call(id, function, args, call.entity));
                    }
                    continue;
                }
            };
            let Some(net) = self.numbers.get(&call.entity).copied() else {
                tracing::debug!(function = %call.function, "Not called elsewhere: no player has the object");
                continue;
            };
            let name = |entity: Entity| self.number_for_players(entity);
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
                    seen: None,
                },
            });
        }
        calls
    }

    /// Let go of the objects that are not there any more.
    /// Those of `went` go on in another zone.
    fn drop_lost(
        &mut self,
        world: &World,
        game: &TickLoop,
        went: &HashSet<String>,
        news: &mut News,
    ) -> Vec<String> {
        let mut all_destroyed = Vec::new();
        let lost: Vec<(Entity, Object)> = self
            .objects
            .extract_if(|entity, _| world.get::<Transform>(*entity).is_none())
            .collect();
        for (entity, object) in lost {
            let went = went.contains(&object.stable_id) && !world.is_alive(entity);
            let destroyed = !world.is_alive(entity)
                && !went
                // Its part of the level left and came back since.
                && world.entity_for(&object.stable_id).is_none()
                && self.is_placed(game, &object.stable_id)
                // Absent, but only because the server's own view is elsewhere.
                && !game
                    .level_streaming()
                    .is_some_and(|level| level.is_streamed_out(&object.stable_id));
            if destroyed {
                all_destroyed.push(object.stable_id.clone());
            }
            self.let_go(entity, object, went, news);
        }
        all_destroyed
    }

    /// Whether the level has the object, in the world when it began or in a
    /// cell that came in since.
    fn is_placed(&self, game: &TickLoop, stable_id: &str) -> bool {
        let placed = self.placed.as_ref();
        placed.is_some_and(|placed| placed.contains(stable_id))
            || game
                .level_streaming()
                .is_some_and(|level| level.is_of_level(stable_id))
    }

    /// Where every object is. Returns what loose ones can be on.
    fn read_places(&mut self, world: &World, game: &TickLoop, news: &mut News) -> Bases {
        let shared = self.objects.iter();
        let shared = shared.filter(|(_, object)| !matches!(object.seen, Seen::By(_)));
        let shared: HashSet<Entity> = shared.map(|(entity, _)| *entity).collect();
        let mut frames = std::mem::take(&mut self.frames);
        let mut next = self.next_id;
        let has = |entity: Entity| {
            let of_level = |id: &str| self.is_placed(game, id) || game.is_frame_of_zones(id);
            shared.contains(&entity)
                || world.stable_id_of(entity).is_some_and(of_level)
                // Another zone has it for them.
                || world.get::<Copied>(entity).is_some()
        };
        let mut found = Vec::with_capacity(self.objects.len());
        let bases = frames.begin(world, &has, &mut next, news);
        for (entity, object) in &self.objects {
            let Some(transform) = world.get::<Transform>(*entity) else {
                continue;
            };
            let own = pulsar_scenedb::SharedCell::load(transform);
            let numbers = (&mut next, &mut *news);
            let placed = frames.place(world, (*entity, own), (&bases, object.base), &has, numbers);
            found.push((*entity, placed));
        }
        (self.frames, self.next_id) = (frames, next);
        for (entity, placed) in found {
            let Some(object) = self.objects.get_mut(&entity) else {
                continue;
            };
            let Placed { on, at, base } = placed;
            object.base = base;
            object.spot = Some(Spot {
                on: on.key().0,
                at: at.position,
            });
            let lanes = lanes_of(&at);
            if object.seen != Seen::Near {
                // Its pose says where a frame is.
                let is_told = !object.said_place.is_empty() && object.on == on;
                if is_told && world.get::<RigidFrame>(entity).is_some() {
                    continue;
                }
                object.on = on;
                let place = fields::write_place(on.key(), &lanes);
                if place != object.said_place {
                    news.values.push(Said {
                        net: object.net,
                        field: fields::PLACE,
                        to: object.seen.audience(),
                        bytes: place.clone(),
                    });
                    object.said_place = place;
                }
                continue;
            }
            let set = self
                .grid
                .set(object.net, on.key(), &mut object.place, &lanes);
            if let Err(why) = set {
                let said = &mut object.complained;
                self.complaints.hear(why, &object.stable_id, said);
            }
        }
        bases
    }

    /// Keep where objects are in the world, for the shots of players who see
    /// them there later.
    fn remember(&mut self, world: &World, bases: &Bases, past: &mut Past) {
        let span = self.settings.look_back;
        if span == 0.0 {
            return;
        }
        // What players are shown is counted so too: a gateway puts the zones'
        // sends together.
        let moment = if self.zone {
            self.slot
        } else {
            u64::from(self.tick)
        };
        past.begin(moment, span);
        for (entity, object) in &mut self.objects {
            // What one player alone has moves only for them.
            if matches!(object.seen, Seen::By(_)) {
                continue;
            }
            let base = object.base.map(Base::object);
            object.stood = keep(world, past, *entity, base, object.stood, 0);
        }
        // Where the ground is counts for what is on it, whoever has it.
        let before = std::mem::take(&mut self.stood_frames);
        for (frame, _) in world.query::<&RigidFrame>() {
            let is_known =
                self.objects.contains_key(&frame) || world.get::<Copied>(frame).is_some();
            if !is_known {
                let last = before.get(&frame).copied();
                let now = keep(world, past, frame, None, last, 0);
                self.stood_frames.extend(now.map(|now| (frame, now)));
            }
        }
        let before = std::mem::take(&mut self.copies);
        for (copy, _) in world.query::<&Copied>() {
            let last = before.get(&copy).copied();
            // Its own zone said where it is with the send before. What that is
            // relative to is where it is now.
            let base = world_transform_of(world, copy)
                .filter(|_| !bases.is_empty())
                .and_then(|at| {
                    let place = at.position.into();
                    let last = last.and_then(|last| last.lies.on).map(Base::Ground);
                    bases.below(world, copy, place, last)
                });
            let now = keep(world, past, copy, base.map(Base::object), last, 1);
            self.copies.extend(now.map(|now| (copy, now)));
        }
    }

    /// What the objects say of themselves that they did not say before.
    fn read_fields(&mut self, world: &World, driver: Option<&ScriptDriver>, news: &mut News) {
        let changed: Vec<Entity> = self.watch.poll(world);
        let numbers = (!self.zone).then_some(&self.numbers);
        let name = |entity: Entity, put: &mut dyn FnMut(WireEntity<'_>)| {
            let number = numbers.and_then(|numbers| numbers.get(&entity).copied());
            fields::name_of(world, number, entity, put);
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
                    ReplicateTo::Owner => To::Player(owner.unwrap_or(0)),
                };
                values.push(Said {
                    net,
                    field: said.field,
                    to,
                    bytes: said.bytes,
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
            let Some(object) = object.and_then(|owner| self.objects.get_mut(&owner)) else {
                continue;
            };
            let to = object.seen.audience();
            object.fields.properties_of(world, Some(instance), |said| {
                news.values.push(Said {
                    net: object.net,
                    field: said.field,
                    to,
                    bytes: said.bytes,
                });
            });
        }
    }
}

/// Note in `past` where `object` is, `late` moments ago: under its parent, or
/// loose on `base`. `last` is where it was before.
fn keep(
    world: &World,
    past: &mut Past,
    object: Entity,
    base: Option<Entity>,
    last: Option<Stood>,
    late: u64,
) -> Option<Stood> {
    let transform = world.get::<Transform>(object)?;
    let ground = world.get::<Parent>(object).map(|parent| parent.0).or(base);
    let lanes = || lanes_of(&pulsar_scenedb::SharedCell::load(transform));
    let free = ground.is_none().then(lanes);
    past.stands_on(object, ground);
    if let Some(last) = last.filter(|last| free.is_some() && last.free == free) {
        return Some(last);
    }
    let before = last.map(|last| last.lies);
    let lies = Lies::of(world, object, ground, before)?;
    if let Some(before) = before.filter(|before| *before != lies) {
        past.note(object, before, lies, late);
    }
    Some(Stood { free, lies })
}

/// The message that introduces an object to a player.
fn introduction(
    world: &World,
    driver: Option<&ScriptDriver>,
    entity: Entity,
    object: &Object,
) -> ServerMessage {
    ServerMessage::Spawn {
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
    }
}

/// Which players have `entity`; `None`: the server keeps it to itself.
fn seen(world: &World, driver: Option<&ScriptDriver>, entity: Entity) -> Option<Seen> {
    if world.get::<Copied>(entity).is_some() {
        // The zone that has it tells of it.
        return None;
    }
    // Everyone is to know where the ground of others is.
    let near = match world.get::<RigidFrame>(entity) {
        Some(_) => Seen::Everyone,
        None => Seen::Near,
    };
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
            SeenBy::Nearby => near,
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
    (marked || says().is_some()).then_some(near)
}
