//! Services that bring the players of a game together.
//!
//! A game's server is reached at an address. A player at home has none that
//! others can call, and nobody likes to type one. A **session service** helps:
//! a store's lobbies, a relay that gives out codes, a list of servers. The
//! engine knows none of them. A plugin's root registers one with a
//! [`SessionServiceRegistration`], and the game's host, join and find go
//! through the one the project uses ([`chosen`]). Without any, players join by
//! address.
//!
//! A service has two jobs, and may do only the first:
//!
//! * It **brings players together**: it announces a game that is hosted,
//!   finds those of others, and turns an address of its own (a code, a lobby)
//!   into a way to the host.
//! * It **carries the traffic**. The way is a [`Datagrams`] that the service
//!   puts around the game's socket or in its place. The game's own encryption,
//!   password and congestion control run over it as over any network, so a
//!   service sees sealed datagrams.
//!
//! Nothing here may wait. The game thread asks a [`SessionService`] and a
//! [`Session`], the network thread uses the [`Datagrams`]; what takes time is
//! answered later, through [`Session::news`] and the [`Receiver`] of a search.

#![warn(missing_docs)]

use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::mpsc::Receiver;

pub use pulsar_net::udp::{Datagrams, MAX_DATAGRAM};

/// Whether a service can be used in this game now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Readiness {
    /// It can.
    Ready,
    /// The project has not set it up, or it is not for this kind of run.
    Off,
    /// It is set up and does not work, and why: words for the player.
    Failed(String),
}

/// Who may find and join a game.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Visibility {
    /// Everybody: a search finds it.
    Public,
    /// The host's friends on the service, and who is invited.
    #[default]
    Friends,
    /// Who is invited or was given the address.
    InviteOnly,
}

/// Which game it is. Only the same can play together.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GameId {
    /// The project's name.
    pub game: String,
    /// Changes when two builds of it cannot play together.
    pub version: String,
}

/// A game that is hosted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hosting {
    /// Which game.
    pub id: GameId,
    /// The version of the game's build, to show who looks for it; empty when
    /// it says none.
    pub build: String,
    /// Where its socket is bound.
    pub bound: SocketAddr,
    /// The level it starts with; empty when that is not known yet.
    pub level: String,
    /// Most players on other machines.
    pub max_players: usize,
    /// Joining takes a password.
    pub password: bool,
    /// Nobody plays on the server: a service has no player here.
    pub dedicated: bool,
    /// Who may find and join it.
    pub visibility: Visibility,
}

/// A search for games.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Search {
    /// Which game.
    pub id: GameId,
    /// Most games to find.
    pub most: usize,
}

/// A game that a search found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// What [`SessionService::join`] takes.
    pub address: String,
    /// What a list calls it, such as its host's name.
    pub name: String,
    /// The level played.
    pub level: String,
    /// The version of the game's build ([`Hosting::build`]); empty when the
    /// service does not say.
    pub version: String,
    /// Players in it.
    pub players: usize,
    /// Most players.
    pub max_players: usize,
    /// Joining takes a password.
    pub password: bool,
    /// Milliseconds there and back, if the service knows or guesses.
    pub ping_ms: Option<u32>,
}

/// How a session stands with its service.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum News {
    /// The service has not answered yet.
    #[default]
    Asking,
    /// Host: others join with this address. Player: the way to the host is
    /// known.
    Ready(String),
    /// It does not work, and why: words for the player. A host's session goes
    /// on for those who know its address, and a player who is not in the game
    /// yet gives up. A later [`News::Ready`] takes it back.
    Failed(String),
}

/// A service's part in one session, kept by the game while the session lasts.
/// Dropped, the service's part ends; the way may be dropped before or after.
pub trait Session: Send {
    /// How it stands. Asked in every tick.
    fn news(&mut self) -> News;

    /// What a list shows of the game (host): the level played, and how many
    /// players of other machines are in it. Told when it changes.
    fn describe(&mut self, _level: &str, _players: usize) {}

    /// Let the player choose whom to invite, in the service's own window.
    fn invite(&mut self) -> Result<(), String> {
        Err("This service has no invitations".to_owned())
    }
}

/// One end of a session that goes through a service.
pub struct End {
    /// What the game sends and receives with.
    pub way: Box<dyn Datagrams>,
    /// The service's part.
    pub session: Box<dyn Session>,
}

/// A service that brings players together.
pub trait SessionService: Sync {
    /// Whether it can be used now. Asked when a session begins and in a
    /// search, with the project's settings loaded.
    fn readiness(&self) -> Readiness;

    /// Announce `game`, which players reach at `socket`. The way that comes
    /// back is used in the socket's place and passes on what arrives there, so
    /// that players who know the address can still join. Who comes through the
    /// service has an address of its making ([`peer_address`]).
    ///
    /// An error leaves the game hosted without the service, by address.
    fn host(&self, socket: std::net::UdpSocket, game: &Hosting) -> Result<End, HostError>;

    /// Whether `address`, as a player typed it or another player's game gave
    /// it, is one of this service's. `host:port` never is.
    fn takes(&self, address: &str) -> bool;

    /// The way to the game at `address`, and what the host is called on it.
    /// It comes back at once: what is sent before the way is found is lost,
    /// and said again.
    fn join(&self, address: &str) -> Result<(End, SocketAddr), String>;

    /// Look for games. The answer comes later.
    fn find(&self, _search: &Search) -> Result<Receiver<Result<Vec<Found>, String>>, String> {
        Err("This service does not list games".to_owned())
    }

    /// The address of a game whose invitation the player accepted outside the
    /// game, each once. Asked in every tick while a level is played.
    fn invitation(&self) -> Option<String> {
        None
    }
}

/// Why a service does not announce a game, with the socket it was given.
#[derive(Debug)]
pub struct HostError {
    /// Words for the player.
    pub why: String,
    /// Players who know the address still join here.
    pub socket: std::net::UdpSocket,
}

/// A plugin's session service.
pub struct SessionServiceRegistration {
    /// The package that submitted it (`PluginBuilder::origin`): skipped while
    /// that package's plugin is disabled.
    pub origin: &'static str,
    /// What the project's setting calls it: one word in small letters.
    pub name: &'static str,
    /// What people call it.
    pub label: &'static str,
    /// The service.
    pub service: &'static dyn SessionService,
}

impl pulsar_plugins::Contribution for SessionServiceRegistration {
    const CATEGORY: &'static str = "game.session_service";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(SessionServiceRegistration);

/// The name that stands for no service.
pub const NONE: &str = "none";

/// The services of the enabled plugins, by name.
pub fn services() -> Vec<&'static SessionServiceRegistration> {
    let mut services: Vec<_> = pulsar_plugins::registered::<SessionServiceRegistration>().collect();
    services.sort_by_key(|service| service.name);
    services
}

/// The service that a game uses which wants the one called `wanted`: empty
/// for the first that is ready, [`NONE`] for none. An error says why the
/// wanted one, or the only one that is set up, cannot be used.
pub fn chosen(wanted: &str) -> Result<Option<&'static SessionServiceRegistration>, String> {
    let wanted = wanted.trim();
    if wanted.eq_ignore_ascii_case(NONE) {
        return Ok(None);
    }
    if !wanted.is_empty() {
        let services = services();
        let named =
            |service: &&&SessionServiceRegistration| service.name.eq_ignore_ascii_case(wanted);
        let Some(&service) = services.iter().find(named) else {
            return Err(format!("There is no session service called `{wanted}`"));
        };
        return match service.service.readiness() {
            Readiness::Ready => Ok(Some(service)),
            Readiness::Off => Err(format!("{} is not set up", service.label)),
            Readiness::Failed(why) => Err(format!("{}: {why}", service.label)),
        };
    }
    let mut failed = None;
    for service in services() {
        match service.service.readiness() {
            Readiness::Ready => return Ok(Some(service)),
            Readiness::Off => {}
            Readiness::Failed(why) => {
                failed.get_or_insert_with(|| format!("{}: {why}", service.label));
            }
        }
    }
    failed.map_or(Ok(None), Err)
}

/// The next invitation that the player accepted in any service.
pub fn invitation() -> Option<String> {
    let mut services = pulsar_plugins::registered::<SessionServiceRegistration>();
    services.find_map(|service| service.service.invitation())
}

/// The service whose address `address` is.
pub fn service_of(address: &str) -> Option<&'static SessionServiceRegistration> {
    let mut services = services().into_iter();
    services.find(|service| service.service.takes(address))
}

/// An address for a player whom a service reaches and no socket does, by a
/// number of the service's own (the lower 48 bits count). No two numbers look
/// like the same home, which matters to the limits on who joins.
pub fn peer_address(number: u64) -> SocketAddr {
    // A private network that no router leads to.
    const NETWORK: u128 = 0xfd70 << 112;
    let number = u128::from(number & 0xffff_ffff_ffff) << 64;
    SocketAddr::new(IpAddr::V6(Ipv6Addr::from_bits(NETWORK | number | 1)), 1)
}

#[cfg(test)]
mod tests;
