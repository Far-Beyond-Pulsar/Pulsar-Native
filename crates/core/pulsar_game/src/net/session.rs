//! Sessions a game starts and ends while it runs: the `session::` nodes
//! (`scripting::session_natives`) and Play-in-Editor.
//!
//! Hosting starts a fresh level, so that the server has seen everything that
//! happened in it. Joining leaves the game as it is until the server answers;
//! then the level here ends and the server's loads. Leaving a session goes
//! back to a game without a network. `SessionStarted` and `SessionEnded` say
//! how it went.

use engine_backend::scene::lock::SceneLockExt as _;
use pulsar_events::builtin::{JoinCodeChanged, SessionEnded, SessionStarted};
use pulsar_events::gamma::Channel;
use pulsar_net::link_sim::LinkQuality;
use pulsar_net::relay::{Code, State};
use pulsar_scenedb::World;

use super::{NetSession, NetSettings, Side};
use crate::tick::TickLoop;

/// Why a second session is refused.
const BUSY: &str = "A session is already running: leave it first";

/// What a session is doing, for scripts to ask: a component of an entity of
/// its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Standing {
    pub state: SessionState,
    /// Players of other machines that have joined (server).
    pub remote_players: usize,
    /// What players in other homes join with (server).
    pub code: Option<Code>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionState {
    /// No network.
    #[default]
    Offline,
    /// The server, with or without a player of its own.
    Hosting,
    /// Waiting for a server to answer.
    Joining,
    /// A player on someone else's server.
    Joined,
    /// The server is gone; leave to go on alone.
    Lost,
}

impl SessionState {
    /// The word `session::state` gives.
    pub fn word(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::Hosting => "hosting",
            Self::Joining => "joining",
            Self::Joined => "joined",
            Self::Lost => "lost",
        }
    }
}

/// What scripts were last told of a session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Told {
    #[default]
    Nothing,
    Started,
    Ended,
}

/// What `world` last heard of the session.
pub fn standing(world: &World) -> Standing {
    world.query::<&Standing>().next().map_or(
        Standing {
            state: SessionState::Offline,
            remote_players: 0,
            code: None,
        },
        |(_, standing)| *standing,
    )
}

impl TickLoop {
    /// Host on `port` (0: the project's) and start `level` over (empty: the
    /// level being played).
    pub fn host_session(&mut self, port: u16, password: &str, level: &str) {
        if self.net.is_some() {
            return self.session_started(true, BUSY.to_owned());
        }
        let port = if port == 0 {
            NetSettings::load().port
        } else {
            port
        };
        let password = (!password.is_empty()).then_some(password);
        match self.host(([0, 0, 0, 0], port).into(), password) {
            Ok(_) => {
                if let Some(net) = &mut self.net {
                    net.told = Told::Started;
                }
                self.load_or_restart(level);
                self.session_started(true, String::new());
            }
            Err(error) => {
                tracing::error!("{error}");
                self.session_started(true, error);
            }
        }
        self.note_session();
    }

    /// Ask the server at `address` (`host:port` or a join code) to take this
    /// player, over
    /// `link` when the network is to be worse than it is. The game goes on as
    /// it is until the server answers.
    pub fn join_session(&mut self, address: &str, password: &str, link: Option<LinkQuality>) {
        if self.net.is_some() {
            return self.session_started(false, BUSY.to_owned());
        }
        let password = (!password.is_empty()).then_some(password);
        match self.open_client(address, password, link) {
            Ok((client, online)) => {
                self.net = Some(Box::new(NetSession {
                    side: Side::Joining(Box::new(client)),
                    started: crate::clock::Instant::now(),
                    told: Told::Nothing,
                    was_playing: None,
                    online,
                }));
                tracing::info!(server = address, "Joining");
            }
            Err(error) => {
                tracing::error!("{error}");
                self.session_started(false, error);
            }
        }
        self.note_session();
    }

    /// End the session and go on alone in `level`. With an empty `level` the
    /// level being played starts over, except after a join that was not
    /// answered yet, which changed nothing.
    pub fn leave_session(&mut self, level: &str) {
        let Some(net) = self.net.take() else {
            tracing::warn!("Leave Session: there is no session");
            if !level.is_empty() {
                self.request_level(level);
            }
            return;
        };
        let now = net.started.elapsed().as_micros() as u64;
        let told = net.told;
        match net.side {
            Side::Joining(mut client) => {
                client.close(now);
                if !level.is_empty() {
                    self.request_level(level);
                }
            }
            Side::Server { mut server, .. } => {
                if let Some(driver) = &self.scripts {
                    let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
                    server.part_all(&mut driver);
                    driver.set_alone();
                    driver.set_local_player(true);
                }
                server.close();
                self.load_or_restart(level);
            }
            Side::Client(mut client) => {
                client.close(now);
                let level = match level {
                    "" => self.current_level().map(str::to_owned).or(net.was_playing),
                    level => Some(level.to_owned()),
                };
                // The server's world goes at once: nothing of it is to be
                // simulated here.
                self.cancel_level_requests();
                self.end_level();
                if let Some(driver) = &self.scripts {
                    let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
                    driver.unmirror_all();
                    driver.set_authority(true);
                    driver.set_local_player_id(0);
                    driver.set_alone();
                }
                pulsar_class::replication::decide_here(&mut self.scene_store.write_traced().world);
                if let Some(level) = level {
                    self.request_level(level);
                }
            }
        }
        if told == Told::Started {
            self.session_ended(String::new());
        }
        self.note_session();
    }

    /// Load `level`, or start the one being played over.
    fn load_or_restart(&mut self, level: &str) {
        let level = match level {
            "" => self.current_level().map(str::to_owned),
            level => Some(level.to_owned()),
        };
        if let Some(level) = level {
            self.request_level(level);
        }
    }

    /// The part of a tick's network step that is about the session itself.
    /// Returns the session that goes on, if one does.
    pub(super) fn follow_session(
        &mut self,
        mut net: Box<NetSession>,
        now: u64,
        loading: bool,
    ) -> Option<Box<NetSession>> {
        self.follow_relay(&mut net);
        match &mut net.side {
            Side::Server { .. } => Some(net),
            Side::Joining(client) => {
                // A level on its way in is let to arrive first.
                if loading {
                    client.wait(now);
                    return Some(net);
                }
                match client.poll_join(now) {
                    None => Some(net),
                    Some(Err(error)) => {
                        tracing::error!("{error}");
                        self.session_started(false, error);
                        None
                    }
                    Some(Ok(())) => Some(self.join_answered(*net)),
                }
            }
            Side::Client(client) => {
                if let Some(reason) = client.gone().map(str::to_owned) {
                    match net.told {
                        Told::Nothing => self.session_started(false, reason),
                        Told::Started => self.session_ended(reason),
                        Told::Ended => {}
                    }
                    net.told = Told::Ended;
                } else if net.told == Told::Nothing && client.counts().0 > 0 {
                    net.told = Told::Started;
                    self.session_started(false, String::new());
                }
                Some(net)
            }
        }
    }

    /// Say what the relay has done since the last tick, or could not.
    fn follow_relay(&mut self, net: &mut NetSession) {
        let Some(news) = net.online.as_mut().and_then(|online| online.news()) else {
            return;
        };
        match &mut net.side {
            Side::Server { .. } => {
                let (code, error) = match news {
                    State::Asking => return,
                    State::Ready(code) => {
                        tracing::info!(%code, "Players in other homes join with this code");
                        (code.to_string(), String::new())
                    }
                    State::Failed(error) => {
                        tracing::warn!("There is no join code: {error}");
                        (String::new(), error.clone())
                    }
                };
                self.events
                    .publish(Channel::Global, JoinCodeChanged { code, error });
            }
            Side::Joining(client) | Side::Client(client) => {
                if let State::Failed(error) = news {
                    client.give_up(error);
                }
            }
        }
    }

    /// The server took this player: the connection is the session now.
    fn join_answered(&mut self, net: NetSession) -> Box<NetSession> {
        let mut was_playing = net.was_playing;
        let side = match net.side {
            Side::Joining(client) => {
                was_playing = self.current_level().map(str::to_owned);
                self.enter_server();
                self.session_started(false, String::new());
                Side::Client(client)
            }
            other => other,
        };
        Box::new(NetSession {
            side,
            started: net.started,
            told: Told::Started,
            was_playing,
            online: net.online,
        })
    }

    /// The server took this player: end the level here and follow the
    /// server's from now on.
    fn enter_server(&mut self) {
        if self.current_level().is_some() {
            self.end_level();
        }
        if let Some(driver) = &self.scripts {
            let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
            driver.set_authority(false);
            driver.set_networked();
        }
        pulsar_class::replication::mirror_server(&mut self.scene_store.write_traced().world, 0);
    }

    /// Keep [`Standing`] as things are.
    pub(super) fn note_session(&mut self) {
        let standing_now = match self.net.as_deref() {
            None => Standing {
                state: SessionState::Offline,
                remote_players: 0,
                code: None,
            },
            Some(net) => match &net.side {
                Side::Server { server, .. } => Standing {
                    state: SessionState::Hosting,
                    remote_players: server.counts().0,
                    code: net.hosting_code(),
                },
                Side::Joining(_) => Standing {
                    state: SessionState::Joining,
                    remote_players: 0,
                    code: None,
                },
                Side::Client(client) => Standing {
                    state: match client.gone() {
                        Some(_) => SessionState::Lost,
                        None => SessionState::Joined,
                    },
                    remote_players: 0,
                    code: None,
                },
            },
        };
        {
            let store = self.scene_store.read_traced();
            if standing(&store.world) == standing_now {
                return;
            }
        }
        let mut store = self.scene_store.write_traced();
        let at = store.world.query::<&Standing>().next().map(|(at, _)| at);
        let at = at.unwrap_or_else(|| store.world.spawn());
        store.world.insert(at, standing_now);
    }

    fn session_started(&mut self, hosting: bool, error: String) {
        self.events
            .publish(Channel::Global, SessionStarted { hosting, error });
    }

    fn session_ended(&mut self, reason: String) {
        self.events
            .publish(Channel::Global, SessionEnded { reason });
    }
}
