//! The server's network thread: it owns the connections, and tells every
//! player what the game published. It never holds up the game: a tick that is
//! published while the last one is still being sent is sent next, and one that
//! was overtaken is left out.

use crate::clock::Instant;
use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use engine_backend::scene::level_streaming::layers::LayerState;
use parking_lot::Mutex;
use pulsar_net::game::{Channel, Event, Host, Outlet, Socket};
use pulsar_net::reliable::MAX_MESSAGE;
use pulsar_scene_model::frames::{FrameKey, LEVEL_FRAME};
use pulsar_scene_model::helm::MAX_ASK;
use pulsar_scenedb::cells::{Anchor, Budget, EncodePart, Fanout, Frame, Parcel, Value, Viewer};
use rayon::prelude::*;

use crate::logs::{Name, Piece, Said};

use super::allowance::Allowance;
use super::complaints::Complaints;
use super::ended::Ended;
use super::failure;
use super::frames::in_world;
use super::orders::{Heard, Made, Order, Passed, Publication, Speech};
use super::protocol::{
    decode, encode, read_asks, Answered, Call, ClientMessage, Loose, Report, ServerMessage,
    Steered, Stood, Voice, MAX_ANSWERED, MAX_CALL, MAX_STEERED, PROTOCOL,
};
use super::refused::RefusedPlayers;
use super::states::{Listener, Row};
use super::status::ServerStatus;
use super::voices::{Voices, MAX_VOICE};
use super::{id_of, layout, number_of, NetSettings, PlayerLoad, ServerStats, StepTimes};

/// How long the thread waits for the game before it looks at the socket.
const POLL: Duration = Duration::from_millis(1);
/// Reliable messages go out with every send, and this often when there is none.
const FLUSH_US: u64 = 20_000;
/// Objects and segments one message says left: it has to fit
/// [`MAX_MESSAGE`], and a player who jumps away leaves thousands behind.
pub(super) const MAX_LEFT: usize = 4096;
/// Bytes of logs on their way to a player at once.
const MAX_LOGS_QUEUED: usize = 512 * 1024;
/// The same with states. Less, for what waits here can still be overtaken by
/// what is newer.
const MAX_STATES_QUEUED: usize = 128 * 1024;
/// Calls a player may make each second; as many may come at once.
const CALLS_PER_S: f64 = 60.0;
/// The same for datagrams with what they ask of their character. They send
/// one for each step at most, 60 a second.
const ASKS_PER_S: f64 = 120.0;
/// The same for what they ask of their other objects. They send all of it
/// [`STEERS_PER_S`](super::client::STEERS_PER_S) times a second, in as many
/// datagrams as it takes.
const STEERS_PER_S: f64 = 240.0;
/// How long a player may take to say who it is. It is the first thing it says, so
/// this is for the slowest connection.
const IDENTIFY_US: u64 = 10_000_000;
/// How often the list of refused players is read again.
const FOLLOW_REFUSED_US: u64 = 2_000_000;
/// What the state of a region needs in one datagram ([`Budget::datagram`]). Where
/// less goes in one piece, it goes in two.
const LEAST_DATAGRAM: usize = 1150;

/// What the game can see of the network thread.
#[derive(Default)]
pub(super) struct Shown {
    pub players: usize,
    /// Their numbers, as the game has them, and who they are once they proved
    /// it.
    pub who: Vec<(u32, Option<String>)>,
    pub stats: ServerStats,
    /// One for each player, as of the latest send.
    pub loads: Vec<PlayerLoad>,
}

struct Player {
    /// Who it is, once it proved that.
    identity: Option<String>,
    joined_us: u64,
    /// Where it is, if it is not on this machine ([`Host::customer`]).
    customer: Option<IpAddr>,
    viewer: Viewer,
    /// Where that looks from.
    at: [f64; 3],
    /// Whether it said where it looks from; nothing is in range before.
    looks: bool,
    /// Where that is, as it said it: what it is relative to goes on.
    from: (FrameKey, [f64; 3]),
    /// The game says where it looks from, not the player.
    placed: bool,
    /// It stopped acknowledging.
    lost: bool,
    calls: Allowance,
    asks: Allowance,
    steers: Allowance,
    /// How many of [`Delivery::logs`] it was sent.
    logs: usize,
    /// How far it got in [`Delivery::states`].
    states: Listener,
}

impl Player {
    /// It looks from `at`, in the world.
    fn look_from(&mut self, at: [f64; 3]) {
        self.viewer.look_from(at);
        self.at = at;
    }

    /// Whether it is told of what is around where it says it looks from: it said
    /// who it is, has no character, and the project lets it (`free_view`).
    fn roams(&self, free_view: bool) -> bool {
        free_view && !self.placed && self.identity.is_some()
    }
}

pub(super) struct Delivery {
    host: Host,
    /// What browsers are shown, if they may join.
    #[cfg(not(target_arch = "wasm32"))]
    certificate: Option<super::browsers::Shown>,
    settings: NetSettings,
    orders: Receiver<Order>,
    heard: Sender<Heard>,
    shown: Arc<Mutex<Shown>>,
    started: Instant,
    world: Fanout,
    /// Where things are that objects are relative to.
    anchors: HashMap<FrameKey, Anchor>,
    /// The fingerprint of how it writes the state of an object.
    layout: u64,
    players: BTreeMap<u32, Player>,
    voices: Voices,
    complaints: Complaints,
    /// How each object is introduced to a player.
    spawns: HashMap<u32, Vec<u8>>,
    /// The same for those every player has.
    everywhere: BTreeMap<u32, Vec<u8>>,
    /// All that was said of components' logs in this level, for those who
    /// come late: of which log, by its number, and the message.
    logs: Vec<(usize, Vec<u8>)>,
    log_numbers: HashMap<Name, usize>,
    /// What plugins simulate, as it is now.
    states: Row,
    destroyed: Ended,
    /// The layers of the level that play set.
    layers: BTreeMap<String, LayerState>,
    level: Option<String>,
    /// Told with `level`, for a player to compare theirs.
    hash: Option<u64>,
    /// The tick at which it began.
    since: u32,
    /// Published and not sent yet, and what changed since the last send.
    due: Option<u32>,
    frames: Vec<Frame>,
    values: Vec<Value>,
    gone: Vec<u32>,
    mail: Vec<(u32, ServerMessage)>,
    calls: Vec<Passed>,
    stood: Vec<(u32, Stood)>,
    /// The same of what they steer.
    answers: Vec<(u32, Answered)>,
    tick: u32,
    flushed_us: u64,
    times: StepTimes,
    /// Set for a gateway: what the servers add to the number of a player here.
    numbers: Option<u32>,
    /// Who is not let in, and when that was last looked at.
    refused: Arc<RefusedPlayers>,
    refused_us: u64,
    /// What it says to who asks.
    about: Option<ServerStatus>,
    /// Somebody came, left or said who they are since [`Shown::who`].
    is_who_new: bool,
    /// Players not let in.
    turned_away: u64,
}

/// The time since `since`, which becomes now.
pub(super) fn lap(since: &mut Instant) -> Duration {
    let now = Instant::now();
    now - std::mem::replace(since, now)
}

/// Where that is in the world; `None`: it is relative to nothing known.
fn from_world(
    anchors: &HashMap<FrameKey, Anchor>,
    (frame, at): (FrameKey, [f64; 3]),
) -> Option<[f64; 3]> {
    if frame == LEVEL_FRAME {
        return Some(at);
    }
    Some(in_world(anchors.get(&frame)?, at))
}

impl Delivery {
    pub fn new(
        host: Host,
        settings: NetSettings,
        world: Fanout,
        (orders, heard): (Receiver<Order>, Sender<Heard>),
        shown: Arc<Mutex<Shown>>,
        started: Instant,
    ) -> Self {
        Self {
            host,
            #[cfg(not(target_arch = "wasm32"))]
            certificate: None,
            settings,
            orders,
            heard,
            shown,
            started,
            world,
            anchors: HashMap::new(),
            layout: layout(settings.position_step, settings.cell_size).fingerprint(),
            players: BTreeMap::new(),
            voices: Voices::default(),
            complaints: Complaints::default(),
            spawns: HashMap::new(),
            everywhere: BTreeMap::new(),
            logs: Vec::new(),
            log_numbers: HashMap::new(),
            states: Row::default(),
            destroyed: Ended::default(),
            layers: BTreeMap::new(),
            level: None,
            hash: None,
            since: 0,
            due: None,
            frames: Vec::new(),
            values: Vec::new(),
            gone: Vec::new(),
            mail: Vec::new(),
            calls: Vec::new(),
            stood: Vec::new(),
            answers: Vec::new(),
            tick: 0,
            flushed_us: 0,
            times: StepTimes::default(),
            numbers: None,
            refused: Arc::default(),
            refused_us: 0,
            about: None,
            is_who_new: false,
            turned_away: 0,
        }
    }

    /// Say `about` to who asks, with the number of players as it is.
    pub fn telling(mut self, mut about: ServerStatus) -> Self {
        about.players = 0;
        self.host.set_status(&about.bytes());
        self.about = Some(about);
        self
    }

    /// Let nobody of `refused` in.
    pub fn refusing(mut self, refused: Arc<RefusedPlayers>) -> Self {
        self.refused = refused;
        self
    }

    /// Serve the players of a world in zones, whose servers add `base` to
    /// their numbers.
    pub fn as_gateway(mut self, base: u32) -> Self {
        self.numbers = Some(base);
        self
    }

    fn now(&self) -> u64 {
        pulsar_net::clock::micros_since(self.started)
    }

    /// Serve the players until the game lets go of its end.
    pub fn run(mut self, beat: impl Fn()) {
        while self.take_orders() {
            beat();
            let mut since = Instant::now();
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(shown) = &mut self.certificate {
                shown.renew(
                    &mut self.host,
                    pulsar_net::clock::micros_since(self.started),
                );
            }
            self.receive();
            self.times.receive += lap(&mut since);
            let sent = self.due.take().map(|tick| self.deliver(tick));
            if self.now() >= self.flushed_us + FLUSH_US {
                let mut since = Instant::now();
                self.flushed_us = self.now();
                self.let_go_of_strangers();
                self.let_go_of_refused();
                self.tell_logs();
                self.tell_states();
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
            Order::Publish(publication) => self.publish(*publication),
            Order::Level {
                tick, level, hash, ..
            } => {
                // What is due is about the level that ended.
                self.due = None;
                self.level = level.clone();
                self.hash = hash;
                self.since = tick;
                self.mail.clear();
                self.calls.clear();
                self.stood.clear();
                self.answers.clear();
                self.destroyed.clear();
                self.layers.clear();
                self.spawns.clear();
                self.everywhere.clear();
                self.logs.clear();
                self.log_numbers.clear();
                self.states.clear();
                self.values.clear();
                self.gone.clear();
                self.world.clear_values();
                self.voices.clear();
                self.voices.listen(0, None);
                for player in self.players.values_mut() {
                    player.viewer.reset();
                    (player.logs, player.states) = (0, Listener::default());
                    player.placed = false;
                }
                self.tell_all(&ServerMessage::Level { tick, level, hash });
            }
            // For a server of a world in zones.
            Order::Near(..) | Order::Servers(_) => {}
            #[cfg(not(target_arch = "wasm32"))]
            Order::Browsers(certificate) => {
                let (now, (shown, identity)) = (self.now(), *certificate);
                shown.show(&identity, &mut self.host, now);
                self.certificate = Some(shown);
            }
            Order::Remove {
                player,
                reason,
                for_good,
            } => {
                let id = player.checked_sub(self.numbers.unwrap_or(0));
                self.remove(id.unwrap_or(0), &reason, for_good);
            }
            Order::Say(packets) => {
                for packet in packets {
                    self.spread(0, packet);
                }
            }
            Order::Speech(speech) => {
                for speech in speech {
                    self.pass_voice(speech.player, &speech);
                }
            }
            Order::Destroyed { stable_id } => {
                self.destroyed.insert(stable_id.clone());
                self.tell_all(&ServerMessage::Destroyed { stable_id });
            }
            Order::Layer {
                layer,
                to,
                is_unloaded,
                objects,
            } => {
                let state = to.state;
                let before = self.layers.insert(layer.clone(), state);
                self.destroyed.take_back(objects.back);
                if is_unloaded || before != Some(state) {
                    self.tell_all(&ServerMessage::Layer {
                        layer,
                        state,
                        unloaded: is_unloaded,
                    });
                }
                // Their own level brought these back with the layer.
                for stable_id in objects.elsewhere {
                    self.tell_all(&ServerMessage::Destroyed { stable_id });
                }
            }
        }
    }

    fn publish(&mut self, publication: Publication) {
        let Publication {
            tick,
            frame,
            frames,
            news,
            ..
        } = publication;
        for (key, anchor) in frames.moved {
            self.world.set_anchor(key, anchor);
            match anchor {
                Some(anchor) => self.anchors.insert(key, anchor),
                None => self.anchors.remove(&key),
            };
        }
        self.due = Some(tick);
        self.tick = tick;
        self.frames.extend(frame);
        self.values.extend(news.values.into_iter().map(Value::from));
        for net in &news.gone {
            self.spawns.remove(net);
        }
        let mut ended = news.gone.clone();
        ended.retain(|net| self.everywhere.remove(net).is_some());
        ended.extend(&frames.ended);
        self.gone.extend(frames.ended);
        for objects in ended.chunks(MAX_LEFT) {
            self.tell_all(&ServerMessage::Gone {
                tick,
                objects: objects.to_vec(),
            });
        }
        self.gone.extend(news.gone);
        self.mail.extend(news.mail);
        self.calls.extend(news.calls);
        self.keep_logs(news.logs);
        if news.states.anew {
            self.states.clear();
            self.players
                .values_mut()
                .for_each(|player| player.states = Listener::default());
        }
        let since = self.since;
        for (piece, near) in news.states.pieces {
            let message = encode(&ServerMessage::State {
                since,
                piece: piece.clone(),
            });
            self.states.say(&piece, near, message);
        }
        // A newer one is all they need.
        self.stood = news.stood;
        self.answers = news.answers;
        for player in self.players.values_mut() {
            player.placed = false;
        }
        let mut here = None;
        for (id, spot) in news.views {
            let from = (FrameKey(spot.on), spot.at);
            let Some(place) = from_world(&self.anchors, from) else {
                continue;
            };
            if id == 0 {
                here = Some(place);
            } else if let Some(player) = self.players.get_mut(&id) {
                player.look_from(place);
                player.placed = true;
                player.looks = true;
                self.voices.listen(id, Some(place));
            }
        }
        self.voices.listen(0, here);
        let free_view = self.settings.free_view;
        let players = self.players.iter_mut();
        for (id, player) in players.filter(|(_, player)| player.looks && player.roams(free_view)) {
            if let Some(view) = from_world(&self.anchors, player.from) {
                player.look_from(view);
                self.voices.listen(*id, Some(view));
            }
        }
        let now = self.now();
        for (player, speaks) in news.speaks {
            if player == 0 || self.players.contains_key(&player) {
                self.voices.set(player, speaks, now);
            }
        }
        for Made {
            net,
            spawn,
            everywhere,
        } in news.made
        {
            let spawn = encode(&spawn);
            if !everywhere {
                self.spawns.insert(net, spawn);
                continue;
            }
            #[expect(
                clippy::needless_collect,
                reason = "telling a player needs all of `self`"
            )]
            for player in self.players.keys().copied().collect::<Vec<_>>() {
                self.tell(player, &spawn);
            }
            self.everywhere.insert(net, spawn);
        }
    }

    fn show(&mut self, sent: bool) {
        let mut shown = self.shown.lock();
        shown.players = self.players.len();
        let players = u32::try_from(self.players.len()).unwrap_or(u32::MAX);
        if let Some(about) = self.about.as_mut().filter(|a| a.players != players) {
            about.players = players;
            self.host.set_status(&about.bytes());
        }
        if std::mem::take(&mut self.is_who_new) {
            let first = self.numbers.unwrap_or(0);
            let who = self.players.iter();
            shown.who = who
                .map(|(id, player)| (first + id, player.identity.clone()))
                .collect();
        }
        shown.stats.traffic = self.host.traffic();
        shown.stats.turned_away = self.turned_away;
        if sent {
            shown.stats.sends += 1;
            shown.stats.busy += self.times.network();
            shown.stats.times = std::mem::take(&mut self.times);
            let first = self.numbers.unwrap_or(0);
            let host = &self.host;
            shown.loads.clear();
            shown
                .loads
                .extend(self.players.keys().map(|&id| PlayerLoad {
                    player: first + id,
                    queued_bytes: host.queued(id, Channel::Main) + host.queued(id, Channel::Bulk),
                    sent_bytes: host.sent_bytes(id),
                }));
        }
    }

    fn tell(&mut self, player: u32, bytes: &[u8]) {
        if !self.host.send(player, Channel::Main, bytes) {
            tracing::warn!(player, "Player stopped answering; disconnected");
            self.host.disconnect(player, 0);
            self.forget(player);
        }
    }

    fn say(&self, heard: Heard) {
        // The game stops listening only when it ends.
        let _ = self.heard.send(heard);
    }

    /// `false` when there was no such player.
    fn forget(&mut self, player: u32) -> bool {
        self.world.forget_player(player);
        self.voices.forget(player);
        self.complaints.forget(player);
        let known = self.players.remove(&player).is_some();
        self.is_who_new |= known;
        if known {
            self.say(Heard::Left { player });
        }
        known
    }

    fn tell_all(&mut self, message: &ServerMessage) {
        let bytes = encode(message);
        #[expect(
            clippy::needless_collect,
            reason = "telling a player needs all of `self`"
        )]
        for player in self.players.keys().copied().collect::<Vec<_>>() {
            self.tell(player, &bytes);
        }
    }

    /// Not let a player in.
    fn turn_away(&mut self, id: u32, reason: &str) {
        self.turned_away += 1;
        self.send_away(id, reason);
    }

    fn send_away(&mut self, id: u32, reason: &str) {
        let reason = reason.to_owned();
        let refused = encode(&ServerMessage::Refused { reason });
        self.host.send(id, Channel::Main, &refused);
        self.host.disconnect(id, self.now());
        self.forget(id);
    }

    /// Keep no place for those who do not say who they are.
    fn let_go_of_strangers(&mut self) {
        let now = self.now();
        let strangers = self.players.iter().filter(|(_, player)| {
            player.identity.is_none() && now >= player.joined_us + IDENTIFY_US
        });
        #[expect(
            clippy::needless_collect,
            reason = "turning a player away changes the players"
        )]
        for id in strangers.map(|(id, _)| *id).collect::<Vec<_>>() {
            self.turn_away(id, failure::NOT_INTRODUCED);
        }
    }

    /// Turn away who was refused since they came, also by another server or by
    /// hand.
    fn let_go_of_refused(&mut self) {
        let now = self.now();
        if now < self.refused_us + FOLLOW_REFUSED_US {
            return;
        }
        self.refused_us = now;
        self.refused.follow();
        let refused = |player: &Player| self.refused.reason(player.identity.as_ref()?);
        let players = self.players.iter();
        let refused = players.filter_map(|(id, player)| Some((*id, refused(player)?)));
        #[expect(
            clippy::needless_collect,
            reason = "turning a player away changes the players"
        )]
        for (id, reason) in refused.collect::<Vec<_>>() {
            self.turn_away(id, &reason);
        }
    }

    /// The game, or whoever runs it, has the player `id` leave.
    fn remove(&mut self, id: u32, reason: &str, for_good: bool) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let identity = player.identity.clone();
        let mut reason = reason.trim().to_owned();
        if let (true, Some(identity)) = (for_good, &identity) {
            if let Err(error) = self.refused.refuse(identity, &reason) {
                tracing::error!("{error}. The player is refused only while this server runs.");
            }
            reason = self.refused.reason(identity).unwrap_or(reason);
        }
        if reason.is_empty() {
            reason = "You were removed from the game".to_owned();
        }
        tracing::info!(player = id, identity, reason, for_good, "Player removed");
        self.send_away(id, &reason);
    }

    fn turn_away_for_version(&mut self, id: u32) {
        self.turn_away(id, failure::OTHER_VERSION);
    }

    /// The player says who it is.
    fn meet(&mut self, id: u32, protocol: u32, proof: &[u8]) {
        if protocol != PROTOCOL {
            self.turn_away_for_version(id);
            return;
        }
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let proven = match (&player.identity, self.host.binding(id)) {
            (None, Some(binding)) => pulsar_net::player::proven(&binding, proof),
            _ => None,
        };
        match proven {
            Some(identity) => {
                if let Some(reason) = self.refused.reason(&identity) {
                    tracing::info!(
                        player = id,
                        identity,
                        reason,
                        "A refused player is turned away"
                    );
                    self.turn_away(id, &reason);
                    return;
                }
                tracing::info!(player = id, identity, "Player known");
                player.identity = Some(identity.clone());
                self.is_who_new = true;
                // Whoever plays has what is theirs once. The other one is
                // gone before this one is let in.
                let others = self.players.iter().filter(|(other, player)| {
                    **other != id && player.identity.as_ref() == Some(&identity)
                });
                #[expect(
                    clippy::needless_collect,
                    reason = "sending a player away changes the players"
                )]
                for other in others.map(|(other, _)| *other).collect::<Vec<_>>() {
                    self.send_away(other, "You joined again from somewhere else");
                }
            }
            None => self.turn_away(id, failure::NO_PROOF),
        }
    }

    /// The player has loaded the level that began at tick `since`.
    fn admit(&mut self, id: u32, since: u32) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        match player.identity.clone() {
            Some(identity) => self.say(Heard::Ready {
                player: id,
                since: Some(since),
                identity,
            }),
            None => self.turn_away(id, failure::UNKNOWN),
        }
    }

    fn join(&mut self, id: u32) {
        if self.players.len() >= self.settings.max_players {
            self.turn_away(id, failure::FULL);
            return;
        }
        let customer = self.host.customer(id);
        let others = self.players.values();
        let others = others.filter(|player| customer.is_some() && player.customer == customer);
        if others.count() >= self.settings.max_per_address {
            self.turn_away(id, "Too many players from your address");
            return;
        }
        let now = self.now();
        self.players.insert(
            id,
            Player {
                identity: None,
                joined_us: now,
                customer,
                viewer: Viewer::new([0.0; 3], id),
                at: [0.0; 3],
                looks: false,
                from: (LEVEL_FRAME, [0.0; 3]),
                placed: false,
                lost: false,
                calls: Allowance::new(CALLS_PER_S, now),
                asks: Allowance::new(ASKS_PER_S, now),
                steers: Allowance::new(STEERS_PER_S, now),
                logs: 0,
                states: Listener::default(),
            },
        );
        self.is_who_new = true;
        tracing::info!(player = id, "Player joined");
        let mut messages = vec![encode(&ServerMessage::Welcome {
            protocol: PROTOCOL,
            player: self.numbers.unwrap_or(0) + id,
            level: self.level.clone(),
            hash: self.hash,
            since: self.since,
            position_step: self.settings.position_step,
            cell_size: self.settings.cell_size,
            layout: self.layout,
            send_hz: 1e6 / self.settings.send_interval_us as f64,
            by_name: self.numbers.is_some(),
        })];
        messages.extend(self.destroyed.iter().map(|stable_id| {
            encode(&ServerMessage::Destroyed {
                stable_id: stable_id.clone(),
            })
        }));
        messages.extend(self.layers.iter().map(|(layer, state)| {
            encode(&ServerMessage::Layer {
                layer: layer.clone(),
                state: *state,
                // Who joins has the level as its file has it.
                unloaded: false,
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
                    Some(ClientMessage::Player { protocol, proof }) => {
                        self.meet(id, protocol, &proof);
                    }
                    Some(ClientMessage::Ready { since }) => self.admit(id, since),
                    Some(ClientMessage::Call(call)) => self.pass_on(id, call),
                    // What comes before they said who they are is that, as
                    // another version says it.
                    None if self.players.get(&id).is_some_and(|p| p.identity.is_none()) => {
                        self.turn_away_for_version(id);
                    }
                    None => {
                        if let Some(times) = self.complaints.about(id, self.now()) {
                            tracing::warn!(player = id, times, "Unreadable messages");
                        }
                    }
                },
                Event::Loose(id, bytes) => self.hear_loose(id, &bytes),
                Event::State(id, bytes) => {
                    let (Some(player), Some(report)) =
                        (self.players.get_mut(&id), Report::from_bytes(&bytes))
                    else {
                        continue;
                    };
                    player.viewer.acknowledge(report.ack, self.tick);
                    let is_somewhere = report.view.iter().all(|at| at.is_finite());
                    let from = (report.frame, report.view);
                    let view = from_world(&self.anchors, from);
                    let roams = player.roams(self.settings.free_view);
                    let view = view.filter(|_| roams && is_somewhere);
                    if let Some(view) = view {
                        player.from = from;
                        player.look_from(view);
                        player.looks = true;
                        self.voices.listen(id, Some(view));
                    }
                }
            }
        }
    }

    fn hear_loose(&mut self, id: u32, bytes: &[u8]) {
        let now = self.now();
        match decode(bytes).next().flatten() {
            Some(Loose::Call(call)) => self.pass_on(id, call),
            Some(Loose::Asks { turn, first, asks }) => {
                let player = self.players.get_mut(&id);
                let may = player.is_some_and(|player| player.asks.take(now));
                if let Some(asks) = read_asks(&asks).filter(|_| may) {
                    self.say(Heard::Asks {
                        player: id,
                        turn,
                        first,
                        asks,
                    });
                }
            }
            Some(Loose::Steers { number, steered }) => {
                let player = self.players.get_mut(&id);
                let may = player.is_some_and(|player| player.steers.take(now));
                let fits = |one: &Steered| one.asks.len() <= MAX_ASK;
                if may && steered.len() <= MAX_STEERED && steered.iter().all(fits) {
                    self.say(Heard::Steers {
                        player: id,
                        number,
                        steered,
                    });
                }
            }
            Some(Loose::Say(packet)) => self.spread(id, packet),
            Some(Loose::Stood(_) | Loose::Answers(_) | Loose::Voice(_)) | None => {
                tracing::debug!(player = id, "Unreadable datagram")
            }
        }
    }

    /// Pass on what player `from` says to those who hear it, 0 being the one
    /// on this machine.
    fn spread(&mut self, from: u32, packet: Vec<u8>) {
        if packet.len() > MAX_VOICE {
            tracing::debug!(player = from, "Too long to be speech");
            return;
        }
        let now = self.now();
        let Some((speaks, at)) = self.voices.say(from, now) else {
            return;
        };
        let speech = Speech {
            player: self.numbers.unwrap_or(0) + from,
            speaks,
            at,
            packet,
        };
        self.pass_voice(from, &speech);
        if self.numbers.is_some() {
            self.say(Heard::Speech(speech));
        }
    }

    /// Send what `from` said to the players here who hear it.
    fn pass_voice(&mut self, from: u32, speech: &Speech) {
        let now = self.now();
        let Speech {
            player,
            speaks,
            at,
            packet,
        } = speech;
        let listeners = self.voices.spread(from, speaks, *at, now);
        for by_channel in [false, true] {
            let listeners = listeners.iter().filter(|it| it.by_channel == by_channel);
            let mut listeners = listeners.peekable();
            if listeners.peek().is_none() {
                continue;
            }
            let voice = Voice {
                player: *player,
                net: speaks.net,
                by_channel,
                packet: packet.clone(),
            };
            let bytes = encode(&Loose::Voice(voice.clone()));
            for listener in listeners {
                if listener.player == 0 {
                    self.say(Heard::Voice(voice.clone()));
                } else {
                    self.host.send_loose(listener.player, &bytes, now);
                }
            }
        }
    }

    /// Hand a player's call to the game, which decides whether they may make
    /// it.
    fn pass_on(&mut self, id: u32, call: Call) {
        let now = self.now();
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        if call.args.len() <= MAX_CALL && player.calls.take(now) {
            self.say(Heard::Call { player: id, call });
        } else if let Some(times) = self.complaints.about(id, now) {
            tracing::warn!(player = id, times, "Too many calls, or too long; dropped");
        }
    }

    /// Send what is for one player alone, and the calls that run on players'
    /// machines. They know the objects by now.
    fn post(&mut self) {
        for (player, message) in std::mem::take(&mut self.mail) {
            if !self.players.contains_key(&player) {
                continue;
            }
            match message {
                ServerMessage::Refused { reason } => self.remove(player, &reason, false),
                ServerMessage::RefusedForGood { reason } => self.remove(player, &reason, true),
                message => self.tell(player, &encode(&message)),
            }
        }
        let now = self.now();
        for (player, stood) in std::mem::take(&mut self.stood) {
            let bytes = encode(&Loose::Stood(stood));
            self.host.send_loose(player, &bytes, now);
        }
        let mut answers: BTreeMap<u32, Vec<Answered>> = BTreeMap::new();
        for (player, answered) in std::mem::take(&mut self.answers) {
            answers.entry(player).or_default().push(answered);
        }
        for (player, answers) in answers {
            for some in answers.chunks(MAX_ANSWERED) {
                let bytes = encode(&Loose::Answers(some.to_vec()));
                self.host.send_loose(player, &bytes, now);
            }
        }
        for passed in std::mem::take(&mut self.calls) {
            let everywhere = self.everywhere.contains_key(&passed.net);
            let players = self.players.iter().filter(|(id, player)| match passed.to {
                Some(to) => **id == to,
                None => everywhere || player.viewer.knows(id_of(passed.net)),
            });
            let players: Vec<u32> = players.map(|(id, _)| *id).collect();
            let loose = (!passed.reliable).then(|| encode(&Loose::Call(passed.call.clone())));
            match loose.filter(|bytes| bytes.len() <= pulsar_net::game::MAX_STATE) {
                Some(bytes) => {
                    for player in players {
                        self.host.send_loose(player, &bytes, now);
                    }
                }
                None => {
                    let bytes = encode(&ServerMessage::Call(passed.call));
                    for player in players {
                        self.tell(player, &bytes);
                    }
                }
            }
        }
    }

    /// Send every player what is new for it as of `tick`.
    fn deliver(&mut self, tick: u32) {
        let mut since = Instant::now();
        let (frames, values) = (self.frames.drain(..), self.values.drain(..));
        let gone = self.gone.drain(..).map(id_of);
        self.world.begin(tick, frames, values, gone);
        let world = &self.world;
        let mut looking: Vec<&mut Player> = self.players.values_mut().filter(|p| p.looks).collect();
        looking
            .par_iter_mut()
            .for_each(|player| player.viewer.select(world));
        self.times.interest += lap(&mut since);
        self.introduce(tick);
        self.post();
        self.tell_logs();
        self.tell_states();
        self.times.reliable += lap(&mut since);
        let parts = self.world.encode_parts(rayon::current_num_threads());
        parts.into_par_iter().for_each(EncodePart::run);
        self.times.encode += lap(&mut since);
        self.send();
        self.times.state += lap(&mut since);
    }

    /// Keep what is new in the logs for all players. Of a log that began again
    /// nobody needs what was before.
    fn keep_logs(&mut self, pieces: Vec<Piece>) {
        let since = self.since;
        for piece in pieces {
            let next = self.log_numbers.len();
            let number = *self.log_numbers.entry(piece.log.clone()).or_insert(next);
            if matches!(piece.said, Said::Anew(_)) {
                for player in self.players.values_mut() {
                    let heard = self.logs[..player.logs].iter();
                    player.logs = heard.filter(|(of, _)| *of != number).count();
                }
                self.logs.retain(|(of, _)| *of != number);
            }
            let message = encode(&ServerMessage::Log { since, piece });
            self.logs.push((number, message));
        }
    }

    /// Tell the players what they have not heard of the logs, no faster than
    /// it gets there.
    fn tell_logs(&mut self) {
        for (id, player) in &mut self.players {
            while let Some((_, piece)) = self.logs.get(player.logs) {
                if self.host.queued(*id, Channel::Bulk) > MAX_LOGS_QUEUED {
                    break;
                }
                if !self.host.send(*id, Channel::Bulk, piece) {
                    player.lost = true;
                    break;
                }
                player.logs += 1;
            }
        }
    }

    /// Tell the players what they have not heard of what plugins simulate.
    /// Logs go first: a hole in the ground is dug before the water is in it.
    fn tell_states(&mut self) {
        let host = &mut self.host;
        for (id, player) in &mut self.players {
            if player.lost || player.logs < self.logs.len() {
                continue;
            }
            let from = player.looks.then_some(player.at);
            self.states.tell(&mut player.states, from, |message| {
                if host.queued(*id, Channel::Bulk) > MAX_STATES_QUEUED {
                    return false;
                }
                player.lost = !host.send(*id, Channel::Bulk, message);
                !player.lost
            });
        }
        if let Some(heard) = self
            .players
            .values()
            .map(|player| player.states.heard)
            .min()
        {
            self.states.heard(heard);
        }
    }

    /// Tell the players about the objects that came into and went out of
    /// their range.
    fn introduce(&mut self, tick: u32) {
        let mut messages = Vec::new();
        for (&id, player) in &self.players {
            let viewer = &player.viewer;
            let spawns = viewer.entered().iter();
            let spawns = spawns.filter_map(|id| self.spawns.get(&number_of(*id)));
            messages.extend(together(spawns.map(Vec::as_slice)).map(|bytes| (id, bytes)));
            let most = viewer.left().len().max(viewer.dropped().len());
            for from in (0..most).step_by(MAX_LEFT) {
                let left = viewer.left().iter().skip(from).take(MAX_LEFT);
                let dropped = viewer.dropped().iter().skip(from).take(MAX_LEFT);
                let left = ServerMessage::Left {
                    tick,
                    objects: left.map(|id| number_of(*id)).collect(),
                    segments: dropped.copied().collect(),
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
        let settings = self.settings;
        let budget = |outlet: &Outlet<'_>| Budget {
            bytes_per_s: settings.bytes_per_s,
            burst: settings.burst_bytes,
            datagram: outlet.most().max(LEAST_DATAGRAM),
            overhead: outlet.overhead(),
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
                    let limit = outlet.allowance(now);
                    let budget = budget(outlet);
                    let send = |parcel: Parcel<'_>| match parcel {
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
                            // Long, and nothing waits for it.
                            *lost |= !outlet.send(Channel::Bulk, &encode(&values));
                        }
                    };
                    if player.viewer.pack(world, &budget, limit, now, send) {
                        outlet.held_back();
                    }
                    outlet.flush(socket, now);
                }
            }
        };
        pairs
            .par_chunks_mut(share)
            .zip(sockets.par_iter_mut())
            .for_each(send);
        let lost = self.players.iter().filter(|(_, player)| player.lost);
        #[expect(
            clippy::needless_collect,
            reason = "forgetting a player removes it from the map"
        )]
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

#[cfg(test)]
mod tests;
