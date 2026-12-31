//! Sessions with a session service: one of this test's own, which carries
//! datagrams from game to game in memory.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::{mpsc, Arc, Mutex};

use engine_backend::scene::lock::SceneLockExt as _;
use pulsar_content::ContentRoot;
use pulsar_events::builtin::{GamesFound, InvitationAccepted, JoinCodeChanged, SessionStarted};
use pulsar_net::udp::Datagrams;
use pulsar_sessions::{
    peer_address, End, Found, HostError, Hosting, News, Readiness, Search, Session, SessionService,
    SessionServiceRegistration,
};

use super::tests::{game, run_until, write_level};
use super::{standing, SessionState, Standing};
use crate::tick::TickLoop;

const ADDRESS: &str = "lobby:1";

type Mail = Arc<Mutex<VecDeque<(Vec<u8>, SocketAddr)>>>;

/// The one lobby of a test, which ends with its host.
#[derive(Clone, Default)]
struct Lobby {
    hosting: Option<Hosting>,
    to_host: Mail,
    to_players: Arc<Mutex<BTreeMap<u64, Mail>>>,
    level: String,
    players: usize,
    invited: usize,
}

/// What the service has in one test, which is one thread. A game's network
/// thread has only the ways, which share the mail.
#[derive(Default)]
struct Service {
    readiness: Option<Readiness>,
    lobby: Option<Lobby>,
    invitation: Option<String>,
    joined: u64,
}

thread_local! {
    static SERVICE: RefCell<Service> = RefCell::default();
}

fn service<T>(with: impl FnOnce(&mut Service) -> T) -> T {
    SERVICE.with_borrow_mut(with)
}

struct InMemory;

inventory::submit! {
    SessionServiceRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "test_lobbies",
        label: "Test lobbies",
        service: &InMemory,
    }
}

impl SessionService for InMemory {
    fn readiness(&self) -> Readiness {
        service(|service| service.readiness.clone()).unwrap_or(Readiness::Off)
    }

    fn host(&self, socket: UdpSocket, game: &Hosting) -> Result<End, HostError> {
        if game.dedicated {
            let why = "nobody plays here".to_owned();
            return Err(HostError { why, socket });
        }
        let lobby = Lobby {
            hosting: Some(game.clone()),
            level: game.level.clone(),
            ..Lobby::default()
        };
        service(|service| service.lobby = Some(lobby.clone()));
        Ok(End {
            way: Box::new(HostWay {
                socket,
                from: lobby.to_host,
                to: lobby.to_players,
            }),
            session: Box::new(Part { hosts: true }),
        })
    }

    fn takes(&self, address: &str) -> bool {
        address.starts_with("lobby:")
    }

    fn join(&self, address: &str) -> Result<(End, SocketAddr), String> {
        if address != ADDRESS {
            return Err("there is no such lobby".to_owned());
        }
        let way = service(|service| {
            service.joined += 1;
            let me = peer_address(service.joined);
            let lobby = service.lobby.clone().unwrap_or_default();
            let from = Mail::default();
            let mut players = lobby.to_players.lock().unwrap();
            players.insert(service.joined, from.clone());
            PlayerWay {
                me,
                from,
                to: lobby.to_host.clone(),
            }
        });
        let end = End {
            way: Box::new(way),
            session: Box::new(Part { hosts: false }),
        };
        Ok((end, peer_address(0)))
    }

    fn find(&self, search: &Search) -> Result<mpsc::Receiver<Result<Vec<Found>, String>>, String> {
        let (tell, told) = mpsc::channel();
        let found = service(|service| {
            let lobby = service.lobby.as_ref()?;
            let hosting = lobby.hosting.as_ref()?;
            (hosting.id == search.id).then(|| Found {
                version: hosting.build.clone(),
                address: ADDRESS.to_owned(),
                name: "Somebody's game".to_owned(),
                level: lobby.level.clone(),
                players: lobby.players,
                max_players: hosting.max_players,
                password: hosting.password,
                ping_ms: None,
            })
        });
        tell.send(Ok(found.into_iter().collect())).unwrap();
        Ok(told)
    }

    fn invitation(&self) -> Option<String> {
        service(|service| service.invitation.take())
    }
}

/// The service's part in a session of a game.
struct Part {
    hosts: bool,
}

impl Session for Part {
    fn news(&mut self) -> News {
        match service(|service| service.lobby.is_some()) {
            true => News::Ready(ADDRESS.to_owned()),
            false => News::Failed("The lobby is gone".to_owned()),
        }
    }

    fn describe(&mut self, level: &str, players: usize) {
        service(|service| {
            let lobby = service.lobby.as_mut().expect("it hosts");
            (lobby.level, lobby.players) = (level.to_owned(), players);
        });
    }

    fn invite(&mut self) -> Result<(), String> {
        service(|service| service.lobby.as_mut().expect("it is there").invited += 1);
        Ok(())
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        if self.hosts {
            service(|service| service.lobby = None);
        }
    }
}

fn take(mail: &Mail, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
    let (datagram, from) = mail
        .lock()
        .unwrap()
        .pop_front()
        .ok_or(io::ErrorKind::WouldBlock)?;
    buf[..datagram.len()].copy_from_slice(&datagram);
    Ok((datagram.len(), from))
}

struct HostWay {
    socket: UdpSocket,
    from: Mail,
    to: Arc<Mutex<BTreeMap<u64, Mail>>>,
}

impl Datagrams for HostWay {
    fn send_to(&mut self, buf: &[u8], to: SocketAddr) -> io::Result<usize> {
        let players = self.to.lock().unwrap();
        let mut players = players.iter();
        match players.find(|(number, _)| peer_address(**number) == to) {
            Some((_, mail)) => {
                let mut mail = mail.lock().unwrap();
                mail.push_back((buf.to_vec(), peer_address(0)));
                Ok(buf.len())
            }
            None => self.socket.send_to(buf, to),
        }
    }

    fn recv_from(&mut self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        take(&self.from, buf).or_else(|_| self.socket.recv_from(buf))
    }
}

struct PlayerWay {
    me: SocketAddr,
    from: Mail,
    to: Mail,
}

impl Datagrams for PlayerWay {
    fn send_to(&mut self, buf: &[u8], _: SocketAddr) -> io::Result<usize> {
        self.to.lock().unwrap().push_back((buf.to_vec(), self.me));
        Ok(buf.len())
    }

    fn recv_from(&mut self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        take(&self.from, buf)
    }
}

fn stands(game: &TickLoop) -> Standing {
    standing(&game.scene_store.read_traced().world)
}

fn free_port() -> u16 {
    let socket = UdpSocket::bind("127.0.0.1:0").and_then(|socket| socket.local_addr());
    socket.expect("a port").port()
}

/// Run `test` in a project with two levels, with a service that is `readiness`.
fn in_project(readiness: Readiness, test: impl FnOnce()) {
    let _content = crate::CONTENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let project = tempfile::tempdir().expect("a folder");
    write_level(project.path(), "menu.level", 1.0);
    write_level(project.path(), "arena.level", 2.0);
    let before = pulsar_content::current();
    pulsar_content::set_current(Some(ContentRoot::project(project.path())));
    service(|service| service.readiness = Some(readiness));
    test();
    pulsar_content::set_current(before);
}

fn in_menu() -> TickLoop {
    let mut game = game();
    game.request_level("menu.level");
    game.tick_once();
    game
}

/// Every `T` that `game` publishes from now on.
fn hear<T: pulsar_events::gamma::Event + Clone + Send>(game: &TickLoop) -> Arc<Mutex<Vec<T>>> {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let hearing = heard.clone();
    // It listens as long as the test runs.
    std::mem::forget(game.events.bus().subscribe(move |event: &T| {
        hearing.lock().unwrap().push(event.clone());
    }));
    heard
}

#[test]
fn a_game_is_found_and_joined_through_a_service() {
    in_project(Readiness::Ready, || {
        let mut games = vec![in_menu(), in_menu()];
        let port = free_port();
        games[0].host_session(port, "secret", "arena.level");
        run_until(&mut games, "the host has an address to give", |g| {
            stands(&g[0]).code.is_some()
        });
        assert_eq!(games[0].join_code(), Some(ADDRESS));

        let answered = hear::<GamesFound>(&games[1]);
        games[1].find_sessions();
        run_until(&mut games, "the search is answered", |_| {
            !answered.lock().unwrap().is_empty()
        });
        let nothing_wrong = GamesFound {
            count: 1,
            error: String::new(),
        };
        assert_eq!(*answered.lock().unwrap(), [nothing_wrong]);
        {
            let store = games[1].scene_store.read_traced();
            let found = super::found(&store.world, ADDRESS).expect("it was found");
            assert!(found.password);
            assert_eq!(found.level, "arena.level");
        }

        games[1].join_session(ADDRESS, "secret", None);
        assert_eq!(stands(&games[1]).state, SessionState::Joining);
        run_until(&mut games, "the player is in the host's level", |g| {
            stands(&g[1]).state == SessionState::Joined
                && g[1].current_level() == Some("arena.level")
        });
        assert_eq!(stands(&games[1]).code, None, "only a host has one");
        run_until(&mut games, "the service knows of them", |_| {
            service(|service| service.lobby.as_ref().map(|lobby| lobby.players)) == Some(1)
        });

        // Who knows the address needs no service.
        games.push(in_menu());
        games[2].join_session(&format!("127.0.0.1:{port}"), "secret", None);
        run_until(&mut games, "a player joins by address too", |g| {
            stands(&g[2]).state == SessionState::Joined
        });

        games[1].invite_friends();
        assert_eq!(
            service(|service| service.lobby.as_ref().map(|lobby| lobby.invited)),
            Some(1)
        );

        games[0].leave_session("menu.level");
        assert_eq!(stands(&games[0]).code, None);
        assert!(service(|service| service.lobby.is_none()), "it is over");
        games[1].leave_session("menu.level");
        games[1].join_session(ADDRESS, "secret", None);
        run_until(&mut games, "there is nothing to join", |g| {
            stands(&g[1]).state == SessionState::Offline
        });
    });
}

#[test]
fn a_service_that_does_not_work_costs_only_itself() {
    in_project(Readiness::Failed("not signed in".to_owned()), || {
        let mut games = vec![in_menu(), in_menu()];
        let said = hear::<JoinCodeChanged>(&games[0]);
        let port = free_port();
        games[0].host_session(port, "", "arena.level");
        run_until(&mut games, "the game hears why", |_| {
            !said.lock().unwrap().is_empty()
        });
        let why = JoinCodeChanged {
            code: String::new(),
            error: "Test lobbies: not signed in".to_owned(),
        };
        assert_eq!(*said.lock().unwrap(), [why]);
        games[1].join_session(&format!("127.0.0.1:{port}"), "", None);
        run_until(&mut games, "a player joins by address", |g| {
            stands(&g[1]).state == SessionState::Joined
        });
    });
}

#[test]
fn a_dedicated_server_that_a_service_refuses_is_reached_by_address() {
    service(|service| service.readiness = Some(Readiness::Ready));
    let mut game = game();
    let bound = game.serve(([127, 0, 0, 1], 0).into(), None, None);
    assert!(bound.is_ok(), "{bound:?}");
    assert_eq!(game.join_code(), None);
}

#[test]
fn a_game_that_wants_no_service_has_none() {
    service(|service| service.readiness = Some(Readiness::Ready));
    let mut game = game();
    game.set_session_service("none".to_owned());
    let error = game.connect(ADDRESS, None).expect_err("no service");
    assert!(error.contains(ADDRESS), "{error}");
    let answered = hear::<GamesFound>(&game);
    game.find_sessions();
    game.tick_once();
    let answered = answered.lock().unwrap();
    assert_eq!(answered.len(), 1);
    assert!(!answered[0].error.is_empty());
}

#[test]
fn an_invitation_waits_until_there_is_a_level() {
    in_project(Readiness::Ready, || {
        service(|service| service.invitation = Some(ADDRESS.to_owned()));
        let mut game = game();
        let heard = hear::<InvitationAccepted>(&game);
        game.tick_once();
        assert!(heard.lock().unwrap().is_empty(), "nobody could act on it");
        game.request_level("menu.level");
        run_until(&mut [game], "the game hears of it", |_| {
            !heard.lock().unwrap().is_empty()
        });
        assert_eq!(heard.lock().unwrap()[0].address, ADDRESS);
    });
}

/// A list of games may still show one whose host is gone without a word.
/// Joining it fails like any server that does not answer, and the game goes on
/// as it was.
#[test]
fn a_listed_game_whose_host_is_gone_is_not_joined() {
    in_project(Readiness::Ready, || {
        let mut games = vec![in_menu(), in_menu()];
        games[0].host_session(free_port(), "", "arena.level");
        run_until(&mut games, "the host has an address to give", |g| {
            stands(&g[0]).code.is_some()
        });
        let stale = service(|service| service.lobby.clone()).expect("it hosts");
        // Gone, and the service did not notice.
        games.remove(0);
        service(|service| service.lobby = Some(stale));

        let started = hear::<SessionStarted>(&games[0]);
        let answered = hear::<GamesFound>(&games[0]);
        games[0].find_sessions();
        run_until(&mut games, "the search is answered", |_| {
            !answered.lock().unwrap().is_empty()
        });
        assert_eq!(answered.lock().unwrap()[0].count, 1, "still listed");
        games[0].join_session(ADDRESS, "", None);
        run_until(&mut games, "there is no answer", |g| {
            stands(&g[0]).state == SessionState::Offline && !started.lock().unwrap().is_empty()
        });
        assert_eq!(started.lock().unwrap()[0].kind, "no_answer");
        assert_eq!(games[0].current_level(), Some("menu.level"));
        service(|service| service.lobby = None);
    });
}
