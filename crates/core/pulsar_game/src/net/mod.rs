//! Multiplayer in a game: one server holds the world, clients mirror it
//! (`.agents/MULTIPLAYER_GAME_PLAN.md`, phase M3).
//!
//! A listen server is a game that [`host`](TickLoop::host)s and plays; a
//! client [`connect`](TickLoop::connect)s. Objects the server marks
//! [`Replicated`] ([`TickLoop::replicate`]) are spawned, moved and destroyed
//! on every client they are relevant to. Level-placed objects are matched by
//! their stable id. Nothing else replicates yet.

mod bot;
mod client;
mod protocol;
mod remote;
mod server;

pub use bot::{Bot, Seen};

use engine_backend::scene::lock::SceneLockExt as _;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use pulsar_settings::project::multiplayer as keys;
use pulsar_state_sync::{GroupSpec, Lane, Reliability, Schema, SessionConfig};

use crate::tick::TickLoop;

/// Marks an object the server replicates to clients.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Replicated;

/// This game's part in a session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NetRole {
    /// No network.
    #[default]
    Standalone,
    /// The server, with a local player.
    ListenServer,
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetLaunch {
    /// Host on this port (`None`: the project's).
    Listen {
        port: Option<u16>,
        password: Option<String>,
    },
    /// Join the server at `host:port`.
    Connect {
        server: String,
        password: Option<String>,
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
}

/// What the server's network step cost, and what it sent so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServerStats {
    /// Sends so far: one goes to every player when something is due.
    pub sends: u32,
    /// The latest tick's step, part by part.
    pub times: StepTimes,
    /// The socket's totals.
    pub traffic: pulsar_net::game::Traffic,
}

/// Where the time of one network step of the server went.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StepTimes {
    /// Reading datagrams, and taking in players who join.
    pub receive: Duration,
    /// Finding what changed in the world and copying it for every player.
    pub capture: Duration,
    /// Deciding which objects each player is told about.
    pub interest: Duration,
    /// Building, sealing and sending every player's state.
    pub state: Duration,
    /// Sending reliable messages, repeats and keepalives.
    pub reliable: Duration,
}

impl StepTimes {
    /// The whole step.
    pub fn total(&self) -> Duration {
        self.receive + self.capture + self.interest + self.state + self.reliable
    }
}

/// The project's `project.multiplayer` settings.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NetSettings {
    pub port: u16,
    pub timeout_us: u64,
    pub max_players: usize,
    pub send_interval_us: u64,
    pub bytes_per_s: u64,
    pub burst_bytes: u64,
    pub radius: f32,
    pub margin: f32,
    pub max_entities: usize,
    pub position_step: f64,
}

impl NetSettings {
    pub fn load() -> Self {
        let config = engine_state::settings::global_config();
        let read = |(key, _, _, _, default, min, max): (&str, &str, &str, &str, i64, i64, i64)| {
            config
                .get(keys::NS, keys::OWNER, key)
                .ok()
                .and_then(|value| value.as_int().ok())
                .unwrap_or(default)
                .clamp(min, max) as u64
        };
        Self {
            port: read(keys::PORT) as u16,
            timeout_us: read(keys::TIMEOUT_S) * 1_000_000,
            max_players: read(keys::MAX_PLAYERS) as usize,
            send_interval_us: 1_000_000 / read(keys::SEND_RATE_HZ),
            bytes_per_s: read(keys::BUDGET_KB) * 1024,
            burst_bytes: read(keys::BURST_KB) * 1024,
            radius: read(keys::RADIUS_M) as f32,
            margin: read(keys::MARGIN_M) as f32,
            max_entities: match read(keys::MAX_ENTITIES) {
                0 => usize::MAX,
                n => n as usize,
            },
            position_step: read(keys::POSITION_STEP_MM) as f64 / 1000.0,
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

/// The one state group: transforms. Both ends build it from the server's step.
pub(crate) fn session_config(position_step: f64) -> SessionConfig {
    let mut lanes = vec![Lane::linear(position_step); 3];
    lanes.extend([Lane::angle_degrees(360.0 / 65536.0); 3]);
    lanes.extend([Lane::linear(1.0 / 4096.0); 3]);
    let mut group = GroupSpec::new("transform", Schema::new(lanes), Reliability::Reliable);
    group.resend_us = 100_000;
    let mut config = SessionConfig::new(vec![group]);
    config.mtu = pulsar_net::game::MAX_STATE;
    config
}

enum Side {
    Server(server::Server),
    Client(Box<client::Client>),
}

/// A game's network session; the tick loop pumps it.
pub struct NetSession {
    side: Side,
    started: Instant,
}

fn resolve(address: &str) -> Result<SocketAddr, String> {
    use std::net::ToSocketAddrs;
    address
        .to_socket_addrs()
        .map_err(|e| format!("`{address}`: {e}"))?
        .next()
        .ok_or_else(|| format!("`{address}` has no address"))
}

impl TickLoop {
    /// Become a listen server on `address`. Returns the address bound.
    pub fn host(
        &mut self,
        address: SocketAddr,
        password: Option<&str>,
    ) -> Result<SocketAddr, String> {
        let settings = NetSettings::load();
        let socket = pulsar_net::game::bind(address)
            .map_err(|e| format!("Cannot listen on {address}: {e}"))?;
        let bound = socket.local_addr().map_err(|e| e.to_string())?;
        let host = pulsar_net::game::Host::new(Box::new(socket), password, settings.timeout_us);
        self.net = Some(Box::new(NetSession {
            side: Side::Server(server::Server::new(host, settings)),
            started: Instant::now(),
        }));
        tracing::info!(%bound, "Listening for players");
        Ok(bound)
    }

    /// Join the server at `address` (`host:port`). Call after scripting is
    /// enabled and before the first level: a client spawns no game mode and
    /// loads the server's level.
    pub fn connect(&mut self, address: &str, password: Option<&str>) -> Result<(), String> {
        let server = resolve(address)?;
        let settings = NetSettings::load();
        let local: SocketAddr = if server.is_ipv4() {
            ([0, 0, 0, 0], 0).into()
        } else {
            ([0u16; 8], 0).into()
        };
        let socket =
            pulsar_net::game::bind(local).map_err(|e| format!("Cannot open a socket: {e}"))?;
        let connection =
            pulsar_net::game::Client::new(Box::new(socket), server, password, settings.timeout_us)?;
        if let Some(driver) = &self.scripts {
            driver
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .set_authority(false);
        }
        self.net = Some(Box::new(NetSession {
            side: Side::Client(Box::new(client::Client::new(connection))),
            started: Instant::now(),
        }));
        tracing::info!(%server, "Joining");
        Ok(())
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
            Some(NetLaunch::Connect { server, password }) => {
                self.connect(&server, password.as_deref())
            }
        };
        if let Err(error) = result {
            tracing::error!("{error}");
        }
    }

    /// This game's part in a session.
    pub fn net_role(&self) -> NetRole {
        match self.net.as_ref().map(|net| &net.side) {
            None => NetRole::Standalone,
            Some(Side::Server(_)) => NetRole::ListenServer,
            Some(Side::Client(_)) => NetRole::Client,
        }
    }

    /// Who is connected and how much is replicated.
    pub fn net_status(&self) -> NetStatus {
        let (peers, objects) = match self.net.as_ref().map(|net| &net.side) {
            None => (0, 0),
            Some(Side::Server(server)) => server.counts(),
            Some(Side::Client(client)) => client.counts(),
        };
        NetStatus {
            role: self.net_role(),
            peers,
            objects,
        }
    }

    /// What serving players costs (`None` when this game is not a server).
    pub fn server_stats(&self) -> Option<ServerStats> {
        match self.net.as_ref().map(|net| &net.side) {
            Some(Side::Server(server)) => Some(server.stats()),
            _ => None,
        }
    }

    /// Replicate `entity` (server): clients it is relevant to get it, its
    /// moves and its destruction.
    pub fn replicate(&mut self, entity: pulsar_scenedb::Entity) {
        let mut store = self.scene_store.write_traced();
        if store.world.is_alive(entity) {
            store.world.insert(entity, Replicated);
        }
    }

    /// The tick's network step. While a level is loading (`loading`) the
    /// connections are only kept alive.
    pub(crate) fn run_net(&mut self, loading: bool) {
        let Some(mut net) = self.net.take() else {
            return;
        };
        profiling::profile_scope!("TickLoop::net");
        let now = net.started.elapsed().as_micros() as u64;
        match &mut net.side {
            Side::Server(server) => server.tick(self, now, loading),
            Side::Client(client) => client.tick(self, now, loading),
        }
        self.net = Some(net);
    }

    /// Tell the other side this one is leaving.
    pub(crate) fn end_net(&mut self) {
        let Some(mut net) = self.net.take() else {
            return;
        };
        let now = net.started.elapsed().as_micros() as u64;
        match &mut net.side {
            Side::Server(server) => server.close(now),
            Side::Client(client) => client.close(now),
        }
    }
}
