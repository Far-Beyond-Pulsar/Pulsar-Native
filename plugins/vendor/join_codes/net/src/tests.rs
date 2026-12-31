//! Homes behind routers of every kind, in memory: what joins, and which way
//! its datagrams go.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::*;
use pulsar_net::game::{self, Channel, Event};
use pulsar_net::udp::Datagrams;

const RELAY: &str = "9.9.9.9:7000";

/// How a home's router names what goes out, and what it lets in.
#[derive(Clone, Copy, PartialEq)]
enum Router {
    /// One port for each machine; lets in who was called.
    Cone,
    /// Another port for each address called; lets in only that one.
    Symmetric,
    /// Lets out nothing but calls to the relay.
    Walled,
}

struct Home {
    public: &'static str,
    router: Router,
    /// The public port of a machine, for an address it called.
    ports: HashMap<(SocketAddr, Option<SocketAddr>), u16>,
    called: HashSet<(u16, SocketAddr)>,
    /// Whether anything passes that is not the relay's.
    cut: bool,
}

#[derive(Default)]
struct Internet {
    homes: Vec<Home>,
    /// What waits at each machine.
    arrived: HashMap<SocketAddr, VecDeque<(Vec<u8>, SocketAddr)>>,
    next_port: u16,
    /// Datagrams of a session that passed without the relay.
    direct: usize,
}

impl Internet {
    /// `from` is a machine in home `home`, or the relay.
    fn carry(&mut self, home: Option<usize>, from: SocketAddr, to: SocketAddr, bytes: &[u8]) {
        let relay: SocketAddr = RELAY.parse().unwrap();
        let mut seen_from = from;
        if let Some(home) = home {
            if self.arrived.contains_key(&to) && to != relay {
                // Within the home.
                let place = self.arrived.get_mut(&to).unwrap();
                return place.push_back((bytes.to_vec(), from));
            }
            let router = &mut self.homes[home];
            if to != relay && (router.router == Router::Walled || router.cut) {
                return;
            }
            let of = (from, (router.router == Router::Symmetric).then_some(to));
            let next = &mut self.next_port;
            let port = *router.ports.entry(of).or_insert_with(|| {
                *next += 1;
                40_000 + *next
            });
            router.called.insert((port, to));
            seen_from = format!("{}:{port}", router.public).parse().unwrap();
        }
        let ip = to.ip().to_string();
        let inside = match self.homes.iter().find(|home| home.public == ip) {
            None => Some(to),
            // No router here sends back what its own home sends it.
            Some(home) if home.public == seen_from.ip().to_string() => None,
            Some(home) if !home.called.contains(&(to.port(), seen_from)) => None,
            Some(home) => {
                let mut ports = home.ports.iter();
                ports
                    .find(|(_, port)| **port == to.port())
                    .map(|(m, _)| m.0)
            }
        };
        if let Some(place) = inside.and_then(|inside| self.arrived.get_mut(&inside)) {
            if home.is_some() && to != relay && !bytes.starts_with(MAGIC) {
                self.direct += 1;
            }
            place.push_back((bytes.to_vec(), seen_from));
        }
    }
}

type Net = Arc<Mutex<Internet>>;

struct Machine {
    net: Net,
    home: Option<usize>,
    at: SocketAddr,
}

impl Machine {
    fn new(net: &Net, home: Option<usize>, at: &str) -> Self {
        let at = at.parse().unwrap();
        net.lock().arrived.insert(at, VecDeque::new());
        let net = Arc::clone(net);
        Self { net, home, at }
    }
}

impl Datagrams for Machine {
    fn send_to(&mut self, buf: &[u8], to: SocketAddr) -> io::Result<usize> {
        self.net.lock().carry(self.home, self.at, to, buf);
        Ok(buf.len())
    }

    fn recv_from(&mut self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        let mut net = self.net.lock();
        let next = net.arrived.get_mut(&self.at).and_then(VecDeque::pop_front);
        let (bytes, from) = next.ok_or(io::ErrorKind::WouldBlock)?;
        buf[..bytes.len()].copy_from_slice(&bytes);
        Ok((bytes.len(), from))
    }

    fn another(&self) -> Option<Box<dyn Datagrams>> {
        Some(Box::new(Self {
            net: Arc::clone(&self.net),
            ..*self
        }))
    }
}

/// A relay, a host and who joins it.
struct Play {
    net: Net,
    started: Instant,
    relay: Option<(Machine, Switchboard)>,
    host: game::Host,
    hosting: Look,
    players: Vec<(game::Client, Look)>,
    host_events: Vec<Event>,
    player_events: Vec<Event>,
}

fn whereabouts(near: SocketAddr) -> std::sync::mpsc::Receiver<Result<Whereabouts, LocateError>> {
    let (tell, told) = channel();
    let relay = RELAY.parse().unwrap();
    let near = Some(near);
    tell.send(Ok(Whereabouts { relay, near })).unwrap();
    told
}

impl Play {
    fn new(routers: &[Router]) -> Self {
        let publics = ["1.1.1.1", "2.2.2.2"];
        let homes = routers.iter().zip(publics).map(|(&router, public)| Home {
            public,
            router,
            ports: HashMap::new(),
            called: HashSet::new(),
            cut: false,
        });
        let net = Arc::new(Mutex::new(Internet {
            homes: homes.collect(),
            ..Internet::default()
        }));
        let machine = Machine::new(&net, Some(0), "10.0.0.1:7777");
        let near = whereabouts(machine.at);
        let (line, hosting) = Line::host(machine, near).ok().unwrap();
        let host = game::Host::new(Box::new(line), Some("pw"), 10_000_000).unwrap();
        let mut play = Self {
            net,
            started: Instant::now(),
            relay: None,
            host,
            hosting,
            players: Vec::new(),
            host_events: Vec::new(),
            player_events: Vec::new(),
        };
        play.start_relay(Limits::default());
        play
    }

    fn start_relay(&mut self, limits: Limits) {
        let machine = Machine::new(&self.net, None, RELAY);
        self.relay = Some((machine, Switchboard::new(limits).unwrap()));
    }

    fn join(&mut self, home: usize, at: &str, code: Code) {
        let machine = Machine::new(&self.net, Some(home), at);
        let near = whereabouts(machine.at);
        let (line, look) = Line::join(machine, near, code).unwrap();
        let client = game::Client::new(Box::new(line), HOST, Some("pw"), 10_000_000).unwrap();
        self.players.push((client, look));
    }

    fn now(&self) -> u64 {
        self.started.elapsed().as_micros() as u64
    }

    fn step(&mut self) {
        let now = self.now();
        if let Some((machine, switchboard)) = &mut self.relay {
            switchboard.poll(machine, now);
        }
        self.host.poll(now, &mut self.host_events);
        self.host.flush(now);
        for (player, _) in &mut self.players {
            player.poll(now, &mut self.player_events);
            player.flush(now);
        }
        std::thread::sleep(Duration::from_millis(1));
    }

    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(15);
        while !done(self) {
            assert!(Instant::now() < end, "timed out: {what}");
            self.step();
        }
    }

    fn run(&mut self, time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            self.step();
        }
    }

    fn code(&mut self) -> Code {
        self.until("a code", |play| {
            matches!(play.hosting.state(), State::Ready(_))
        });
        let State::Ready(code) = self.hosting.state() else {
            unreachable!();
        };
        code
    }

    /// The first player is in, and hears the host and is heard.
    fn talk(&mut self) {
        self.until("the player is in", |play| play.players[0].0.connected());
        self.until("the host knows", |play| {
            play.host_events.contains(&Event::Connected(1))
        });
        self.player_events.clear();
        self.host_events.clear();
        assert!(self.host.send(1, Channel::Main, b"down"));
        assert!(self.players[0].0.send(Channel::Main, b"up"));
        self.until("both hear", |play| {
            let down = Event::Message(game::HOST, b"down".to_vec());
            let up = Event::Message(1, b"up".to_vec());
            play.player_events.contains(&down) && play.host_events.contains(&up)
        });
    }

    fn passed(&self) -> u64 {
        self.relay
            .as_ref()
            .map_or(0, |(_, relay)| relay.load().passed)
    }
}

/// Whether two homes with these routers end up without the relay.
fn joins(host: Router, player: Router) -> bool {
    let mut play = Play::new(&[host, player]);
    let code = play.code();
    play.join(1, "10.0.0.1:5000", code);
    play.talk();
    play.run(Duration::from_millis(1000));
    let direct = play.players[0].1.direct().0 == 1;
    assert_eq!(play.hosting.direct(), (usize::from(direct), 1));
    let before = (play.passed(), play.net.lock().direct);
    play.talk_again();
    let after = (play.passed(), play.net.lock().direct);
    assert_eq!(after.0 == before.0, direct, "the relay passes what it must");
    assert_eq!(after.1 > before.1, direct);
    assert!(!play.host_events.contains(&Event::Disconnected(1)));
    direct
}

impl Play {
    fn talk_again(&mut self) {
        self.host_events.push(Event::Connected(1));
        self.talk();
    }
}

#[test]
fn two_homes_reach_each_other_and_need_the_relay_no_longer() {
    assert!(joins(Router::Cone, Router::Cone));
}

#[test]
fn routers_that_do_not_let_that_happen_leave_it_to_the_relay() {
    assert!(!joins(Router::Symmetric, Router::Symmetric));
    assert!(!joins(Router::Walled, Router::Cone));
    assert!(!joins(Router::Cone, Router::Walled));
}

#[test]
fn a_session_outlives_a_direct_way_that_stops_working() {
    let mut play = Play::new(&[Router::Cone, Router::Cone]);
    let code = play.code();
    play.join(1, "10.0.0.1:5000", code);
    play.talk();
    play.until("it is direct", |play| play.players[0].1.direct().0 == 1);
    play.net.lock().homes[0].cut = true;
    play.talk_again();
    play.until("the relay carries it", |play| {
        play.players[0].1.direct() == (0, 1) && play.hosting.direct() == (0, 1)
    });
    assert!(play.players[0].0.connected());
}

#[test]
fn a_session_outlives_the_relay_and_its_code_stays() {
    // Through the relay the whole time: it starts anew and knows nobody.
    let mut play = Play::new(&[Router::Walled, Router::Cone]);
    let code = play.code();
    play.join(1, "10.0.0.1:5000", code);
    play.talk();
    play.start_relay(Limits::default());
    play.talk_again();
    assert_eq!(play.code(), code);
    play.join(1, "10.0.0.2:5000", code);
    play.until("a second player is in", |play| {
        play.players[1].0.connected()
    });
}

#[test]
fn players_in_the_hosts_home_do_not_leave_it() {
    let mut play = Play::new(&[Router::Cone]);
    let code = play.code();
    play.join(0, "10.0.0.2:5000", code);
    play.talk();
    play.until("it is direct", |play| play.players[0].1.direct().0 == 1);
    assert_eq!(play.net.lock().direct, 0, "nothing went out and back");
}

#[test]
fn a_wrong_code_and_a_game_that_is_over_are_said_so() {
    let mut play = Play::new(&[Router::Cone, Router::Cone]);
    let code = play.code();
    play.join(1, "10.0.0.1:5000", Code::parse("0000-0000").unwrap());
    let failed = |play: &Play| matches!(play.players[0].1.state(), State::Failed(_));
    play.until("the player hears that", failed);
    play.players.clear();
    // The host ends: the code is of no use at once.
    let (machine, _) = play.relay.as_ref().unwrap();
    let other = Machine::new(&machine.net, Some(0), "10.0.0.9:7777");
    let (line, _) = Line::host(other, whereabouts("10.0.0.9:7777".parse().unwrap()))
        .ok()
        .unwrap();
    play.host = game::Host::new(Box::new(line), None, 10_000_000).unwrap();
    play.join(1, "10.0.0.2:5000", code);
    play.until("the player hears that too", failed);
}

/// A host that is gone without a word, as when its machine lost power, keeps
/// its code for half a minute. Then the code is nobody's and whoever types it
/// is told so.
#[test]
fn a_host_that_vanishes_loses_its_code() {
    let mut play = Play::new(&[Router::Cone, Router::Cone]);
    let code = play.code();
    let Some((machine, relay)) = &mut play.relay else {
        unreachable!("started with the play");
    };
    let now = play.started.elapsed().as_micros() as u64;
    relay.poll(machine, now + 20_000_000);
    assert_eq!(relay.load().games, 1, "quiet, and not yet gone");
    relay.poll(machine, now + 31_000_000);
    assert_eq!(relay.load().games, 0);

    // The host says nothing more; only the player and the relay go on.
    play.join(1, "10.0.0.1:5000", code);
    let gave_up = Instant::now() + Duration::from_secs(15);
    let mut at = now + 32_000_000;
    while !matches!(play.players[0].1.state(), State::Failed(_)) {
        assert!(Instant::now() < gave_up, "the player hears nothing");
        let Some((machine, relay)) = &mut play.relay else {
            unreachable!("started with the play");
        };
        at += 1000;
        relay.poll(machine, at);
        let (player, _) = &mut play.players[0];
        player.poll(
            play.started.elapsed().as_micros() as u64,
            &mut play.player_events,
        );
        player.flush(play.started.elapsed().as_micros() as u64);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        play.players[0].1.state(),
        State::Failed("No game has this code".to_owned())
    );
}

#[test]
fn a_relay_that_is_not_there_is_said_so() {
    let mut play = Play::new(&[Router::Cone]);
    play.relay = None;
    play.until("the host hears that", |play| {
        play.hosting.state() == State::Failed("The relay does not answer".to_owned())
    });
    play.start_relay(Limits::default());
    play.code();
}

#[test]
fn a_relay_takes_nobody_who_does_not_show_where_they_are() {
    let mut board = Switchboard::new(Limits::default()).unwrap();
    let net = Net::default();
    let mut relay = Machine::new(&net, None, RELAY);
    let mut stranger = Machine::new(&net, None, "3.3.3.3:3");
    let open = |cookie: &[u8]| {
        let key = [7; 16];
        Message::Open {
            key,
            near: None,
            cookie,
        }
        .write()
    };
    let relay_at = relay.at;
    let mut ask = |message: Vec<u8>, board: &mut Switchboard| {
        stranger.send_to(&message, relay_at).unwrap();
        board.poll(&mut relay, 50_000_000);
        let mut answer = [0; 1500];
        let length = stranger.recv_from(&mut answer).map_or(0, |(n, _)| n);
        assert!(length <= message.len(), "it makes nothing larger");
        answer[..length].to_vec()
    };
    let answer = ask(open(&[]), &mut board);
    assert_eq!(board.load().games, 0);
    let Some(Message::Cookie(cookie)) = Message::read(&answer) else {
        panic!("a cookie");
    };
    assert_eq!(ask(open(&[1; 16]), &mut board)[4], 3, "not that one");
    let opened = ask(open(cookie), &mut board);
    let opened = Message::read(&opened);
    assert_eq!(opened, Some(Message::Opened(Code::of(&[7; 16]))));
    // Nobody passes anything through it who has not joined.
    let answer = ask(Message::Pass(b"some bytes").write(), &mut board);
    assert_eq!(Message::read(&answer), Some(Message::Unknown));
    // One who is quiet is gone.
    board.poll(&mut relay, 90_000_000);
    assert_eq!(board.load().games, 0);
}

#[test]
fn guessing_codes_is_slow() {
    let mut board = Switchboard::new(Limits::default()).unwrap();
    let net = Net::default();
    let mut relay = Machine::new(&net, None, RELAY);
    for guess in 0..200_u16 {
        let mut stranger = Machine::new(&net, None, &format!("3.3.3.3:{}", 1000 + guess));
        let mut cookie = Vec::new();
        for _ in 0..2 {
            let join = Message::Join {
                code: Code([0, 0, 0, 0, guess as u8]),
                token: [1; 16],
                near: None,
                cookie: &cookie,
            };
            stranger.send_to(&join.write(), relay.at).unwrap();
            board.poll(&mut relay, 50_000_000);
            let mut answer = [0; 1500];
            if let Ok((length, _)) = stranger.recv_from(&mut answer) {
                cookie = answer[5..length].to_vec();
            }
        }
    }
    assert_eq!(board.load().wrong_codes, 20);
}

#[test]
fn a_game_passes_no_more_than_it_may() {
    let mut play = Play::new(&[Router::Walled, Router::Walled]);
    play.start_relay(Limits {
        bytes_per_s: 40_000,
        ..Limits::default()
    });
    let code = play.code();
    play.join(1, "10.0.0.1:5000", code);
    play.talk();
    let end = Instant::now() + Duration::from_secs(2);
    while Instant::now() < end {
        let now = play.now();
        play.host.send_state(1, &[0; 1000], now);
        play.step();
    }
    let load = play.relay.as_ref().unwrap().1.load();
    assert!(load.over_limit > 0);
    assert!((40_000..120_000).contains(&load.passed_bytes), "{load:?}");
}

#[test]
fn codes_are_read_as_people_type_them() {
    let code = Code::of(&[3; 16]);
    let text = code.to_string();
    assert_eq!((text.len(), text.as_bytes()[4]), (9, b'-'));
    assert_eq!(Code::parse(&text), Some(code));
    let typed = format!(" {} ", text.to_lowercase().replace('-', " "));
    assert_eq!(Code::parse(&typed), Some(code));
    assert_eq!(Code::parse("oOiI-lL00"), Code::parse("0011-1100"));
    for none in [
        "",
        "1234-567",
        "1234-56789",
        "1234-567U",
        "play.example:7777",
    ] {
        assert_eq!(Code::parse(none), None, "{none}");
    }
}

#[test]
fn messages_are_read_as_written_and_nothing_panics() {
    let v4: SocketAddr = "1.2.3.4:5".parse().unwrap();
    let v6: SocketAddr = "[2001:db8::1]:6".parse().unwrap();
    let messages = [
        Message::Open {
            key: [1; 16],
            near: Some(v4),
            cookie: &[2; 16],
        },
        Message::Join {
            code: Code([1; 5]),
            token: [2; 16],
            near: None,
            cookie: &[],
        },
        Message::Cookie(&[3; 16]),
        Message::Opened(Code([4; 5])),
        Message::Found {
            host: v6,
            near: Some(v4),
        },
        Message::Caller {
            number: 7,
            token: [5; 16],
            player: v4,
            near: Some(v6),
        },
        Message::Refused(Refusal::NoGame),
        Message::Refused(Refusal::Full),
        Message::Refused(Refusal::Taken),
        Message::Pass(b"datagram"),
        Message::PassOf(9, b"datagram"),
        Message::Unknown,
        Message::Close([6; 16]),
        Message::Probe {
            token: [7; 16],
            nonce: 8,
        },
        Message::Heard {
            token: [7; 16],
            nonce: 8,
        },
    ];
    for message in messages {
        let bytes = message.write();
        assert_eq!(Message::read(&bytes), Some(message));
        for length in 0..bytes.len() {
            let _ = Message::read(&bytes[..length]);
        }
    }
    let around = Message::PassOf(9, &[]).write().len();
    // What passes still goes in one piece on every IPv6 link.
    assert!(pulsar_net::udp::MAX_DATAGRAM + around + 48 <= 1280);
}
