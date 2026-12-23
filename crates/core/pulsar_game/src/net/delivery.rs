//! The server's network thread: it owns the connections, and tells every
//! player what the game published. It never holds up the game: a tick that is
//! published while the last one is still being sent is sent next, and one that
//! was overtaken is left out.

use crate::clock::Instant;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use pulsar_net::game::{Event, Host, Outlet, Socket};
use pulsar_net::reliable::MAX_MESSAGE;
use pulsar_state_sync::cells::{Budget, Change, Fanout, Parcel, Value, Viewer};
use rayon::prelude::*;

use super::protocol::{decode, encode, ClientMessage, Report, ServerMessage, PROTOCOL};
use super::{NetSettings, ServerStats, StepTimes};

/// How long the thread waits for the game before it looks at the socket.
const POLL: Duration = Duration::from_millis(1);
/// Reliable messages go out with every send, and this often when there is none.
const FLUSH_US: u64 = 20_000;
/// Destroyed objects of the level a late joiner is told about.
const MAX_DESTROYED: usize = 4096;
/// Objects and segments one message says left: it has to fit
/// [`MAX_MESSAGE`], and a player who jumps away leaves thousands behind.
pub(super) const MAX_LEFT: usize = 4096;
/// Bytes the transport adds to a state datagram: IP and UDP headers, the
/// session, its counter and the seal.
const OVERHEAD: usize = 28 + pulsar_net::udp::MAX_DATAGRAM - pulsar_net::game::MAX_STATE;

/// What the game tells the network thread, in order.
pub(super) enum Order {
    /// The objects as of a tick are in the arena.
    Publish(Publication),
    /// The game is on another level, or on none.
    Level { tick: u32, level: Option<String> },
    /// An object of the level was destroyed.
    Destroyed { stable_id: String },
}

pub(super) struct Publication {
    pub tick: u32,
    pub changes: Vec<Change>,
    /// New objects.
    pub made: Vec<Made>,
    /// What objects say of themselves that they did not say before.
    pub values: Vec<Value>,
    pub gone: Vec<u32>,
}

pub(super) struct Made {
    pub net: u32,
    /// Its encoded [`ServerMessage::Spawn`].
    pub spawn: Vec<u8>,
    /// Every player has it, wherever they are.
    pub everywhere: bool,
}

/// What the game can see of the network thread.
#[derive(Default)]
pub(super) struct Shown {
    pub players: usize,
    pub stats: ServerStats,
}

struct Player {
    viewer: Viewer,
    /// Whether it said where it looks from; nothing is in range before.
    looks: bool,
    /// It stopped acknowledging.
    lost: bool,
}

pub(super) struct Delivery {
    host: Host,
    settings: NetSettings,
    orders: Receiver<Order>,
    shown: Arc<Mutex<Shown>>,
    started: Instant,
    world: Fanout,
    players: BTreeMap<u32, Player>,
    /// How each object is introduced to a player.
    spawns: HashMap<u32, Vec<u8>>,
    /// The same for those every player has.
    everywhere: BTreeMap<u32, Vec<u8>>,
    destroyed: VecDeque<String>,
    level: Option<String>,
    /// Published and not sent yet, and what changed since the last send.
    due: Option<u32>,
    changes: Vec<Change>,
    values: Vec<Value>,
    gone: Vec<u32>,
    tick: u32,
    flushed_us: u64,
    times: StepTimes,
}

/// The time since `since`, which becomes now.
pub(super) fn lap(since: &mut Instant) -> Duration {
    let now = Instant::now();
    now - std::mem::replace(since, now)
}

impl Delivery {
    pub fn new(
        host: Host,
        settings: NetSettings,
        world: Fanout,
        orders: Receiver<Order>,
        shown: Arc<Mutex<Shown>>,
        started: Instant,
    ) -> Self {
        Self {
            host,
            settings,
            orders,
            shown,
            started,
            world,
            players: BTreeMap::new(),
            spawns: HashMap::new(),
            everywhere: BTreeMap::new(),
            destroyed: VecDeque::new(),
            level: None,
            due: None,
            changes: Vec::new(),
            values: Vec::new(),
            gone: Vec::new(),
            tick: 0,
            flushed_us: 0,
            times: StepTimes::default(),
        }
    }

    fn now(&self) -> u64 {
        self.started.elapsed().as_micros() as u64
    }

    /// Serve the players until the game lets go of its end.
    pub fn run(mut self, beat: impl Fn()) {
        while self.take_orders() {
            beat();
            let mut since = Instant::now();
            self.receive();
            self.times.receive += lap(&mut since);
            let sent = self.due.take().map(|tick| self.deliver(tick));
            if self.now() >= self.flushed_us + FLUSH_US {
                let mut since = Instant::now();
                self.flushed_us = self.now();
                self.host.flush(self.flushed_us);
                self.times.reliable += lap(&mut since);
            }
            self.show(sent.is_some());
        }
        self.tell_all(&ServerMessage::Bye);
        self.host.flush(self.now());
    }

    /// `false` when there is no game any more.
    fn take_orders(&mut self) -> bool {
        match self.orders.recv_timeout(POLL) {
            Ok(order) => self.obey(order),
            Err(RecvTimeoutError::Timeout) => return true,
            Err(RecvTimeoutError::Disconnected) => return false,
        }
        loop {
            match self.orders.try_recv() {
                Ok(order) => self.obey(order),
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => return false,
            }
        }
    }

    fn obey(&mut self, order: Order) {
        match order {
            Order::Publish(publication) => self.publish(publication),
            Order::Level { tick, level } => {
                // What is due is about the level that ended.
                self.due = None;
                self.level = level.clone();
                self.destroyed.clear();
                self.spawns.clear();
                self.everywhere.clear();
                self.values.clear();
                self.gone.clear();
                self.world.clear_values();
                for player in self.players.values_mut() {
                    player.viewer.reset();
                }
                self.tell_all(&ServerMessage::Level { tick, level });
            }
            Order::Destroyed { stable_id } => {
                if self.destroyed.len() == MAX_DESTROYED {
                    self.destroyed.pop_front();
                }
                self.destroyed.push_back(stable_id.clone());
                self.tell_all(&ServerMessage::Destroyed { stable_id });
            }
        }
    }

    fn publish(&mut self, publication: Publication) {
        self.due = Some(publication.tick);
        self.tick = publication.tick;
        self.changes.extend(publication.changes);
        self.values.extend(publication.values);
        for net in &publication.gone {
            self.spawns.remove(net);
        }
        let mut ended = publication.gone.clone();
        ended.retain(|net| self.everywhere.remove(net).is_some());
        for objects in ended.chunks(MAX_LEFT) {
            self.tell_all(&ServerMessage::Gone {
                tick: publication.tick,
                objects: objects.to_vec(),
            });
        }
        self.gone.extend(publication.gone);
        let (everywhere, near): (Vec<Made>, Vec<Made>) =
            publication.made.into_iter().partition(|m| m.everywhere);
        self.spawns
            .extend(near.into_iter().map(|m| (m.net, m.spawn)));
        for made in everywhere {
            for player in self.players.keys().copied().collect::<Vec<_>>() {
                self.tell(player, &made.spawn);
            }
            self.everywhere.insert(made.net, made.spawn);
        }
    }

    fn show(&mut self, sent: bool) {
        let mut shown = self.shown.lock();
        shown.players = self.players.len();
        shown.stats.traffic = self.host.traffic();
        if sent {
            shown.stats.sends += 1;
            shown.stats.times = std::mem::take(&mut self.times);
        }
    }

    fn tell(&mut self, player: u32, bytes: &[u8]) {
        if !self.host.send(player, bytes) {
            tracing::warn!(player, "Player stopped answering; disconnected");
            self.host.disconnect(player, 0);
            self.forget(player);
        }
    }

    /// `false` when there was no such player.
    fn forget(&mut self, player: u32) -> bool {
        self.world.forget_player(player);
        self.players.remove(&player).is_some()
    }

    fn tell_all(&mut self, message: &ServerMessage) {
        let bytes = encode(message);
        for player in self.players.keys().copied().collect::<Vec<_>>() {
            self.tell(player, &bytes);
        }
    }

    fn join(&mut self, id: u32) {
        if self.players.len() >= self.settings.max_players {
            let reason = "The server is full".to_owned();
            self.host
                .send(id, &encode(&ServerMessage::Refused { reason }));
            self.host.disconnect(id, self.now());
            return;
        }
        self.players.insert(
            id,
            Player {
                viewer: Viewer::new([0.0; 3], id),
                looks: false,
                lost: false,
            },
        );
        tracing::info!(player = id, "Player joined");
        let mut messages = vec![encode(&ServerMessage::Welcome {
            protocol: PROTOCOL,
            level: self.level.clone(),
            position_step: self.settings.position_step,
            cell_size: self.settings.cell_size,
            send_hz: 1e6 / self.settings.send_interval_us as f64,
        })];
        messages.extend(self.destroyed.iter().map(|stable_id| {
            encode(&ServerMessage::Destroyed {
                stable_id: stable_id.clone(),
            })
        }));
        messages.extend(self.everywhere.values().cloned());
        for bytes in together(messages.iter().map(Vec::as_slice)) {
            self.tell(id, &bytes);
        }
    }

    fn receive(&mut self) {
        let mut events = Vec::new();
        self.host.poll(self.now(), &mut events);
        for event in events {
            match event {
                Event::Connected(id) => self.join(id),
                Event::Disconnected(id) => {
                    if self.forget(id) {
                        tracing::info!(player = id, "Player lost");
                    }
                }
                Event::Message(id, bytes) => match decode(&bytes).next().flatten() {
                    Some(ClientMessage::Bye) => {
                        self.host.disconnect(id, self.now());
                        self.forget(id);
                        tracing::info!(player = id, "Player left");
                    }
                    None => tracing::warn!(player = id, "Unreadable message"),
                },
                Event::State(id, bytes) => {
                    let (Some(player), Some(report)) =
                        (self.players.get_mut(&id), Report::from_bytes(&bytes))
                    else {
                        continue;
                    };
                    player.viewer.acknowledge(report.ack, self.tick);
                    player.viewer.look_from(report.view);
                    player.looks = true;
                }
            }
        }
    }

    /// Send every player what is new for it as of `tick`.
    fn deliver(&mut self, tick: u32) {
        let mut since = Instant::now();
        let (changes, values) = (self.changes.drain(..), self.values.drain(..));
        self.world.begin(tick, changes, values, self.gone.drain(..));
        let world = &self.world;
        let mut looking: Vec<&mut Player> = self.players.values_mut().filter(|p| p.looks).collect();
        looking
            .par_iter_mut()
            .for_each(|player| player.viewer.select(world));
        self.times.interest += lap(&mut since);
        self.introduce(tick);
        self.times.reliable += lap(&mut since);
        self.world.encode();
        self.times.encode += lap(&mut since);
        self.send();
        self.times.state += lap(&mut since);
    }

    /// Tell the players about the objects that came into and went out of
    /// their range.
    fn introduce(&mut self, tick: u32) {
        let mut messages = Vec::new();
        for (&id, player) in &self.players {
            let viewer = &player.viewer;
            let spawns = viewer.entered().iter().filter_map(|n| self.spawns.get(n));
            messages.extend(together(spawns.map(Vec::as_slice)).map(|bytes| (id, bytes)));
            let most = viewer.left().len().max(viewer.dropped().len());
            for from in (0..most).step_by(MAX_LEFT) {
                let part = |all: &[u32]| all.iter().skip(from).take(MAX_LEFT).copied().collect();
                let left = ServerMessage::Left {
                    tick,
                    objects: part(viewer.left()),
                    segments: part(viewer.dropped()),
                };
                messages.push((id, encode(&left)));
            }
        }
        for (id, bytes) in messages {
            self.tell(id, &bytes);
        }
    }

    /// Seal and send everyone's datagrams, on every core.
    fn send(&mut self) {
        let now = self.now();
        self.flushed_us = now;
        let budget = Budget {
            bytes_per_s: self.settings.bytes_per_s,
            burst: self.settings.burst_bytes,
            datagram: pulsar_net::game::MAX_STATE,
            overhead: OVERHEAD,
        };
        let world = &self.world;
        let (outlets, sockets) = self.host.split(rayon::current_num_threads());
        let mut outlets: HashMap<u32, Outlet<'_>> =
            outlets.into_iter().map(|o| (o.peer(), o)).collect();
        let mut pairs: Vec<(Outlet<'_>, &mut Player)> = self
            .players
            .iter_mut()
            .filter_map(|(id, player)| Some((outlets.remove(id)?, player)))
            .collect();
        let share = pairs.len().div_ceil(sockets.len()).max(1);
        let send = |(pairs, socket): (&mut [(Outlet<'_>, &mut Player)], &mut Socket)| {
            for (outlet, player) in pairs {
                outlet.flush(socket, now);
                if player.looks {
                    let lost = &mut player.lost;
                    player
                        .viewer
                        .pack(world, &budget, now, |parcel| match parcel {
                            Parcel::Datagram(bytes) => outlet.send_state(socket, bytes, now),
                            Parcel::Values {
                                tick,
                                lasting,
                                bytes,
                            } => {
                                let bytes = bytes.to_vec();
                                let values = ServerMessage::Values {
                                    tick,
                                    lasting,
                                    bytes,
                                };
                                *lost |= !outlet.send(&encode(&values));
                            }
                        });
                }
            }
        };
        pairs
            .par_chunks_mut(share)
            .zip(sockets.par_iter_mut())
            .for_each(send);
        let lost = self.players.iter().filter(|(_, player)| player.lost);
        for id in lost.map(|(id, _)| *id).collect::<Vec<_>>() {
            tracing::warn!(player = id, "Player stopped answering; disconnected");
            self.host.disconnect(id, now);
            self.forget(id);
        }
    }
}

/// Join encoded messages into as few as the transport takes.
fn together<'a>(messages: impl Iterator<Item = &'a [u8]>) -> impl Iterator<Item = Vec<u8>> {
    let mut joined: Vec<Vec<u8>> = Vec::new();
    for message in messages {
        match joined.last_mut() {
            Some(last) if last.len() + message.len() <= MAX_MESSAGE => {
                last.extend_from_slice(message);
            }
            _ => joined.push(message.to_vec()),
        }
    }
    joined.into_iter()
}
