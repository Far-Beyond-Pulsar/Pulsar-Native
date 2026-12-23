//! The server's side in the game: what is replicated, read from the world and
//! published for the network thread ([`super::delivery`]).

use crate::clock::Instant;
use engine_backend::scene::lock::SceneLockExt as _;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;

use editor_task_queue::{ServiceDescription, ServiceHandle, ThreadRole};
use engine_backend::scene::{SceneWorldExt, StableId};
use parking_lot::Mutex;
use pulsar_class::{ReplicationComponent, SeenBy};
use pulsar_net::game::Host;
use pulsar_scene_model::{attachments, Transform};
use pulsar_scenedb::{ChangeCursor, ChangeRead, Entity, World};
use pulsar_script_runtime::WireEntity;
use pulsar_script_vm::ReplicateTo;
use pulsar_state_sync::cells::{Audience, Fanout, Place, Publisher, Range, Value as CellValue};

use super::delivery::{Delivery, Made, Order, Publication, Shown};
use super::fields::{self, Fields, PropertyWatch};
use super::protocol::{encode, ServerMessage};
use super::{lanes_of, layout, NetSettings, Replicated, ServerStats};
use crate::roles::RoleEntity;
use crate::scripting::ScriptDriver;
use crate::tick::TickLoop;

struct Object {
    net: u32,
    /// Where it is in the grid, if only players near it have it.
    place: Option<Place>,
    /// Its transform as last said, if every player has it.
    said_place: Vec<u8>,
    stable_id: String,
    seen_by: SeenBy,
    fields: Fields,
    /// How many values it said at first.
    values: u16,
}

/// What one capture found.
#[derive(Default)]
struct News {
    made: Vec<Made>,
    values: Vec<CellValue>,
    gone: Vec<u32>,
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
    /// Every object is looked at again.
    start_over: bool,
    level: Option<String>,
    /// The objects the level came with, which clients have too: what they must
    /// be told about when one is destroyed. `None` before the first tick.
    placed: Option<HashSet<String>>,
    next_id: u32,
    tick: u32,
    next_send_us: u64,
    full: bool,
    orders: Option<Sender<Order>>,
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
        let shown = Arc::new(Mutex::new(Shown::default()));
        let delivery = Delivery::new(host, settings, world, receiver, shown.clone(), started);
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
            start_over: true,
            level: None,
            placed: None,
            next_id: 1,
            tick: 0,
            next_send_us: 0,
            full: false,
            orders: Some(orders),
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
        let candidates = self.candidates(world, driver.as_deref_mut());
        let driver = driver.as_deref();
        for entity in candidates {
            self.judge(world, driver, entity, &mut news);
        }
        self.drop_lost(world, game, &mut news);
        self.read_places(world, &mut news);
        self.read_fields(world, driver, &mut news);
        for entity in std::mem::take(&mut self.new) {
            let Some(object) = self.objects.get(&entity) else {
                continue;
            };
            news.made.push(Made {
                net: object.net,
                spawn: introduction(world, entity, object),
                everywhere: object.seen_by == SeenBy::Everyone,
            });
        }
        let changes = self.publisher.publish(self.tick);
        self.order(Order::Publish(Publication {
            tick: self.tick,
            changes,
            made: news.made,
            values: news.values,
            gone: news.gone,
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
            seen_by(world, driver, entity)
        });
        let rule = rule.flatten();
        if self.objects.get(&entity).map(|object| object.seen_by) == rule {
            return;
        }
        if let Some(object) = self.objects.remove(&entity) {
            self.let_go(entity, object, news);
        }
        let (Some(seen_by), Some(stable_id)) = (rule, world.stable_id_of(entity)) else {
            return;
        };
        let object = Object {
            net: self.next_id,
            place: None,
            said_place: Vec::new(),
            stable_id: stable_id.to_owned(),
            seen_by,
            fields: Fields::new(world, driver, entity, &mut self.watch),
            values: 0,
        };
        self.next_id += 1;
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
            if object.seen_by == SeenBy::Everyone {
                let place = fields::write_place(&lanes);
                if place != object.said_place {
                    news.values.push(CellValue {
                        object: object.net,
                        field: fields::PLACE,
                        to: Audience::Everyone,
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
            let (net, seen_by) = (object.net, object.seen_by);
            let values = &mut news.values;
            let mut count = 0;
            let mut say = |said: fields::Said| {
                let to = match (said.to, seen_by) {
                    (ReplicateTo::Everyone, SeenBy::Nearby) => Audience::Near,
                    (ReplicateTo::Everyone, SeenBy::Everyone) => Audience::Everyone,
                    // Nobody owns an object yet.
                    (ReplicateTo::Owner, _) => return,
                };
                count += 1;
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
            let to = match object.seen_by {
                SeenBy::Nearby => Audience::Near,
                SeenBy::Everyone => Audience::Everyone,
            };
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
        let level = game.current_level().map(str::to_owned);
        if level == self.level && self.placed.is_some() {
            return;
        }
        let store = game.scene_store.read_traced();
        let ids = store.world.query::<&StableId>();
        self.placed = Some(ids.map(|(_, id)| id.0.clone()).collect());
        if level == self.level {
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
        self.level.clone_from(&level);
        self.order(Order::Level {
            tick: self.tick,
            level,
        });
    }

    /// Publish the world when a send is due. While a level loads there is
    /// nothing to publish; the players are kept by the network thread.
    pub fn tick(&mut self, game: &mut TickLoop, now: u64, loading: bool) {
        if loading || now < self.next_send_us {
            return;
        }
        let start = Instant::now();
        self.next_send_us = now.max(self.next_send_us + self.settings.send_interval_us);
        self.tick += 1;
        self.follow_level(game);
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
fn introduction(world: &World, entity: Entity, object: &Object) -> Vec<u8> {
    encode(&ServerMessage::Spawn {
        net: object.net,
        stable_id: object.stable_id.clone(),
        name: world
            .get::<pulsar_scene_model::Name>(entity)
            .map_or_else(String::new, |name| name.0.clone()),
        class: pulsar_class::world::class_instance_of(world, entity)
            .map_or_else(String::new, |class| class.class_name),
        role: world
            .get::<RoleEntity>(entity)
            // The host's own character is no one else's.
            .filter(|marker| !crate::roles::is_players(marker.role))
            .map_or_else(String::new, |marker| marker.role.to_owned()),
        values: object.values,
        schema: object.fields.schema(),
    })
}

/// Which players have `entity`; `None`: the server keeps it to itself.
fn seen_by(world: &World, driver: Option<&ScriptDriver>, entity: Entity) -> Option<SeenBy> {
    if let Some(rule) = pulsar_class::replication::rule(world, entity) {
        return rule.replicated.then_some(rule.seen_by);
    }
    let role = world.get::<RoleEntity>(entity).map(|marker| marker.role);
    if role == Some(pulsar_traits::builtin::GAME_STATE_ROLE) {
        return Some(SeenBy::Everyone);
    }
    let says = || {
        let driver = driver?;
        let module = driver.runtime().module_of(driver.instance_of(entity)?)?;
        (!module.replicated.is_empty()).then_some(())
    };
    let marked = world.get::<Replicated>(entity).is_some();
    (marked || says().is_some()).then_some(SeenBy::Nearby)
}
