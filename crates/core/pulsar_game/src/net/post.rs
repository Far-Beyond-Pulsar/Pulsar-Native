//! The thread of a zone's server that talks to the other servers of its world:
//! what the game tells goes to the gateways ([`super::feed`]), what players
//! say comes from them, and what moves goes to and comes from other zones
//! ([`crate::zones::moves`]). It never holds up the game.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

use bincode::{Decode, Encode};
use editor_task_queue::{ServiceDescription, ServiceHandle, ThreadRole};

use super::across::{Across, Near};
use super::feed::{Feed, GatewaySays, ZoneSays};
use super::orders::{Heard, Order, Speech};
use super::protocol::{read_asks, MAX_CALL};
use super::server::Server;
use super::{NetSession, NetSettings, Side};
use crate::logs::rules::Says;
use crate::tick::TickLoop;
use crate::zones::links::{decode, encode, End, Event, Links};
use crate::zones::moves::Word;
use crate::zones::{self, GatewayHeard, Wire, Zone, ZoneError, ZoneMap};

/// How long the thread waits for the game before it looks at the network.
const POLL: Duration = Duration::from_millis(1);

/// A word for a zone, in which conversation with it.
type Spoken = (Zone, u64, Word);

/// What the servers of two zones say to each other.
#[derive(Encode, Decode)]
enum Between {
    Moves(Word),
    Near(Near),
}

/// The game's end of the thread.
pub(super) struct Post {
    pub orders: Sender<Order>,
    pub heard: Receiver<Heard>,
    pub wire: Box<ZoneWire>,
    pub thread: ServiceHandle<()>,
}

/// What moves, between the game and the thread.
pub(super) struct ZoneWire {
    said: Receiver<(Zone, zones::Heard)>,
    say: Sender<Spoken>,
    /// How often each zone was met: what is for a conversation that ended is
    /// not said in the next.
    met: BTreeMap<Zone, u64>,
    from_gateways: Receiver<(u8, GatewayHeard)>,
    to_gateways: Sender<(u8, Says)>,
    refused: Arc<AtomicU64>,
}

impl Wire for ZoneWire {
    fn listen(&mut self) -> Vec<(Zone, zones::Heard)> {
        let said: Vec<_> = self.said.try_iter().collect();
        for (zone, heard) in &said {
            if matches!(heard, zones::Heard::Met) {
                *self.met.entry(*zone).or_default() += 1;
            }
        }
        said
    }

    fn say(&mut self, to: Zone, word: Word) {
        let met = self.met.get(&to).copied().unwrap_or(0);
        // The thread ends with the game.
        let _ = self.say.send((to, met, word));
    }

    fn listen_to_gateways(&mut self) -> Vec<(u8, GatewayHeard)> {
        self.from_gateways.try_iter().collect()
    }

    // One that comes again meanwhile takes nothing it did not ask for.
    fn say_to_gateway(&mut self, to: u8, says: Says) {
        let _ = self.to_gateways.send((to, says));
    }

    fn refused(&self) -> u64 {
        self.refused.load(Ordering::Relaxed)
    }
}

struct Worker {
    me: Zone,
    links: Links,
    feed: Feed,
    orders: Receiver<Order>,
    heard: Sender<Heard>,
    said: Sender<(Zone, zones::Heard)>,
    say: Receiver<Spoken>,
    from_gateways: Sender<(u8, GatewayHeard)>,
    to_gateways: Receiver<(u8, Says)>,
    met: BTreeMap<Zone, u64>,
    /// The gateways that are there, each with its players.
    gateways: BTreeMap<u8, BTreeSet<u32>>,
}

impl Post {
    /// Talk to the others over `links`.
    pub fn open(me: Zone, links: Links) -> std::io::Result<Self> {
        let (orders, their_orders) = channel();
        let (hear, heard) = channel();
        let (tell, said) = channel();
        let (say, words) = channel();
        let (gateways_say, from_gateways) = channel();
        let (to_gateways, for_gateways) = channel();
        let refused = Arc::clone(&links.refused);
        let worker = Worker {
            me,
            links,
            feed: Feed::default(),
            orders: their_orders,
            heard: hear,
            said: tell,
            say: words,
            from_gateways: gateways_say,
            to_gateways: for_gateways,
            met: BTreeMap::new(),
            gateways: BTreeMap::new(),
        };
        let description =
            ServiceDescription::new("Zone links", "multiplayer", "Zone net", ThreadRole::Io)
                .owner("game");
        let thread = editor_task_queue::spawn_service(description, move |ctx| {
            worker.run(|| ctx.heartbeat());
        })?;
        let met = BTreeMap::new();
        Ok(Self {
            orders,
            heard,
            wire: Box::new(ZoneWire {
                said,
                say,
                met,
                from_gateways,
                to_gateways,
                refused,
            }),
            thread,
        })
    }
}

impl TickLoop {
    /// Be the server of the zone `me` of `map`, whose other servers know
    /// `secret`, and listen for them on `listen` (`None`: the address in the
    /// map). Players come through gateways ([`super::Gateway`]). Call it after
    /// scripting is enabled and the world is kept
    /// ([`keep_world`](Self::keep_world)), and before the first level.
    pub fn serve_zone(
        &mut self,
        map: Arc<ZoneMap>,
        me: Zone,
        secret: &str,
        listen: Option<&str>,
    ) -> Result<(), ServeZoneError> {
        let listen = listen.unwrap_or(map.address(me));
        let servers = map.zones().map(|zone| (zone, map.address(zone).to_owned()));
        let others = called_by(me, servers.collect());
        let links = Links::new(End::Zone(me.0), secret, Some(listen), others);
        let mut links = links.map_err(|error| ServeZoneError::Listen(listen.to_owned(), error))?;
        if let Some(driver) = &self.scripts {
            let driver = driver.lock().unwrap_or_else(|p| p.into_inner());
            links = links.running(driver.runs());
        }
        let Post {
            orders,
            heard,
            wire,
            thread,
        } = Post::open(me, links).map_err(ServeZoneError::Thread)?;
        let across = Across::new(Arc::clone(&map), me);
        self.join_zones(map, me, wire)?;
        if let Some(driver) = &self.scripts {
            let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
            driver.set_networked();
            driver.set_local_player(false);
        }
        let server = Server::of_zone(NetSettings::load(), across, (orders, heard), thread);
        self.net = Some(Box::new(NetSession {
            side: Side::Server {
                server: Box::new(server),
                dedicated: true,
            },
            started: pulsar_net::clock::now(),
            told: super::session::Told::Nothing,
            was_playing: None,
            online: None,
        }));
        Ok(())
    }
}

/// Which of `servers` the one of `me` calls: of two zones, one calls the other.
fn called_by(me: Zone, servers: Vec<(Zone, String)>) -> Vec<(End, String)> {
    let others = servers.into_iter().filter(|(zone, _)| *zone < me);
    others
        .map(|(zone, address)| (End::Zone(zone.0), address))
        .collect()
}

/// Why a server cannot have a zone.
#[derive(Debug, thiserror::Error)]
pub enum ServeZoneError {
    #[error(transparent)]
    Zone(#[from] ZoneError),
    #[error("cannot listen on {0} for the other servers: {1}")]
    Listen(String, std::io::Error),
    #[error("cannot start the thread that talks to them: {0}")]
    Thread(std::io::Error),
}

impl Worker {
    fn run(mut self, beat: impl Fn()) {
        loop {
            beat();
            match self.orders.recv_timeout(POLL) {
                Ok(order) => self.tell(order),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            #[expect(
                clippy::needless_collect,
                reason = "`tell` needs all of `self`, and only what has arrived is taken"
            )]
            for order in self.orders.try_iter().collect::<Vec<_>>() {
                self.tell(order);
            }
            for (zone, met, word) in self.say.try_iter() {
                if self.met.get(&zone) == Some(&met) {
                    self.links
                        .say(End::Zone(zone.0), encode(&Between::Moves(word)).into());
                }
            }
            for (gateway, says) in self.to_gateways.try_iter() {
                if self.gateways.contains_key(&gateway) {
                    let bytes = encode(&ZoneSays::Log(says)).into();
                    self.links.say(End::Gateway(gateway), bytes);
                }
            }
            let mut events = Vec::new();
            self.links.poll(&mut events);
            for event in events {
                self.hear(event);
            }
        }
    }

    /// Tell every gateway what the game tells.
    fn tell(&mut self, order: Order) {
        if let Order::Near(zone, near) = order {
            let bytes = encode(&Between::Near(near)).into();
            return self.links.say(End::Zone(zone.0), bytes);
        }
        if let Order::Servers(servers) = order {
            return self.links.call(called_by(self.me, servers));
        }
        let Some(says) = self.feed.take(order) else {
            return;
        };
        if self.gateways.is_empty() {
            return;
        }
        self.say_but(None, &encode(&says).into());
    }

    fn hear(&mut self, event: Event) {
        match event {
            Event::Met(End::Zone(zone)) => {
                let zone = Zone(zone);
                *self.met.entry(zone).or_default() += 1;
                self.pass_on(zone, zones::Heard::Met);
                let _ = self.heard.send(Heard::Met(zone));
            }
            Event::Lost(End::Zone(zone)) => {
                self.pass_on(Zone(zone), zones::Heard::Lost);
                let _ = self.heard.send(Heard::Lost(Zone(zone)));
            }
            Event::Said(End::Zone(zone), bytes) => match decode(&bytes) {
                Some(Between::Moves(word)) => {
                    self.pass_on(Zone(zone), zones::Heard::Word(word));
                }
                Some(Between::Near(near)) => {
                    let _ = self.heard.send(Heard::Near(Zone(zone), near));
                }
                None => tracing::error!(zone, "Unreadable word from another zone"),
            },
            Event::Met(End::Gateway(gateway)) => {
                tracing::info!(gateway, "A gateway is there");
                self.gateways.insert(gateway, BTreeSet::new());
                for says in self.feed.whole() {
                    let says: &ZoneSays = &says;
                    self.links.say(End::Gateway(gateway), encode(says).into());
                }
                self.count_gateways();
            }
            Event::Lost(End::Gateway(gateway)) => {
                tracing::warn!(gateway, "A gateway is gone, with its players");
                self.pass_on_gateway(gateway, GatewayHeard::Lost);
                for player in self.gateways.remove(&gateway).unwrap_or_default() {
                    self.leaves(player);
                }
                self.count_gateways();
            }
            Event::Said(End::Gateway(gateway), bytes) => match decode(&bytes) {
                Some(says) => self.hear_gateway(gateway, says),
                None => tracing::error!(gateway, "Unreadable word from a gateway"),
            },
            // These talk to the program (`server::host`), not to its zone.
            Event::Met(End::Director | End::Host(_))
            | Event::Lost(End::Director | End::Host(_))
            | Event::Said(End::Director | End::Host(_), _) => {}
        }
    }

    /// Tell the gateways whether there are others.
    fn count_gateways(&mut self) {
        let bytes = encode(&ZoneSays::Others(self.gateways.len() > 1)).into();
        self.say_but(None, &bytes);
    }

    /// Pass on what players at `gateway` said to the other gateways, at once:
    /// a voice does not wait for the game.
    fn relay(&mut self, gateway: u8, speech: Vec<(u16, Speech)>) {
        let bytes = encode(&ZoneSays::Speech(speech)).into();
        self.say_but(Some(gateway), &bytes);
    }

    /// Say `bytes` to every gateway but `gateway`.
    fn say_but(&mut self, gateway: Option<u8>, bytes: &Arc<[u8]>) {
        for other in self.gateways.keys() {
            if gateway != Some(*other) {
                self.links.say(End::Gateway(*other), Arc::clone(bytes));
            }
        }
    }

    // The game stops listening only when it ends.
    fn pass_on(&self, zone: Zone, heard: zones::Heard) {
        let _ = self.said.send((zone, heard));
    }

    fn pass_on_gateway(&self, gateway: u8, heard: GatewayHeard) {
        let _ = self.from_gateways.send((gateway, heard));
    }

    fn leaves(&mut self, player: u32) {
        self.feed.forget(player);
        let _ = self.heard.send(Heard::Left { player });
    }

    fn hear_gateway(&mut self, gateway: u8, says: GatewaySays) {
        let heard = match says {
            GatewaySays::Joined { player, identity } => {
                self.gateways.entry(gateway).or_default().insert(player);
                Heard::Ready {
                    player,
                    since: None,
                    identity,
                }
            }
            GatewaySays::Left { player } => {
                if let Some(players) = self.gateways.get_mut(&gateway) {
                    players.remove(&player);
                }
                return self.leaves(player);
            }
            GatewaySays::Call { player, call } if call.args.len() <= MAX_CALL => {
                Heard::Call { player, call }
            }
            GatewaySays::Call { .. } => return,
            GatewaySays::Speech(speech) => return self.relay(gateway, speech),
            GatewaySays::Log(says) => {
                return self.pass_on_gateway(gateway, GatewayHeard::Says(says));
            }
            GatewaySays::Asks {
                player,
                turn,
                first,
                asks,
            } => {
                let Some(asks) = read_asks(&asks) else {
                    return;
                };
                Heard::Asks {
                    player,
                    turn,
                    first,
                    asks,
                }
            }
            GatewaySays::Steers {
                player,
                number,
                steered,
            } => Heard::Steers {
                player,
                number,
                steered,
            },
        };
        let _ = self.heard.send(heard);
    }
}
