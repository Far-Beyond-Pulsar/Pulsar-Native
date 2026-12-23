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
use pulsar_net::game::Host;
use pulsar_scene_model::Transform;
use pulsar_scenedb::{Entity, World};
use pulsar_state_sync::cells::{Fanout, Place, Publisher, Range};

use super::delivery::{Delivery, Order, Publication, Shown};
use super::protocol::{encode, ServerMessage};
use super::{lanes_of, layout, NetSettings, Replicated, ServerStats};
use crate::tick::TickLoop;

struct Object {
    net: u32,
    place: Option<Place>,
    stable_id: String,
    /// The last send it was there for.
    seen: u32,
}

pub(super) struct Server {
    settings: NetSettings,
    publisher: Publisher,
    objects: HashMap<Entity, Object>,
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

    /// Read what moved, appeared and went since the last send, and publish it.
    fn capture(&mut self, game: &TickLoop) {
        let store = game.scene_store.read_traced();
        let world = &store.world;
        let (mut made, mut gone) = (Vec::new(), Vec::new());
        let mut seen = 0;
        for (entity, _) in world.query::<&Replicated>() {
            let Some(transform) = world.get::<Transform>(entity) else {
                continue;
            };
            let lanes = lanes_of(&pulsar_scenedb::SharedCell::load(transform));
            if !self.objects.contains_key(&entity) {
                let Some(stable_id) = world.stable_id_of(entity) else {
                    continue;
                };
                let object = Object {
                    net: self.next_id,
                    place: None,
                    stable_id: stable_id.to_owned(),
                    seen: 0,
                };
                self.next_id += 1;
                made.push((object.net, introduction(world, entity, &object)));
                self.objects.insert(entity, object);
            }
            let Some(object) = self.objects.get_mut(&entity) else {
                continue;
            };
            seen += 1;
            object.seen = self.tick;
            if !self.publisher.set(object.net, &mut object.place, &lanes) && !self.full {
                self.full = true;
                tracing::error!("Too many replicated objects; players do not see all of them");
            }
        }
        if seen != self.objects.len() {
            let tick = self.tick;
            let lost: Vec<(Entity, Object)> =
                self.objects.extract_if(|_, o| o.seen != tick).collect();
            for (entity, object) in lost {
                gone.push(object.net);
                if let Some(place) = object.place {
                    self.publisher.remove(place);
                }
                let placed = self.placed.as_ref();
                let destroyed = !world.is_alive(entity)
                    && placed.is_some_and(|placed| placed.contains(&object.stable_id))
                    // Absent, but only because the server's own view is elsewhere.
                    && !game
                        .level_streaming()
                        .is_some_and(|level| level.is_streamed_out(&object.stable_id));
                if destroyed {
                    self.order(Order::Destroyed {
                        stable_id: object.stable_id,
                    });
                }
            }
        }
        let changes = self.publisher.publish(self.tick);
        self.order(Order::Publish(Publication {
            tick: self.tick,
            changes,
            made,
            gone,
        }));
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
            if let Some(place) = object.place {
                self.publisher.remove(place);
            }
        }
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
    })
}
