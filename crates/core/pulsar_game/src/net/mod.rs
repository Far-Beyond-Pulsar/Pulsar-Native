//! Multiplayer in a game: one server holds the world, clients mirror it
//! (`docs/public/docs/engine-dev/multiplayer/multiplayer-game.md`).
//!
//! A listen server is a game that [`host`](TickLoop::host)s and plays, a
//! dedicated server ([`crate::server`]) one that only
//! [`serve`](TickLoop::serve)s; a client [`connect`](TickLoop::connect)s. Objects the server marks
//! [`Replicated`] ([`TickLoop::replicate`]) are spawned, moved and destroyed
//! on every client they are relevant to. Level-placed objects are matched by
//! their stable id. An object whose class has a replicated variable, or that
//! has a `ReplicationComponent`, needs no mark; its replicated variables and
//! component properties follow it ([`fields`]).
//!
//! Whoever joins has a controller and a character on the server. Events that
//! run on another machine are passed on as calls, and the server takes from a
//! player only those on what is theirs. A player's character walks on their
//! machine at once and on the server by the same asks
//! (`pulsar_scene_model::piloted`); where the two differ, the server is right.
//!
//! What components keep that grows without end goes to every player piece by
//! piece ([`logs`]). What plugins simulate for the whole level goes to every
//! player too, the newest of each part of it ([`states`]).
//!
//! The server's game thread only publishes what changed, as frames of
//! `pulsar_scenedb::cells`, and never waits for the network: a thread of
//! its own ([`delivery`]) holds the connections and decides what each player
//! is sent. The world itself is not shared between them.

mod across;
mod allowance;
mod bot;
#[cfg(not(target_arch = "wasm32"))]
mod browsers;
mod capture;
mod client;
mod complaints;
mod copies;
mod delivery;
pub(crate) mod door;
mod ended;
mod failure;
#[cfg(test)]
mod failure_tests;
mod feed;
mod fields;
mod frames;
#[cfg(test)]
mod frames_tests;
mod gateway;
mod grid;
mod heard;
mod identity;
mod logs;
#[cfg(test)]
mod logs_tests;
#[cfg(test)]
mod match_tests;
mod merge;
mod on;
mod online;
#[cfg(test)]
mod online_tests;
mod orders;
#[cfg(test)]
mod player_tests;
mod post;
mod protocol;
mod refused;
mod remote;
mod scenery;
mod server;
mod session;
mod shown;
mod slots;
mod states;
mod status;
#[cfg(test)]
mod status_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod voice_tests;
mod voices;

pub use bot::{Bot, Seen};
#[cfg(not(target_arch = "wasm32"))]
pub use browsers::{AdmitBrowsersError, Certificate};
pub use failure::FailureKind;
pub use gateway::{Gateway, GatewayStatus, OpenGatewayError};
pub(crate) use identity::HeldKey;
pub(crate) use online::{found, FoundGames, Searching};
pub use post::ServeZoneError;
pub use refused::RefusedPlayers;
pub(crate) use refused::FILE as REFUSED_FILE;
pub use session::{standing, SessionState, Standing};
pub use slots::InStep;
pub(crate) use status::Asking;

use crate::clock::Instant;
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt;
use std::net::SocketAddr;
use std::time::Duration;

use pulsar_net::link_sim::LinkQuality;
use pulsar_settings::project::multiplayer as keys;
use pulsar_state_sync::{Lane, Schema};
use std::sync::Arc;

use pulsar_scenedb::cells::{Layout, NetId, Number};
use pulsar_scenedb::{Entity, World};

use crate::scripting::ScriptDriver;
use crate::tick::TickLoop;
use crate::zones::{Zone, ZoneMap};

pub use pulsar_class::replication::Replicated;

/// This game's part in a session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NetRole {
    /// No network.
    #[default]
    Standalone,
    /// The server, with a local player.
    ListenServer,
    /// The server, with no player of its own.
    DedicatedServer,
    /// A player on someone else's server.
    Client,
}

impl NetRole {
    /// Whether this game decides what happens (the server, or no network).
    pub fn has_authority(self) -> bool {
        self != NetRole::Client
    }
}

/// How to join the network when the game starts (the command line).
#[derive(Clone, derive_more::Debug, PartialEq, Eq)]
pub enum NetLaunch {
    /// Host on this port (`None`: the project's).
    Listen {
        port: Option<u16>,
        #[debug(skip)]
        password: Option<String>,
    },
    /// Host on this port (`None`: the project's) with no player here.
    Serve {
        port: Option<u16>,
        #[debug(skip)]
        password: Option<String>,
    },
    /// Join the server at `host:port`, or the game that a session service has
    /// at this address (a join code).
    Connect {
        server: String,
        #[debug(skip)]
        password: Option<String>,
        /// Delay added to the connection, one way, in milliseconds.
        latency_ms: u16,
        /// Share of datagrams the connection loses, in percent.
        loss_pct: u8,
    },
}

/// Where the session stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetStatus {
    /// This game's part.
    pub role: NetRole,
    /// Clients connected (server), or 1 once joined (client).
    pub peers: usize,
    /// Objects replicated (server) or mirrored (client).
    pub objects: usize,
    /// How often the player's own character was not where the server had it,
    /// and went back (client).
    pub corrections: usize,
}

/// What serving players costs, and what was sent so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServerStats {
    /// Sends so far: one goes to every player when something is due.
    pub sends: u32,
    /// The latest send, part by part.
    pub times: StepTimes,
    /// What the network thread did for all sends.
    pub busy: Duration,
    /// The socket's totals.
    pub traffic: pulsar_net::game::Traffic,
    /// Players not let in so far.
    pub turned_away: u64,
}

/// What one player's connection has to carry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayerLoad {
    /// The number they go by.
    pub player: u32,
    /// Bytes of reliable messages that have not arrived yet. It grows while a
    /// connection cannot take what it is sent.
    pub queued_bytes: usize,
    /// Bytes sent to them so far, without IP and UDP headers.
    pub sent_bytes: u64,
}

/// Where the time of one send went.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StepTimes {
    /// Finding what changed in the world and publishing it. The only part
    /// that is in the game's tick; the rest is the network thread's.
    pub capture: Duration,
    /// Reading datagrams, and taking in players who join, since the last send.
    pub receive: Duration,
    /// Deciding what each player is told about and is due.
    pub interest: Duration,
    /// Encoding each segment once for every baseline in use.
    pub encode: Duration,
    /// Putting datagrams together, sealing and sending them.
    pub state: Duration,
    /// Sending reliable messages, repeats and keepalives.
    pub reliable: Duration,
}

impl StepTimes {
    /// What the network thread did.
    pub fn network(&self) -> Duration {
        self.receive + self.interest + self.encode + self.state + self.reliable
    }
}

/// The project's `project.multiplayer` settings.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NetSettings {
    pub port: u16,
    pub timeout_us: u64,
    pub max_players: usize,
    /// Of those, how many may come from one address.
    pub max_per_address: usize,
    pub send_interval_us: u64,
    pub bytes_per_s: u64,
    pub burst_bytes: u64,
    pub radius: f32,
    pub margin: f32,
    pub max_entities: usize,
    /// A player without a character chooses where they look from.
    pub free_view: bool,
    pub position_step: f64,
    pub cell_size: f64,
    /// How many sends back a player's shot is judged.
    pub look_back: f64,
}

/// One of the project's multiplayer settings, or its default.
pub(crate) fn setting(
    (key, _, _, _, default, min, max): (&str, &str, &str, &str, i64, i64, i64),
) -> u64 {
    engine_state::settings::global_config()
        .get(keys::NS, keys::OWNER, key)
        .ok()
        .and_then(|value| value.as_int().ok())
        .unwrap_or(default)
        .clamp(min, max) as u64
}

impl NetSettings {
    pub fn load() -> Self {
        let read = setting;
        let send_hz = read(keys::SEND_RATE_HZ);
        Self {
            port: read(keys::PORT) as u16,
            timeout_us: read(keys::TIMEOUT_S) * 1_000_000,
            max_players: read(keys::MAX_PLAYERS) as usize,
            max_per_address: read(keys::MAX_PER_ADDRESS) as usize,
            send_interval_us: 1_000_000 / send_hz,
            bytes_per_s: read(keys::BUDGET_KB) * 1024,
            burst_bytes: read(keys::BURST_KB) * 1024,
            radius: read(keys::RADIUS_M) as f32,
            margin: read(keys::MARGIN_M) as f32,
            max_entities: match read(keys::MAX_ENTITIES) {
                0 => usize::MAX,
                n => n as usize,
            },
            free_view: engine_state::settings::global_config()
                .get(keys::NS, keys::OWNER, keys::FREE_VIEW)
                .ok()
                .and_then(|value| value.as_bool().ok())
                .unwrap_or(true),
            position_step: read(keys::POSITION_STEP_MM) as f64 / 1000.0,
            cell_size: read(keys::CELL_M) as f64,
            look_back: (read(keys::LAG_COMPENSATION_MS) * send_hz) as f64 / 1000.0,
        }
    }
}

/// Position, rotation (degrees) and scale.
pub(crate) type Lanes = [f64; 9];

pub(crate) fn lanes_of(t: &pulsar_scene_model::TransformValue) -> Lanes {
    let [px, py, pz] = t.position;
    let [rx, ry, rz] = t.rotation.map(f64::from);
    let [sx, sy, sz] = t.scale.map(f64::from);
    [px, py, pz, rx, ry, rz, sx, sy, sz]
}

pub(crate) fn transform_of(l: &Lanes) -> pulsar_scene_model::TransformValue {
    pulsar_scene_model::TransformValue {
        position: [l[0], l[1], l[2]],
        rotation: [l[3] as f32, l[4] as f32, l[5] as f32],
        scale: [l[6] as f32, l[7] as f32, l[8] as f32],
    }
}

/// What a scale is rounded to.
const SCALE_STEP: f64 = 1.0 / 4096.0;

/// How a transform is rounded: position, rotation, scale.
fn steps(position_step: f64) -> [Number; 9] {
    let mut steps = [Number::steps(position_step); 9];
    steps[3..6].fill(Number::degrees(360.0 / 65536.0));
    steps[6..].fill(Number::steps(SCALE_STEP));
    steps
}

/// How a transform is rounded, given the server's position step.
pub(crate) fn schema(position_step: f64) -> Arc<Schema> {
    let lanes = steps(position_step).map(|Number { step, wrap }| Lane { step, wrap });
    Schema::new(lanes.to_vec())
}

/// What both ends build from the server's settings.
pub(crate) fn layout(position_step: f64, cell_size: f64) -> Layout {
    let rest = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    Layout::new(cell_size, &steps(position_step), 0, &rest)
}

/// What the grid calls the object with this number. One server counts them:
/// that of the world, or the gateway the player is at.
pub(crate) fn id_of(net: u32) -> NetId {
    NetId::new(0, net.into())
}

/// The number of the object that the grid calls `id`.
pub(crate) fn number_of(id: NetId) -> u32 {
    id.object() as u32
}

/// The connection a game is to have when its network is to be worse than it
/// is (testing); `None` for the real one.
pub fn simulated_link(latency_ms: u16, loss_pct: u8) -> Option<LinkQuality> {
    (latency_ms > 0 || loss_pct > 0).then(|| LinkQuality {
        latency: Duration::from_millis(latency_ms.into()),
        loss: f64::from(loss_pct.min(100)) / 100.0,
        ..LinkQuality::default()
    })
}

enum Side {
    Server {
        server: Box<server::Server>,
        dedicated: bool,
    },
    /// A client that the server has not answered; the game here goes on.
    Joining(Box<client::Client>),
    Client(Box<client::Client>),
}

/// A game's network session; the tick loop pumps it.
pub struct NetSession {
    side: Side,
    started: Instant,
    /// What scripts were told of it.
    told: session::Told,
    /// The level played here when the server took this player: what leaving
    /// goes back to while the server's level is still on its way.
    was_playing: Option<String>,
    /// The part of a session service in it, if it has one.
    online: Option<online::Online>,
}

impl NetSession {
    /// What players join this game with who don't know its address.
    fn hosting_code(&self) -> Option<&str> {
        let hosts = matches!(self.side, Side::Server { .. });
        self.online.as_ref().filter(|_| hosts)?.code()
    }

    /// The objects this server tells players of.
    pub(crate) fn told_of(&self) -> impl Iterator<Item = Entity> + '_ {
        let server = match &self.side {
            Side::Server { server, .. } => Some(server),
            Side::Client(_) | Side::Joining(_) => None,
        };
        server.into_iter().flat_map(|it| it.objects.keys().copied())
    }

    /// The zone that has what `copy` is a copy of.
    pub(crate) fn zone_of_copy(&self, copy: Entity) -> Option<Zone> {
        match &self.side {
            Side::Server { server, .. } => server.across.as_ref()?.whose(copy),
            Side::Client(_) | Side::Joining(_) => None,
        }
    }

    /// The borders between the zones of the world are those of `map` now.
    pub(crate) fn set_zone_map(
        &mut self,
        map: &Arc<ZoneMap>,
        world: &mut World,
        driver: &mut ScriptDriver,
    ) {
        if let Side::Server { server, .. } = &mut self.side {
            server.set_zone_map(map, world, driver);
        }
    }
}

/// A socket to reach the server at `address` with, and where that is.
#[cfg(not(target_arch = "wasm32"))]
fn way_to(address: &str) -> Result<(std::net::UdpSocket, SocketAddr), String> {
    use std::net::ToSocketAddrs;
    let server = address
        .to_socket_addrs()
        .map_err(|e| format!("`{address}`: {e}"))?
        .next()
        .ok_or_else(|| format!("`{address}` has no address"))?;
    let local: SocketAddr = if server.is_ipv4() {
        ([0, 0, 0, 0], 0).into()
    } else {
        ([0u16; 8], 0).into()
    };
    let socket = pulsar_net::game::bind(local).map_err(|e| format!("Cannot open a socket: {e}"))?;
    Ok((socket, server))
}

/// The same in a browser, which finds the server itself.
#[cfg(target_arch = "wasm32")]
fn way_to(address: &str) -> Result<(pulsar_net::game::page::Socket, SocketAddr), String> {
    use pulsar_net::game::page;
    let socket = page::Socket::open(address).map_err(|error| error.to_string())?;
    Ok((socket, page::SERVER))
}

impl TickLoop {
    /// Become a listen server on `address`. Returns the address bound.
    pub fn host(
        &mut self,
        address: SocketAddr,
        password: Option<&str>,
    ) -> Result<SocketAddr, String> {
        self.host_in(address, password, "")
    }

    /// The same, about to start `level`.
    fn host_in(
        &mut self,
        address: SocketAddr,
        password: Option<&str>,
        level: &str,
    ) -> Result<SocketAddr, String> {
        let identity = self.player_key()?.identity();
        let bound = self.open_server(address, password, NetSettings::load(), (level, false))?;
        let mut store = self.scene_store.write_traced();
        pulsar_class::replication::set_identity(&mut store.world, 0, Some(identity));
        Ok(bound)
    }

    /// Become a dedicated server on `address`, for `max_players` (`None`: the
    /// project's number). Call after scripting is enabled and before the first
    /// level: nobody plays here, so no player is spawned. Returns the address
    /// bound.
    pub fn serve(
        &mut self,
        address: SocketAddr,
        password: Option<&str>,
        max_players: Option<usize>,
    ) -> Result<SocketAddr, String> {
        let mut settings = NetSettings::load();
        if let Some(max_players) = max_players {
            settings.max_players = max_players;
        }
        let bound = self.open_server(address, password, settings, ("", true))?;
        if let Some(driver) = &self.scripts {
            driver
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .set_local_player(false);
        }
        Ok(bound)
    }

    /// Keep the players that this server does not let in in `file`, instead of
    /// beside the saves. Call it before the session begins.
    pub fn set_refused_players(&mut self, file: impl Into<std::path::PathBuf>) {
        self.refused = Some(file.into());
    }

    fn refused_players(&self) -> Result<RefusedPlayers, String> {
        match self.refused.clone().or_else(|| self.refused_players_file()) {
            Some(file) => RefusedPlayers::open(file),
            // No content yet, so no place.
            None => Ok(RefusedPlayers::default()),
        }
    }

    /// Do as whoever runs this server says of its players.
    pub(crate) fn obey_host(&mut self, command: door::Command) -> Result<String, String> {
        match self.net.as_deref().map(|net| &net.side) {
            Some(Side::Server { server, .. }) if !server.zone => {
                door::Door::obey(&**server, command)
            }
            Some(Side::Server { .. }) => Err("Players join this world at its gateways".into()),
            _ => Err("This game has no players of other machines: it is not the server".into()),
        }
    }

    /// The player `player` leaves this server's game, and with `for_good` is not
    /// let in again: what scripts ask for. In a world in zones their gateway
    /// does it.
    pub fn remove_player(
        &mut self,
        player: pulsar_class::replication::PlayerId,
        reason: &str,
        for_good: bool,
    ) -> Result<(), String> {
        match self.net.as_deref_mut().map(|net| &mut net.side) {
            Some(Side::Server { server, .. }) => server.remove(player, reason, for_good),
            _ => Err("Only the server of a multiplayer game removes a player".into()),
        }
    }

    fn open_server(
        &mut self,
        address: SocketAddr,
        password: Option<&str>,
        settings: NetSettings,
        (level, dedicated): (&str, bool),
    ) -> Result<SocketAddr, String> {
        let socket = pulsar_net::game::bind(address)
            .map_err(|e| format!("Cannot listen on {address}: {e}"))?;
        let bound = socket.local_addr().map_err(|e| e.to_string())?;
        let game = (level, settings.max_players);
        let (way, online) = self.announce(socket, game, (password.is_some(), dedicated))?;
        let host = pulsar_net::game::Host::new(way, password, settings.timeout_us)
            .map_err(|e| e.to_string())?;
        let started = pulsar_net::clock::now();
        let refused = Arc::new(self.refused_players()?);
        let about = status::ServerStatus::here(settings.max_players, password.is_some());
        let mut server = server::Server::new(host, settings, started, refused, about)
            .map_err(|e| format!("Cannot start the network thread: {e}"))?;
        server.someone_plays = !dedicated;
        if let Some(driver) = &self.scripts {
            let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
            driver.set_networked();
        }
        self.net = Some(Box::new(NetSession {
            side: Side::Server {
                server: Box::new(server),
                dedicated,
            },
            started,
            told: session::Told::Nothing,
            was_playing: None,
            online,
        }));
        tracing::info!(%bound, "Listening for players");
        Ok(bound)
    }

    /// Join the server at `address` (`host:port`; in a browser also
    /// `host:port#hash`, `pulsar_net::game::page`), or the game that a session
    /// service has at this address ([`Self::join_code`]). Call after scripting is
    /// enabled and before the first level: a client spawns no game mode and
    /// loads the server's level.
    pub fn connect(&mut self, address: &str, password: Option<&str>) -> Result<(), String> {
        self.join(address, password, None)
    }

    /// [`Self::connect`] over a worse network than there is, to see how the
    /// game plays on it.
    pub fn connect_over(
        &mut self,
        address: &str,
        password: Option<&str>,
        link: LinkQuality,
    ) -> Result<(), String> {
        self.join(address, password, Some(link))
    }

    fn join(
        &mut self,
        address: &str,
        password: Option<&str>,
        link: Option<LinkQuality>,
    ) -> Result<(), String> {
        let (client, online) = self
            .open_client(address, password, link)
            .map_err(|(_, why)| why)?;
        if let Some(driver) = &self.scripts {
            let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
            driver.set_authority(false);
            driver.set_networked();
        }
        pulsar_class::replication::mirror_server(&mut self.scene_store.write_traced().world, 0);
        self.net = Some(Box::new(NetSession {
            side: Side::Client(Box::new(client)),
            started: pulsar_net::clock::now(),
            told: session::Told::Nothing,
            was_playing: None,
            online,
        }));
        tracing::info!(server = address, "Joining");
        Ok(())
    }

    /// A connection to the server at `address`, which changes nothing here.
    fn open_client(
        &mut self,
        address: &str,
        password: Option<&str>,
        link: Option<LinkQuality>,
    ) -> Result<(client::Client, Option<online::Online>), (FailureKind, String)> {
        use FailureKind::{Address, Identity, Service, Setup};
        let settings = NetSettings::load();
        let (socket, server, online) = match self.way_through_service(address) {
            Some(found) => {
                let (way, host, online) = found.map_err(|why| (Service, why))?;
                (online::over(way, link), host, Some(online))
            }
            None => {
                let (socket, server) = way_to(address).map_err(|why| (Address, why))?;
                (online::over(socket, link), server, None)
            }
        };
        let connection =
            pulsar_net::game::Client::new(socket, server, password, settings.timeout_us)
                .map_err(|e| (Setup, e.to_string()))?;
        let key = self.player_key().map_err(|why| (Identity, why))?;
        Ok((client::Client::new(connection, key), online))
    }

    /// Host or join when the game starts ([`Self::start_net`]).
    pub fn set_net_launch(&mut self, launch: NetLaunch) {
        self.net_launch = Some(launch);
    }

    /// Carry out [`Self::set_net_launch`], once the project's settings are
    /// loaded. A failure is logged and the game runs alone.
    pub(crate) fn start_net(&mut self) {
        let result = match self.net_launch.take() {
            None => return,
            Some(NetLaunch::Listen { port, password }) => {
                let port = port.unwrap_or_else(|| NetSettings::load().port);
                self.host(([0, 0, 0, 0], port).into(), password.as_deref())
                    .map(drop)
            }
            Some(NetLaunch::Serve { port, password }) => {
                let port = port.unwrap_or_else(|| NetSettings::load().port);
                self.serve(([0, 0, 0, 0], port).into(), password.as_deref(), None)
                    .map(drop)
            }
            Some(NetLaunch::Connect {
                server,
                password,
                latency_ms,
                loss_pct,
            }) => match simulated_link(latency_ms, loss_pct) {
                Some(link) => self.connect_over(&server, password.as_deref(), link),
                None => self.connect(&server, password.as_deref()),
            },
        };
        if let Err(error) = result {
            tracing::error!("{error}");
        }
    }

    /// This game's part in a session.
    pub fn net_role(&self) -> NetRole {
        match self.net.as_ref().map(|net| &net.side) {
            None | Some(Side::Joining(_)) => NetRole::Standalone,
            Some(Side::Server {
                dedicated: true, ..
            }) => NetRole::DedicatedServer,
            Some(Side::Server { .. }) => NetRole::ListenServer,
            Some(Side::Client(_)) => NetRole::Client,
        }
    }

    /// Who is connected and how much is replicated.
    pub fn net_status(&self) -> NetStatus {
        let (peers, objects) = match self.net.as_ref().map(|net| &net.side) {
            None | Some(Side::Joining(_)) => (0, 0),
            Some(Side::Server { server, .. }) => server.counts(),
            Some(Side::Client(client)) => client.counts(),
        };
        let corrections = match self.net.as_ref().map(|net| &net.side) {
            Some(Side::Client(client)) => client.corrections(),
            _ => 0,
        };
        NetStatus {
            role: self.net_role(),
            peers,
            objects,
            corrections,
        }
    }

    /// What serving players costs (`None` when this game is not a server).
    pub fn server_stats(&self) -> Option<ServerStats> {
        match self.net.as_ref().map(|net| &net.side) {
            Some(Side::Server { server, .. }) => Some(server.stats()),
            _ => None,
        }
    }

    /// What each player's connection has to carry, as of the latest send
    /// (empty when this game is not a server).
    pub fn server_player_loads(&self) -> Vec<PlayerLoad> {
        match self.net.as_ref().map(|net| &net.side) {
            Some(Side::Server { server, .. }) => server.player_loads(),
            _ => Vec::new(),
        }
    }

    /// Replicate `entity` (server): clients it is relevant to get it, its
    /// moves and its destruction.
    pub fn replicate(&mut self, entity: pulsar_scenedb::Entity) {
        let scene = self.scene_store.clone();
        let mut store = scene.write_traced();
        if !store.world.is_alive(entity) {
            return;
        }
        let mut entity = entity;
        if let Some(id) = SceneWorldExt::stable_id_of(&store.world, entity).map(str::to_owned) {
            self.keep_from_streaming(&mut store.world, &id);
            // Another entity, if its layer was unloaded.
            let Some(kept) = store.world.entity_for(&id) else {
                return;
            };
            entity = kept;
        }
        store.world.insert(entity, Replicated);
    }

    /// The tick's network step. While a level is loading (`loading`) the
    /// connections are only kept alive.
    pub(crate) fn run_net(&mut self, loading: bool) {
        self.follow_services();
        self.follow_question();
        let Some(mut net) = self.net.take() else {
            return;
        };
        profiling::profile_scope!("TickLoop::net");
        let now = pulsar_net::clock::micros_since(net.started);
        match &mut net.side {
            Side::Server { server, .. } => server.tick(self, now, loading),
            Side::Client(client) => client.tick(self, now, loading),
            Side::Joining(_) => {}
        }
        self.net = self.follow_session(net, now, loading);
        self.note_session();
    }

    /// The frames went on: what a server moves on them goes along.
    pub(crate) fn mirrored_go_along(&mut self) {
        let Some(mut net) = self.net.take() else {
            return;
        };
        if let Side::Client(client) = &mut net.side {
            client.go_along(self);
        }
        self.net = Some(net);
    }

    /// Tell the other side this one is leaving.
    pub(crate) fn end_net(&mut self) {
        let Some(mut net) = self.net.take() else {
            return;
        };
        let now = pulsar_net::clock::micros_since(net.started);
        match &mut net.side {
            Side::Server { server, .. } => server.close(),
            Side::Client(client) | Side::Joining(client) => client.close(now),
        }
    }
}

#[cfg(test)]
mod secret_tests {
    use super::NetLaunch;

    #[test]
    fn printing_how_to_join_shows_no_password() {
        let launches = [
            NetLaunch::Listen {
                port: Some(7000),
                password: Some("let-me-in".into()),
            },
            NetLaunch::Serve {
                port: None,
                password: Some("let-me-in".into()),
            },
            NetLaunch::Connect {
                server: "localhost:7000".into(),
                password: Some("let-me-in".into()),
                latency_ms: 0,
                loss_pct: 0,
            },
        ];
        let printed = format!("{launches:?}");
        assert!(!printed.contains("let-me-in"), "{printed}");
        assert!(printed.contains("localhost:7000"), "{printed}");
    }
}
