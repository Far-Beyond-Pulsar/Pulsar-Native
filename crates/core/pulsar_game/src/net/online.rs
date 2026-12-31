//! The part of a session service in this game's sessions (`pulsar_sessions`):
//! a store's lobbies, a relay with codes. A plugin brings it, and nothing here
//! knows which it is. Without one, players join by address.
//!
//! Which service is the project's setting `project.multiplayer` /
//! `session_service`, or `--session-service`.

use std::net::{SocketAddr, UdpSocket};
use std::sync::mpsc::TryRecvError;

use engine_backend::scene::lock::SceneLockExt as _;
use pulsar_events::builtin::{GamesFound, InvitationAccepted, JoinCodeChanged};
use pulsar_events::gamma::Channel;
use pulsar_net::link_sim::{LinkQuality, LinkSim};
use pulsar_net::udp::Datagrams;
use pulsar_scenedb::World;
use pulsar_sessions::{Found, GameId, Hosting, News, Search, Session, Visibility, NONE};
use pulsar_settings::project::multiplayer as keys;

use super::protocol::PROTOCOL;
use super::{NetSession, Side};
use crate::tick::TickLoop;

/// Most games a search brings.
const MOST_FOUND: usize = 100;

/// One of the project's multiplayer settings that is a text.
fn text(key: &str) -> String {
    let setting = engine_state::settings::global_config().get(keys::NS, keys::OWNER, key);
    let setting = setting.ok();
    setting
        .and_then(|value| Some(value.as_str().ok()?.trim().to_owned()))
        .unwrap_or_default()
}

fn visibility() -> Visibility {
    match text(keys::VISIBILITY).as_str() {
        keys::VISIBLE_TO_ALL => Visibility::Public,
        keys::INVITED => Visibility::InviteOnly,
        _ => Visibility::Friends,
    }
}

/// Which game this is: only the same can play together.
fn game_id() -> GameId {
    GameId {
        game: game_name(),
        version: PROTOCOL.to_string(),
    }
}

/// The project's name.
pub(super) fn game_name() -> String {
    pulsar_content::current()
        .map(|content| content.settings().name)
        .unwrap_or_default()
}

/// `way`, over a worse network if there is to be one.
pub(super) fn over(way: impl Datagrams + 'static, link: Option<LinkQuality>) -> Box<dyn Datagrams> {
    match link {
        None => Box::new(way),
        Some(link) => {
            let seed = uuid::Uuid::new_v4().as_u64_pair().0;
            Box::new(LinkSim::new(way, link, seed))
        }
    }
}

/// A service's part in a session, and what was said of it.
pub(super) struct Online {
    session: Box<dyn Session>,
    told: News,
    described: Option<(String, usize)>,
}

/// The part of a service that could not take one.
struct Absent(String);

impl Session for Absent {
    fn news(&mut self) -> News {
        News::Failed(self.0.clone())
    }

    fn invite(&mut self) -> Result<(), String> {
        Err(self.0.clone())
    }
}

impl Online {
    fn new(session: Box<dyn Session>) -> Self {
        Self {
            session,
            told: News::Asking,
            described: None,
        }
    }

    /// How it stands, when that is not what this said last.
    fn news(&mut self) -> Option<&News> {
        let news = self.session.news();
        if news == self.told {
            return None;
        }
        self.told = news;
        Some(&self.told)
    }

    /// What others join with.
    pub fn code(&self) -> Option<&str> {
        match &self.told {
            News::Ready(code) => Some(code),
            News::Asking | News::Failed(_) => None,
        }
    }
}

/// A search that a service has not answered yet.
pub(crate) type Searching = std::sync::mpsc::Receiver<Result<Vec<Found>, String>>;

/// What the last search found, for scripts to read: a component of an entity
/// of its own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FoundGames(pub Vec<Found>);

/// The game with this address among those that the last search found.
pub(crate) fn found<'w>(world: &'w World, address: &str) -> Option<&'w Found> {
    let mut games = world.query::<&FoundGames>();
    let (_, FoundGames(games)) = games.next()?;
    games.iter().find(|game| game.address == address)
}

impl TickLoop {
    /// Use the session service with this name for the sessions of this game
    /// instead of the project's: empty for the one that is ready, `none` for
    /// none.
    pub fn set_session_service(&mut self, name: String) {
        self.session_service = Some(name);
    }

    fn session_service(&self) -> String {
        let named = self.session_service.clone();
        named.unwrap_or_else(|| {
            let (key, ..) = keys::SESSION_SERVICE;
            text(key)
        })
    }

    /// Announce the game that players reach at `socket` with the service, if
    /// there is one. A service that does not work costs only itself.
    pub(super) fn announce(
        &self,
        socket: UdpSocket,
        (level, max_players): (&str, usize),
        (password, dedicated): (bool, bool),
    ) -> Result<(Box<dyn Datagrams>, Option<Online>), String> {
        let service = match pulsar_sessions::chosen(&self.session_service()) {
            Ok(None) => return Ok((Box::new(socket), None)),
            Ok(Some(service)) => service,
            Err(why) => return Ok((Box::new(socket), Some(Online::new(Box::new(Absent(why)))))),
        };
        let game = Hosting {
            id: game_id(),
            build: crate::standalone::game_version().to_owned(),
            bound: socket.local_addr().map_err(|e| e.to_string())?,
            level: level.to_owned(),
            max_players,
            password,
            dedicated,
            visibility: visibility(),
        };
        Ok(match service.service.host(socket, &game) {
            Ok(end) => {
                tracing::info!(
                    service = service.name,
                    "Players find this game with a service"
                );
                (end.way, Some(Online::new(end.session)))
            }
            Err(error) => {
                let why = format!("{}: {}", service.label, error.why);
                (
                    Box::new(error.socket),
                    Some(Online::new(Box::new(Absent(why)))),
                )
            }
        })
    }

    /// The way to the game at `address`, if that is a service's.
    pub(super) fn way_through_service(
        &self,
        address: &str,
    ) -> Option<Result<(Box<dyn Datagrams>, SocketAddr, Online), String>> {
        if self.session_service().eq_ignore_ascii_case(NONE) {
            return None;
        }
        let service = pulsar_sessions::service_of(address)?;
        Some(match service.service.join(address) {
            Ok((end, host)) => Ok((end.way, host, Online::new(end.session))),
            Err(why) => Err(format!("{}: {why}", service.label)),
        })
    }

    /// What players give to Join Game to join the game hosted here. `None`
    /// when this game does not host, has no session service, or the service
    /// has not answered.
    pub fn join_code(&self) -> Option<&str> {
        self.net.as_ref()?.hosting_code()
    }

    /// Look for games to join. The event `GamesFound` answers.
    pub fn find_sessions(&mut self) {
        let service = pulsar_sessions::chosen(&self.session_service());
        let service = service.and_then(|service| {
            service.ok_or_else(|| "This game has no session service".to_owned())
        });
        let search = Search {
            id: game_id(),
            most: MOST_FOUND,
        };
        let searching = service.and_then(|service| {
            let searching = service.service.find(&search);
            searching.map_err(|why| format!("{}: {why}", service.label))
        });
        match searching {
            Ok(searching) => self.searching = Some(searching),
            Err(why) => self.games_found(Err(why)),
        }
    }

    fn games_found(&mut self, found: Result<Vec<Found>, String>) {
        self.searching = None;
        let (mut found, error) = match found {
            Ok(found) => (found, String::new()),
            Err(error) => {
                tracing::warn!("No games found: {error}");
                (Vec::new(), error)
            }
        };
        found.truncate(MOST_FOUND);
        let count = found.len() as i64;
        {
            let mut store = self.scene_store.write_traced();
            let at = store.world.query::<&FoundGames>().next().map(|(at, _)| at);
            let at = at.unwrap_or_else(|| store.world.spawn());
            store.world.insert(at, FoundGames(found));
        }
        self.events
            .publish(Channel::Global, GamesFound { count, error });
    }

    /// Let the player choose whom to invite to this session.
    pub fn invite_friends(&mut self) {
        let online = self.net.as_mut().and_then(|net| net.online.as_mut());
        let invited = match online {
            Some(online) => online.session.invite(),
            None => Err("there is no session, or it has no service".to_owned()),
        };
        if let Err(why) = invited {
            tracing::warn!("Invite Friends: {why}");
        }
    }

    /// Hear of what services have for a game that is in a session or not.
    pub(super) fn follow_services(&mut self) {
        if let Some(searching) = &self.searching {
            match searching.try_recv() {
                Ok(found) => self.games_found(found),
                Err(TryRecvError::Disconnected) => {
                    self.games_found(Err("The search was given up".to_owned()));
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        // Before there is a level nobody would hear of it: it waits.
        if self.current_level().is_some() {
            if let Some(address) = pulsar_sessions::invitation() {
                tracing::info!("The player accepted an invitation");
                self.events
                    .publish(Channel::Global, InvitationAccepted { address });
            }
        }
    }

    /// Say what the session's service has done since the last tick, or could
    /// not, and tell it how the game stands.
    pub(super) fn follow_service(&mut self, net: &mut NetSession) {
        let Some(online) = &mut net.online else {
            return;
        };
        if let Side::Server { server, .. } = &net.side {
            let players = server.counts().0;
            let level = self.current_level().unwrap_or_default();
            let known = online.described.as_ref();
            if known.is_none_or(|(l, p)| (l.as_str(), *p) != (level, players)) {
                online.session.describe(level, players);
                online.described = Some((level.to_owned(), players));
            }
        }
        let Some(news) = online.news() else {
            return;
        };
        match &mut net.side {
            Side::Server { .. } => {
                let (code, error) = match news {
                    News::Asking => return,
                    News::Ready(code) => {
                        tracing::info!(%code, "Players join with this code");
                        (code.clone(), String::new())
                    }
                    News::Failed(error) => {
                        tracing::warn!("Players join only by address: {error}");
                        (String::new(), error.clone())
                    }
                };
                self.events
                    .publish(Channel::Global, JoinCodeChanged { code, error });
            }
            Side::Joining(client) | Side::Client(client) => {
                if let News::Failed(error) = news {
                    client.give_up(error);
                }
            }
        }
    }
}
