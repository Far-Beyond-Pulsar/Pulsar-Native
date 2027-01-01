//! The program between the players and the servers of a world in zones: it has
//! the players' connections, and shows them all zones as one world
//! ([`super::merge`]). It simulates nothing. A world has one or more.
//!
//! Players join it as they join any server. When the server of a zone is not
//! there, its players stay connected and go on when it is back.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

use editor_task_queue::{ServiceDescription, ServiceHandle, ThreadRole};
use parking_lot::Mutex;
use pulsar_scenedb::cells::{Fanout, Range};

use super::delivery::{Delivery, Shown};
use super::door::{Command, Door};
use super::feed::ZoneSays;
use super::merge::Merge;
use super::orders::{Heard, Order};
use super::refused::RefusedPlayers;
use super::status::ServerStatus;
use super::{layout, NetSettings, PlayerLoad, ServerStats};
use crate::clock::Instant;
use crate::zones::desk::{Desk, Told};
use crate::zones::links::{decode, encode, End, Event, Links};
use crate::zones::says::{GatewayLoad, ServerSays};
use crate::zones::{Zone, ZoneMap};

/// How long it waits for players before it looks at the zones.
const POLL: Duration = Duration::from_millis(1);

/// How long it waits for the director before it looks whether to stop.
const FIRST_WORD: Duration = Duration::from_millis(100);

/// How a gateway is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GatewayStatus {
    /// Zones whose servers are there.
    pub zones: usize,
    /// Zones there are.
    pub of: usize,
    pub players: usize,
    /// Objects of all zones.
    pub objects: usize,
}

/// Why there is no gateway.
#[derive(Debug, thiserror::Error)]
pub enum OpenGatewayError {
    #[error("cannot listen on {0}: {1}")]
    Listen(SocketAddr, std::io::Error),
    #[error("cannot take players: {0}")]
    Host(String),
    #[error("cannot start a network thread: {0}")]
    Thread(std::io::Error),
}

fn map_of(told: &Told) -> Option<ZoneMap> {
    let Told::Directory(directory) = told else {
        return None;
    };
    let map = directory.map();
    map.inspect_err(|error| tracing::error!("Unusable borders: {error}"))
        .ok()
}

fn calls(map: &ZoneMap) -> Vec<(End, String)> {
    let zones = map.zones();
    zones
        .map(|zone| (End::Zone(zone.0), map.address(zone).to_owned()))
        .collect()
}

fn names(map: &ZoneMap) -> HashMap<Zone, String> {
    let zones = map.zones();
    zones
        .map(|zone| (zone, map.name(zone).to_owned()))
        .collect()
}

/// See the module doc.
pub struct Gateway {
    links: Links,
    merge: Merge,
    orders: Option<Sender<Order>>,
    heard: Receiver<Heard>,
    thread: Option<ServiceHandle<()>>,
    shown: Arc<Mutex<Shown>>,
    address: SocketAddr,
    started: Instant,
    /// What passing on took since the last send, and before that one.
    passing: Duration,
    passed: Duration,
    /// Names, for what is logged.
    zones: HashMap<Zone, String>,
    /// Of a world whose zones change: who says how.
    desk: Option<Desk>,
    refused: Arc<RefusedPlayers>,
}

impl Gateway {
    /// Be the gateway `number` (from 1; each of a world has another) of the
    /// world of `map`, whose servers know `secret`, and take players on
    /// `address` who know `password`.
    pub fn open(
        number: u8,
        map: &ZoneMap,
        secret: &str,
        address: SocketAddr,
        password: Option<&str>,
        max_players: Option<usize>,
        refused: RefusedPlayers,
    ) -> Result<Self, OpenGatewayError> {
        let refused = Arc::new(refused);
        let mut settings = NetSettings::load();
        settings.max_players = max_players.unwrap_or(settings.max_players);
        let links = Links::new(End::Gateway(number), secret, None, calls(map))
            .map_err(OpenGatewayError::Thread)?;
        let merge = Merge::new(number, &settings, map.zones());

        let socket = pulsar_net::game::bind(address)
            .map_err(|error| OpenGatewayError::Listen(address, error))?;
        let bound = socket.local_addr();
        let address = bound.map_err(|error| OpenGatewayError::Listen(address, error))?;
        let host = pulsar_net::game::Host::new(Box::new(socket), password, settings.timeout_us)
            .map_err(|error| OpenGatewayError::Host(error.to_string()))?;
        let radius = f64::from(settings.radius);
        let max = settings.max_players;
        let range = Range {
            enter: radius,
            exit: radius + f64::from(settings.margin),
            max_objects: settings.max_entities,
        };
        let layout = layout(settings.position_step, settings.cell_size);
        let world = Fanout::new(&layout, range);
        let (orders, receiver) = channel();
        let (hear, heard) = channel();
        let shown = Arc::new(Mutex::new(Shown::default()));
        let started = pulsar_net::clock::now();
        let ends = (receiver, hear);
        let delivery = Delivery::new(host, settings, world, ends, shown.clone(), started)
            .as_gateway(merge.base())
            .refusing(Arc::clone(&refused))
            .telling(ServerStatus::here(max, password.is_some()));
        let description = ServiceDescription::new(
            "Multiplayer gateway",
            "multiplayer",
            "Gateway net",
            ThreadRole::Io,
        )
        .owner("game");
        let thread = editor_task_queue::spawn_service(description, move |ctx| {
            delivery.run(|| ctx.heartbeat());
        })
        .map_err(OpenGatewayError::Thread)?;
        tracing::info!(%address, number, "Gateway");
        Ok(Self {
            links,
            merge,
            orders: Some(orders),
            heard,
            thread: Some(thread),
            shown,
            address,
            started,
            passing: Duration::ZERO,
            passed: Duration::ZERO,
            zones: names(map),
            desk: None,
            refused,
        })
    }

    /// The same for a world whose zones change, with a director at `director`.
    /// Waits until that says which there are; `None`: `stop` was set first.
    pub fn open_directed(
        number: u8,
        (director, secret): (&str, &str),
        address: SocketAddr,
        password: Option<&str>,
        max_players: Option<usize>,
        refused: RefusedPlayers,
        stop: &AtomicBool,
    ) -> Result<Option<Self>, OpenGatewayError> {
        let desk = Desk::open(End::Gateway(number), director, secret, None)
            .map_err(OpenGatewayError::Thread)?;
        while !stop.load(Ordering::Relaxed) {
            let Some(map) = desk.wait(FIRST_WORD).as_ref().and_then(map_of) else {
                continue;
            };
            let gateway = Self::open(
                number,
                &map,
                secret,
                address,
                password,
                max_players,
                refused,
            );
            let desk = Some(desk);
            return Ok(Some(Self { desk, ..gateway? }));
        }
        Ok(None)
    }

    /// The zones and their servers are those of `map` now.
    fn set_map(&mut self, map: &ZoneMap) {
        self.links.call(calls(map));
        self.zones = names(map);
        let there = map.zones().filter(|zone| !map.rests(*zone));
        let now = pulsar_net::clock::micros_since(self.started);
        self.merge.set_zones(&there.collect(), now);
    }

    /// Tell the network thread.
    pub(super) fn tell(&self, order: Order) {
        if let Some(orders) = &self.orders {
            // The thread ends only with this side, or by a panic it reports.
            let _ = orders.send(order);
        }
    }

    /// Do as whoever runs this gateway says of its players.
    pub(crate) fn obey(&self, command: Command) -> Result<String, String> {
        Door::obey(self, command)
    }

    /// Where players join.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn status(&self) -> GatewayStatus {
        GatewayStatus {
            zones: self.merge.speaking(),
            of: self.merge.zones(),
            players: self.shown.lock().players,
            objects: self.merge.objects(),
        }
    }

    pub fn player_loads(&self) -> Vec<PlayerLoad> {
        self.shown.lock().loads.clone()
    }

    /// What its players have to take.
    pub(crate) fn load(&self) -> GatewayLoad {
        let shown = self.shown.lock();
        let queued = || shown.loads.iter().map(|load| load.queued_bytes as u64);
        GatewayLoad {
            queued_bytes: queued().sum(),
            most_queued_bytes: queued().max().unwrap_or(0),
            turned_away: shown.stats.turned_away,
        }
    }

    /// Tell the director, if there is one, what [`load`](Self::load) says.
    pub(crate) fn report(&self) {
        if let Some(desk) = &self.desk {
            desk.say(ServerSays::Gateway(self.load()));
        }
    }

    /// `times.capture` is what putting the zones together for a send took.
    pub fn stats(&self) -> ServerStats {
        let mut stats = self.shown.lock().stats;
        stats.times.capture = self.passed;
        stats
    }

    /// Pass on what players and zones said since the last call. Waits a
    /// moment when nobody said anything. `false`: it cannot go on.
    pub fn step(&mut self) -> bool {
        match self.heard.recv_timeout(POLL) {
            Ok(heard) => self.merge.hear_player(heard),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return false,
        }
        let begun = Instant::now();
        while let Some(told) = self.desk.as_ref().and_then(Desk::hear) {
            if let Some(map) = map_of(&told) {
                self.set_map(&map);
            }
        }
        while let Ok(heard) = self.heard.try_recv() {
            self.merge.hear_player(heard);
        }
        let mut events = Vec::new();
        self.links.poll(&mut events);
        let now = pulsar_net::clock::micros_since(self.started);
        for event in events {
            self.hear(event, now);
        }
        for (zone, says) in self.merge.take_says() {
            self.links.say(End::Zone(zone.0), encode(&says).into());
        }
        let orders = self.merge.publish(now);
        let sends = orders.iter().any(|it| matches!(it, Order::Publish(_)));
        for order in orders {
            self.tell(order);
        }
        self.passing += begun.elapsed();
        if sends {
            self.passed = std::mem::take(&mut self.passing);
        }
        true
    }

    fn hear(&mut self, event: Event, now: u64) {
        let name = |zone: u16| self.zones.get(&Zone(zone)).map_or("", String::as_str);
        match event {
            Event::Met(End::Zone(zone)) => tracing::info!(zone = name(zone), "A zone is there"),
            Event::Lost(End::Zone(zone)) => {
                tracing::warn!(zone = name(zone), "A zone is gone; its players wait");
                self.merge.lost(Zone(zone));
            }
            Event::Said(End::Zone(zone), bytes) => match decode::<ZoneSays>(&bytes) {
                Some(says) => self.merge.hear_zone(Zone(zone), says, now),
                None => tracing::error!(zone = name(zone), "Unreadable word from a zone"),
            },
            // It calls only zones.
            Event::Met(_) | Event::Lost(_) | Event::Said(..) => {}
        }
    }

    /// Tell the players that it ends, and wait until that is sent.
    pub fn close(&mut self) {
        self.orders = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Door for Gateway {
    fn who(&self) -> Vec<(u32, Option<String>)> {
        self.shown.lock().who.clone()
    }

    fn refused(&self) -> &RefusedPlayers {
        &self.refused
    }

    fn tell(&self, order: Order) {
        Gateway::tell(self, order);
    }
}
