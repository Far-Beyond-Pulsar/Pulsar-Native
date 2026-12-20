//! A client's side: mirror what the server says into the local world.

use engine_backend::scene::lock::SceneLockExt as _;
use std::collections::{HashMap, VecDeque};

use engine_backend::scene::{SceneWorldExt, SpawnObject};
use pulsar_net::game::{Event, HOST};
use pulsar_scene_model::Transform;
use pulsar_scenedb::{Entity, World};
use pulsar_state_sync::Session;

use super::protocol::{decode, encode, ClientMessage, ServerMessage, PROTOCOL};
use super::{lanes_of, session_config, transform_of, Lanes};
use crate::tick::TickLoop;

const VIEW_US: u64 = 100_000;
/// States kept for objects whose spawn has not arrived.
const MAX_STATES: usize = 65_536;

struct Mirrored {
    entity: Entity,
    /// Made here because the server said so (not part of the level).
    created: bool,
}

struct Joined {
    session: Session<u64>,
    position_step: f64,
}

pub(super) struct Client {
    connection: pulsar_net::game::Client,
    joined: Option<Joined>,
    inbox: VecDeque<ServerMessage>,
    objects: HashMap<u32, Mirrored>,
    /// The newest state of each object, by server tick.
    states: HashMap<u32, (u32, Lanes)>,
    view: Option<[f32; 3]>,
    next_view_us: u64,
}

impl Client {
    pub fn new(connection: pulsar_net::game::Client) -> Self {
        Self {
            connection,
            joined: None,
            inbox: VecDeque::new(),
            objects: HashMap::new(),
            states: HashMap::new(),
            view: None,
            next_view_us: 0,
        }
    }

    pub fn counts(&self) -> (usize, usize) {
        (usize::from(self.joined.is_some()), self.objects.len())
    }

    fn receive(&mut self, now: u64) {
        let mut events = Vec::new();
        self.connection.poll(now, &mut events);
        for event in events {
            match event {
                Event::Connected(_) => {}
                Event::Disconnected(_) => {
                    tracing::warn!("Lost the server");
                    self.joined = None;
                }
                Event::Message(HOST, bytes) => match decode::<ServerMessage>(&bytes) {
                    // Read at once: state datagrams need the session.
                    Some(ServerMessage::Welcome {
                        protocol,
                        level,
                        position_step,
                    }) => {
                        if protocol != PROTOCOL || !(position_step > 0.0) {
                            tracing::error!(protocol, "The server runs another version");
                            self.close(now);
                            return;
                        }
                        tracing::info!("Joined the server");
                        self.joined = Some(Joined {
                            session: Session::new(session_config(position_step)),
                            position_step,
                        });
                        if let Some(level) = level {
                            self.inbox.push_back(ServerMessage::Level { level });
                        }
                    }
                    Some(message) => self.inbox.push_back(message),
                    None => tracing::warn!("Unreadable message from the server"),
                },
                Event::State(_, bytes) => {
                    let Some(joined) = &mut self.joined else {
                        continue;
                    };
                    let states = &mut self.states;
                    let result = joined.session.receive(
                        &bytes,
                        now,
                        |_, &key, _, tick, values| {
                            let (Ok(net), Ok(lanes)) =
                                (u32::try_from(key), Lanes::try_from(values))
                            else {
                                return;
                            };
                            if states.len() < MAX_STATES || states.contains_key(&net) {
                                states.insert(net, (tick, lanes));
                            }
                        },
                        |_, _, _| {},
                    );
                    if let Err(error) = result {
                        tracing::debug!(?error, "Bad state datagram");
                    }
                }
                Event::Message(..) => {}
            }
        }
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
        stable_id: String,
        name: String,
        class: &str,
        lanes: &Lanes,
    ) -> Option<Mirrored> {
        if let Some(entity) = world.entity_for(&stable_id) {
            return Some(Mirrored {
                entity,
                created: false,
            });
        }
        let entity = match (&game.scripts, class.is_empty()) {
            (Some(driver), false) => {
                let entity = world.spawn();
                let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
                driver.spawn_mirrored(
                    world,
                    entity,
                    class,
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
        Some(Mirrored {
            entity,
            created: true,
        })
    }

    /// Apply queued messages, in order, until one needs a level loaded.
    fn apply(&mut self, game: &mut TickLoop) {
        let store = game.scene_store.clone();
        while !game.level_load_pending() {
            let Some(message) = self.inbox.pop_front() else {
                break;
            };
            match message {
                ServerMessage::Level { level } => {
                    // The load replaces the world's objects.
                    self.objects.clear();
                    self.states.clear();
                    if game.current_level() != Some(level.as_str()) {
                        game.request_level(level);
                    }
                }
                ServerMessage::Spawn {
                    net,
                    tick,
                    stable_id,
                    name,
                    class,
                    lanes,
                } => {
                    if self.objects.contains_key(&net) {
                        continue;
                    }
                    let mut store = store.write_traced();
                    if let Some(object) =
                        Self::spawn(game, &mut store.world, stable_id, name, &class, &lanes)
                    {
                        self.objects.insert(net, object);
                        if self
                            .states
                            .get(&net)
                            .is_none_or(|(newest, _)| *newest <= tick)
                        {
                            self.states.insert(net, (tick, lanes));
                        }
                    }
                }
                ServerMessage::Hide { net } => {
                    self.states.remove(&net);
                    if let Some(object) = self.objects.remove(&net) {
                        if object.created {
                            Self::remove(game, &mut store.write_traced().world, object.entity);
                        }
                    }
                }
                ServerMessage::Despawn { net, stable_id } => {
                    if let Some(net) = net {
                        self.states.remove(&net);
                        self.objects.remove(&net);
                    }
                    let mut store = store.write_traced();
                    if let Some(entity) = store.world.entity_for(&stable_id) {
                        Self::remove(game, &mut store.world, entity);
                    }
                }
                ServerMessage::Refused { reason } => {
                    tracing::error!("The server refused: {reason}")
                }
                ServerMessage::Bye => tracing::info!("The server closed the session"),
                ServerMessage::Welcome { .. } => {}
            }
        }
    }

    /// The server's state wins: write it wherever the local world differs.
    fn enforce(&self, world: &mut World) {
        let Some(joined) = &self.joined else { return };
        let schema = session_config(joined.position_step).groups.remove(0).schema;
        for (net, object) in &self.objects {
            let Some((_, lanes)) = self.states.get(net) else {
                continue;
            };
            let Some(local) = world
                .get::<Transform>(object.entity)
                .map(|t| pulsar_scenedb::SharedCell::load(t))
            else {
                continue;
            };
            let local = lanes_of(&local);
            if (0..9).any(|i| schema.quantise(i, local[i]) != schema.quantise(i, lanes[i])) {
                if let Some(mut transform) = world.get_mut::<Transform>(object.entity) {
                    *transform.get_mut() = transform_of(lanes);
                }
            }
        }
    }

    fn report_view(&mut self, game: &TickLoop, now: u64) {
        if now < self.next_view_us || self.joined.is_none() {
            return;
        }
        self.next_view_us = now + VIEW_US;
        let store = game.scene_store.read_traced();
        let Some(camera) =
            crate::camera_selection::select_world_camera(&store, game.view_targets().local())
        else {
            return;
        };
        let position = camera.position.to_array().map(|v| v as f32);
        let moved = self
            .view
            .is_none_or(|old| (0..3).any(|i| (old[i] - position[i]).abs() > 1.0));
        if moved {
            self.view = Some(position);
            self.connection
                .send(&encode(&ClientMessage::View { position }));
        }
    }

    pub fn tick(&mut self, game: &mut TickLoop, now: u64, loading: bool) {
        self.receive(now);
        if !loading {
            self.apply(game);
            if !game.level_load_pending() {
                self.enforce(&mut game.scene_store.write_traced().world);
            }
            self.report_view(game, now);
        }
        let mut datagram = Vec::new();
        if let Some(joined) = &mut self.joined {
            if joined.session.build(now, &mut datagram) {
                self.connection.send_state(&datagram, now);
            }
        }
        self.connection.flush(now);
    }

    pub fn close(&mut self, now: u64) {
        self.connection.send(&encode(&ClientMessage::Bye));
        self.connection.flush(now);
        self.joined = None;
    }
}
