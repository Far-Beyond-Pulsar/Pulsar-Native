//! The server's side: who is connected, what is replicated, and what each
//! player is told about.

use engine_backend::scene::lock::SceneLockExt as _;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use engine_backend::scene::SceneWorldExt;
use pulsar_net::game::{Event, Host};
use pulsar_scene_model::Transform;
use pulsar_scenedb::{Entity, World};
use pulsar_state_sync::{InterestMap, Session, Viewer};

use super::protocol::{decode, encode, ClientMessage, ServerMessage, PROTOCOL};
use super::{lanes_of, session_config, Lanes, NetSettings, Replicated, ServerStats, StepTimes};
use crate::tick::TickLoop;

/// How often interest is evaluated.
const INTEREST_US: u64 = 100_000;
/// Destroyed objects a late joiner is told about.
const MAX_DESTROYED: usize = 4096;

struct Player {
    session: Session<u64>,
    view: [f32; 3],
}

struct Object {
    entity: Entity,
    stable_id: String,
    name: String,
    class: String,
    lanes: Lanes,
}

pub(super) struct Server {
    host: Host,
    settings: NetSettings,
    players: BTreeMap<u32, Player>,
    ids: HashMap<Entity, u32>,
    objects: BTreeMap<u32, Object>,
    map: InterestMap<u64>,
    destroyed: VecDeque<String>,
    level: Option<String>,
    next_id: u32,
    send_tick: u32,
    next_send_us: u64,
    next_interest_us: u64,
    times: StepTimes,
}

/// The time since `since`, which becomes now.
fn lap(since: &mut Instant) -> Duration {
    let now = Instant::now();
    now - std::mem::replace(since, now)
}

fn position(lanes: &Lanes) -> [f32; 3] {
    [lanes[0] as f32, lanes[1] as f32, lanes[2] as f32]
}

impl Server {
    pub fn new(host: Host, settings: NetSettings) -> Self {
        Self {
            host,
            settings,
            players: BTreeMap::new(),
            ids: HashMap::new(),
            objects: BTreeMap::new(),
            map: InterestMap::new(),
            destroyed: VecDeque::new(),
            level: None,
            next_id: 1,
            send_tick: 0,
            next_send_us: 0,
            next_interest_us: 0,
            times: StepTimes::default(),
        }
    }

    pub fn stats(&self) -> ServerStats {
        ServerStats {
            sends: self.send_tick,
            times: self.times,
            traffic: self.host.traffic(),
        }
    }

    pub fn counts(&self) -> (usize, usize) {
        (self.players.len(), self.objects.len())
    }

    fn tell(&mut self, player: u32, message: &ServerMessage) {
        if !self.host.send(player, &encode(message)) {
            tracing::warn!(player, "Player stopped answering; disconnected");
            self.host.disconnect(player, 0);
            self.players.remove(&player);
        }
    }

    fn tell_all(&mut self, message: &ServerMessage) {
        for player in self.players.keys().copied().collect::<Vec<_>>() {
            self.tell(player, message);
        }
    }

    fn join(&mut self, id: u32, now: u64) {
        if self.players.len() >= self.settings.max_players {
            self.host.send(
                id,
                &encode(&ServerMessage::Refused {
                    reason: "The server is full".to_owned(),
                }),
            );
            self.host.disconnect(id, now);
            return;
        }
        let mut config = session_config(self.settings.position_step);
        config.rate_bytes_per_s = self.settings.bytes_per_s;
        config.burst_bytes = self.settings.burst_bytes;
        config.peer = id;
        config.viewer = Some(Viewer {
            enter_radius: self.settings.radius,
            exit_radius: self.settings.radius + self.settings.margin,
            max_entities: self.settings.max_entities,
            ..Viewer::default()
        });
        let mut session = Session::new(config);
        session.set_tick(self.send_tick);
        for (&net, object) in &self.objects {
            session.set(0, &u64::from(net), &object.lanes);
        }
        self.players.insert(
            id,
            Player {
                session,
                view: [0.0; 3],
            },
        );
        tracing::info!(player = id, "Player joined");
        let welcome = ServerMessage::Welcome {
            protocol: PROTOCOL,
            level: self.level.clone(),
            position_step: self.settings.position_step,
        };
        self.tell(id, &welcome);
        for stable_id in self.destroyed.clone() {
            self.tell(
                id,
                &ServerMessage::Despawn {
                    net: None,
                    stable_id,
                },
            );
        }
        self.next_interest_us = 0;
    }

    fn receive(&mut self, now: u64) {
        let mut events = Vec::new();
        self.host.poll(now, &mut events);
        for event in events {
            match event {
                Event::Connected(id) => self.join(id, now),
                Event::Disconnected(id) => {
                    if self.players.remove(&id).is_some() {
                        tracing::info!(player = id, "Player lost");
                    }
                }
                Event::Message(id, bytes) => match decode::<ClientMessage>(&bytes) {
                    Some(ClientMessage::View { position }) => {
                        if let Some(player) = self.players.get_mut(&id) {
                            if position.iter().all(|v| v.is_finite()) {
                                player.view = position;
                            }
                        }
                    }
                    Some(ClientMessage::Bye) => {
                        self.host.disconnect(id, now);
                        self.players.remove(&id);
                        tracing::info!(player = id, "Player left");
                    }
                    None => tracing::warn!(player = id, "Unreadable message"),
                },
                // A client's state datagrams only acknowledge ours.
                Event::State(id, bytes) => {
                    if let Some(player) = self.players.get_mut(&id) {
                        if let Err(error) =
                            player
                                .session
                                .receive(&bytes, now, |_, _, _, _, _| {}, |_, _, _| {})
                        {
                            tracing::debug!(player = id, ?error, "Bad state datagram");
                        }
                    }
                }
            }
        }
    }

    /// Forget every object without saying it was destroyed.
    fn forget_objects(&mut self) {
        for &net in self.objects.keys() {
            for player in self.players.values_mut() {
                player.session.remove(&u64::from(net));
            }
            self.map.remove(&u64::from(net));
        }
        self.objects.clear();
        self.ids.clear();
        self.destroyed.clear();
    }

    /// Read what moved, appeared and went since the last send.
    fn capture(&mut self, world: &World) {
        let step = self.settings.position_step;
        let schema = session_config(step).groups.remove(0).schema;
        let marked: Vec<Entity> = world
            .query::<&Replicated>()
            .map(|(entity, _)| entity)
            .collect();
        let mut seen = HashSet::with_capacity(marked.len());
        for entity in marked {
            let Some(value) = world
                .get::<Transform>(entity)
                .map(|t| pulsar_scenedb::SharedCell::load(t))
            else {
                continue;
            };
            let lanes = lanes_of(&value);
            let net = match self.ids.get(&entity) {
                Some(&net) => net,
                None => {
                    let Some(stable_id) = world.stable_id_of(entity) else {
                        continue;
                    };
                    let net = self.next_id;
                    self.next_id += 1;
                    self.ids.insert(entity, net);
                    self.objects.insert(
                        net,
                        Object {
                            entity,
                            stable_id: stable_id.to_owned(),
                            name: world
                                .get::<pulsar_scene_model::Name>(entity)
                                .map_or_else(String::new, |n| n.0.clone()),
                            class: pulsar_class::world::class_instance_of(world, entity)
                                .map_or_else(String::new, |c| c.class_name),
                            // Never equal, so the first pass sends it.
                            lanes: [f64::NAN; 9],
                        },
                    );
                    net
                }
            };
            seen.insert(net);
            let Some(object) = self.objects.get_mut(&net) else {
                continue;
            };
            let changed = (0..9).any(|i| {
                object.lanes[i].is_nan()
                    || schema.quantise(i, lanes[i]) != schema.quantise(i, object.lanes[i])
            });
            if changed {
                object.lanes = lanes;
                let key = u64::from(net);
                self.map.set_pos(&key, position(&lanes));
                for player in self.players.values_mut() {
                    player.session.set(0, &key, &lanes);
                }
            }
        }
        let gone: Vec<u32> = self
            .objects
            .keys()
            .copied()
            .filter(|net| !seen.contains(net))
            .collect();
        for net in gone {
            let Some(object) = self.objects.remove(&net) else {
                continue;
            };
            self.ids.remove(&object.entity);
            let key = u64::from(net);
            self.map.remove(&key);
            for player in self.players.values_mut() {
                player.session.remove(&key);
            }
            if world.is_alive(object.entity) {
                self.tell_all(&ServerMessage::Hide { net });
            } else {
                if self.destroyed.len() == MAX_DESTROYED {
                    self.destroyed.pop_front();
                }
                self.destroyed.push_back(object.stable_id.clone());
                self.tell_all(&ServerMessage::Despawn {
                    net: Some(net),
                    stable_id: object.stable_id,
                });
            }
        }
    }

    /// Spawn and hide objects as they enter and leave each player's interest.
    fn update_interest(&mut self) {
        let mut messages = Vec::new();
        for (&id, player) in &mut self.players {
            player.session.set_viewer_pos(player.view);
            for change in player.session.update_interest(&self.map) {
                let Ok(net) = u32::try_from(change.key) else {
                    continue;
                };
                let Some(object) = self.objects.get(&net) else {
                    continue;
                };
                let message = if change.entered {
                    ServerMessage::Spawn {
                        net,
                        tick: self.send_tick,
                        stable_id: object.stable_id.clone(),
                        name: object.name.clone(),
                        class: object.class.clone(),
                        lanes: object.lanes,
                    }
                } else {
                    ServerMessage::Hide { net }
                };
                messages.push((id, message));
            }
        }
        for (id, message) in messages {
            self.tell(id, &message);
        }
    }

    /// Send every player what changed for them.
    fn send_states(&mut self, now: u64) {
        let mut datagram = Vec::new();
        for (&id, player) in &mut self.players {
            if player.session.build(now, &mut datagram) {
                self.host.send_state(id, &datagram, now);
            }
        }
    }

    /// Start over when the game changed level.
    fn follow_level(&mut self, game: &TickLoop) {
        let level = game.current_level().map(str::to_owned);
        if level == self.level {
            return;
        }
        self.forget_objects();
        if let Some(level) = &level {
            self.tell_all(&ServerMessage::Level {
                level: level.clone(),
            });
        }
        self.level = level;
    }

    pub fn tick(&mut self, game: &mut TickLoop, now: u64, loading: bool) {
        let mut times = StepTimes::default();
        let mut since = Instant::now();
        self.receive(now);
        times.receive = lap(&mut since);
        if !loading {
            self.follow_level(game);
            if now >= self.next_send_us {
                self.next_send_us = now.max(self.next_send_us + self.settings.send_interval_us);
                self.send_tick += 1;
                for player in self.players.values_mut() {
                    player.session.set_tick(self.send_tick);
                }
                self.capture(&game.scene_store.read_traced().world);
                times.capture = lap(&mut since);
                if now >= self.next_interest_us {
                    self.next_interest_us = now + INTEREST_US;
                    self.update_interest();
                }
                times.interest = lap(&mut since);
                self.send_states(now);
                times.state = lap(&mut since);
            }
        }
        self.host.flush(now);
        times.reliable = lap(&mut since);
        self.times = times;
    }

    pub fn close(&mut self, now: u64) {
        self.tell_all(&ServerMessage::Bye);
        self.host.flush(now);
    }
}
