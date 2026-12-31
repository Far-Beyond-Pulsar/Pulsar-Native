//! Who is let in, and for how long, with real sockets.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::mpsc::channel;

use pulsar_net::game::{bind, Client, HOST};
use pulsar_net::player::PlayerKey;
use pulsar_net::udp::Datagrams;
use pulsar_scenedb::cells::Range;

use super::*;
use crate::net::bot::Bot;
use crate::net::grid::Grid;
use crate::net::orders::{News, Spot};

/// The server's socket. Those who come from this machine come from `far`.
struct Way {
    io: UdpSocket,
    far: Option<Ipv4Addr>,
}

impl Datagrams for Way {
    fn send_to(&mut self, buf: &[u8], to: SocketAddr) -> io::Result<usize> {
        self.io
            .send_to(buf, SocketAddr::new(Ipv4Addr::LOCALHOST.into(), to.port()))
    }

    fn recv_from(&mut self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        let (length, from) = self.io.recv_from(buf)?;
        let ip = self.far.unwrap_or(Ipv4Addr::LOCALHOST);
        Ok((length, SocketAddr::new(ip.into(), from.port())))
    }
}

struct Server {
    address: SocketAddr,
    shown: Arc<Mutex<Shown>>,
    started: Instant,
    /// It runs while this is there.
    orders: Sender<Order>,
    heard: Receiver<Heard>,
}

fn settings() -> NetSettings {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    NetSettings::load()
}

fn serve(far: Option<Ipv4Addr>) -> Server {
    serve_with(far, settings())
}

fn serve_with(far: Option<Ipv4Addr>, settings: NetSettings) -> Server {
    let io = bind((Ipv4Addr::LOCALHOST, 0).into()).expect("a socket");
    let address = io.local_addr().expect("bound");
    let host = Host::new(Box::new(Way { io, far }), None, 60_000_000).expect("entropy");
    let range = Range {
        enter: 10.0,
        exit: 20.0,
        max_objects: usize::MAX,
    };
    let world = Fanout::new(&layout(settings.position_step, settings.cell_size), range);
    let (orders, receiver) = channel();
    let (hear, heard) = channel();
    let shown = Arc::new(Mutex::new(Shown::default()));
    let started = Instant::now();
    let ends = (receiver, hear);
    let delivery = Delivery::new(host, settings, world, ends, shown.clone(), started);
    let spec = editor_task_queue::ThreadSpec::new("test server", editor_task_queue::ThreadRole::Io)
        .owner("pulsar_game");
    editor_task_queue::spawn_thread(spec, move || delivery.run(|| {})).expect("a thread");
    Server {
        address,
        shown,
        started,
        orders,
        heard,
    }
}

impl Server {
    fn now(&self) -> u64 {
        self.started.elapsed().as_micros() as u64
    }

    fn client(&self) -> Client {
        let io = bind((Ipv4Addr::LOCALHOST, 0).into()).expect("a socket");
        Client::new(Box::new(io), self.address, None, 60_000_000).expect("entropy")
    }

    fn bot(&self) -> Bot {
        Bot::new(self.client(), PlayerKey::new().expect("entropy").0)
    }

    fn players(&self) -> usize {
        self.shown.lock().players
    }

    fn until(&self, seconds: u64, what: &str, mut done: impl FnMut(u64) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        while !done(self.now()) {
            assert!(Instant::now() < deadline, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(3));
        }
    }
}

/// Let `client` go on, and what it was refused for.
fn step(client: &mut Client, now: u64) -> Option<String> {
    let mut events = Vec::new();
    client.poll(now, &mut events);
    client.flush(now);
    events.iter().find_map(|event| match event {
        Event::Message(HOST, bytes) => {
            decode::<ServerMessage>(bytes)
                .flatten()
                .find_map(|message| match message {
                    ServerMessage::Refused { reason } => Some(reason),
                    _ => None,
                })
        }
        _ => None,
    })
}

#[test]
fn who_does_not_say_who_they_are_loses_their_place() {
    let server = serve(None);
    let (mut silent, mut bot) = (server.client(), server.bot());
    server.until(5, "both are in", |now| {
        step(&mut silent, now);
        bot.tick(now);
        server.players() == 2 && bot.joined()
    });
    let mut why = None;
    server.until(20, "the silent one is out", |now| {
        why = why.take().or(step(&mut silent, now));
        bot.tick(now);
        server.players() == 1 && why.is_some()
    });
    assert!(bot.joined(), "{:?}", bot.refused());
}

#[test]
fn one_address_does_not_take_every_place() {
    let server = serve(Some(Ipv4Addr::new(198, 51, 100, 7)));
    let mut bots: Vec<Bot> = (0..12).map(|_| server.bot()).collect();
    server.until(10, "all have an answer", |now| {
        bots.iter_mut().for_each(|bot| bot.tick(now));
        let answered = |bot: &&Bot| bot.refused().is_some() || bot.joined();
        bots.iter().filter(answered).count() == bots.len() && server.players() == 8
    });
    let refused = bots.iter().filter_map(Bot::refused);
    let refused: Vec<&str> = refused.collect();
    assert_eq!(refused.len(), 4, "{refused:?}");

    // Those on this machine are not counted.
    let server = serve(None);
    let mut bots: Vec<Bot> = (0..12).map(|_| server.bot()).collect();
    server.until(10, "all are in", |now| {
        bots.iter_mut().for_each(|bot| bot.tick(now));
        bots.iter().all(Bot::joined) && server.players() == 12
    });
}

/// What a client says first: message 0, with `version` or, as those up to
/// version 19 did, without.
fn introduction(client: &Client, version: Option<u32>) -> Vec<u8> {
    let (key, _) = PlayerKey::new().expect("entropy");
    let proof = key.prove(&client.binding().expect("connected")).to_vec();
    let mut bytes = vec![0];
    bytes.extend(version.map(|version| encode(&version)).unwrap_or_default());
    bytes.extend(encode(&proof));
    bytes
}

#[test]
fn a_client_of_another_version_is_turned_away() {
    let server = serve(None);
    for (version, stays) in [
        (None, false),
        (Some(PROTOCOL + 1), false),
        (Some(PROTOCOL), true),
    ] {
        let mut client = server.client();
        server.until(5, "it is in", |now| {
            step(&mut client, now);
            client.connected()
        });
        let said = introduction(&client, version);
        assert!(client.send(Channel::Main, &said));
        let mut why = None;
        let since = Instant::now();
        server.until(5, "an answer", |now| {
            why = why.take().or(step(&mut client, now));
            why.is_some() || (stays && since.elapsed() > Duration::from_millis(500))
        });
        let another = why.as_deref().is_some_and(|why| why.contains("version"));
        assert_eq!(another, !stays, "{version:?}: {why:?}");
    }
}

/// Whatever a client sends, the game is asked for no more than it may ask for.
#[test]
fn a_flood_reaches_the_game_only_as_fast_as_a_player_may_ask() {
    let server = serve(None);
    let mut client = server.client();
    server.until(5, "it is in", |now| {
        step(&mut client, now);
        client.connected()
    });
    assert!(client.send(Channel::Main, &introduction(&client, Some(PROTOCOL))));
    let call = |args: usize| {
        ClientMessage::Call(Call {
            net: 1,
            function: 0,
            args: vec![0; args],
            seen: None,
        })
    };
    let began = Instant::now();
    assert!(client.send(Channel::Main, &encode(&call(MAX_CALL + 1))));
    let (mut calls, mut asks, mut steers) = (0, 0, 0);
    let mut number = 0;
    server.until(10, "two seconds of it", |now| {
        // By the clock: between two looks a PC may sleep 3 ms or 16.
        let due = began.elapsed().as_millis() as u32;
        while number < due {
            number += 1;
            client.send(Channel::Main, &encode(&call(0)));
            let some = Loose::Asks {
                turn: 1,
                first: number,
                asks: Vec::new(),
            };
            client.send_loose(&encode(&some), now);
            let some = Loose::Steers {
                number,
                steered: Vec::new(),
            };
            client.send_loose(&encode(&some), now);
        }
        step(&mut client, now);
        for heard in server.heard.try_iter() {
            match heard {
                Heard::Call { call, .. } => {
                    assert!(call.args.is_empty(), "the long one came through");
                    calls += 1;
                }
                Heard::Asks { .. } => asks += 1,
                Heard::Steers { .. } => steers += 1,
                _ => {}
            }
        }
        began.elapsed() > Duration::from_secs(2)
    });
    // As many as a second allows may come at once.
    let seconds = began.elapsed().as_secs_f64() + 1.0;
    for (what, came, per_s) in [
        ("calls", calls, CALLS_PER_S),
        ("asks", asks, ASKS_PER_S),
        ("steers", steers, STEERS_PER_S),
    ] {
        let most = per_s * seconds + 1.0;
        assert!(number > 2 * most as u32, "it was no flood: {number}");
        assert!(came > 0 && f64::from(came) <= most, "{came} {what}");
    }
    assert_eq!(server.players(), 1, "it stays connected");
}

/// In a long session much of the level is destroyed. Who joins then is told of
/// all of it, or would see it standing.
#[test]
fn who_joins_late_is_told_of_all_that_was_destroyed() {
    let server = serve(None);
    let many = 10_000;
    for n in 0..many {
        let stable_id = format!("00000000-0000-0000-0000-{n:012}");
        server.orders.send(Order::Destroyed { stable_id }).unwrap();
    }
    let mut client = server.client();
    let mut told = std::collections::HashSet::new();
    server.until(20, "all are told", |now| {
        let mut events = Vec::new();
        client.poll(now, &mut events);
        client.flush(now);
        for event in events {
            let Event::Message(HOST, bytes) = event else {
                continue;
            };
            for message in decode::<ServerMessage>(&bytes).flatten() {
                if let ServerMessage::Destroyed { stable_id } = message {
                    told.insert(stable_id);
                }
            }
        }
        told.len() == many
    });
}

/// Far from where a player is before they say anything, and from [`HOME`].
const SHIP: [f64; 3] = [1000.0, 0.0, 0.0];
const HOME: [f64; 3] = [-1000.0, 0.0, 0.0];

/// A world with one ship in it.
struct Sea {
    server: Server,
    grid: Grid,
    tick: u32,
}

impl Sea {
    fn new(settings: NetSettings) -> Self {
        let mut grid = Grid::arena(&layout(settings.position_step, settings.cell_size));
        let [x, y, z] = SHIP;
        let lanes = [x, y, z, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let placed = grid.set(1, LEVEL_FRAME, &mut None, &lanes);
        assert_eq!(placed, Ok(()));
        let mut sea = Self {
            server: serve_with(None, settings),
            grid,
            tick: 0,
        };
        let made = Made {
            net: 1,
            spawn: ServerMessage::Spawn {
                net: 1,
                stable_id: "ship".into(),
                name: String::new(),
                class: String::new(),
                copy_of: String::new(),
                role: String::new(),
                values: 0,
                schema: 0,
            },
            everywhere: false,
        };
        sea.publish(News {
            made: vec![made],
            ..News::default()
        });
        sea
    }

    fn publish(&mut self, news: News) {
        self.tick += 1;
        let publication = Publication {
            tick: self.tick,
            frame: self.grid.publish().0,
            news,
            ..Publication::default()
        };
        let order = Order::Publish(Box::new(publication));
        self.server.orders.send(order).expect("it runs");
        std::thread::sleep(Duration::from_millis(5));
    }

    /// Whether `bot` has the ship after a second, or as soon as it has.
    fn shows(&mut self, bot: &mut Bot, character: Option<(u32, [f64; 3])>) -> bool {
        let until = Instant::now() + Duration::from_secs(1);
        while Instant::now() < until {
            self.publish(News {
                views: character
                    .map(|(player, at)| {
                        (
                            player,
                            Spot {
                                on: LEVEL_FRAME.0,
                                at,
                            },
                        )
                    })
                    .into_iter()
                    .collect(),
                ..News::default()
            });
            bot.tick(self.server.now());
            if bot.objects().next().is_some() {
                return true;
            }
        }
        false
    }

    /// A player who is let in, and their number.
    fn player(&self) -> (Bot, u32) {
        let mut bot = self.server.bot();
        self.server.until(5, "the player is known", |now| {
            bot.tick(now);
            let shown = self.server.shown.lock();
            shown.who.iter().any(|(_, identity)| identity.is_some())
        });
        let number = self.server.shown.lock().who[0].0;
        (bot, number)
    }
}

#[test]
fn a_player_without_a_character_sees_what_is_around_their_camera() {
    let mut sea = Sea::new(settings());
    let (mut bot, number) = sea.player();
    bot.look_from(HOME);
    assert!(!sea.shows(&mut bot, None));
    bot.look_from(SHIP);
    assert!(
        !sea.shows(&mut bot, Some((number, HOME))),
        "the character counts, not what the player says"
    );
    assert!(sea.shows(&mut bot, None));
}

#[test]
fn a_project_can_keep_players_without_a_character_where_they_were() {
    let mut sea = Sea::new(NetSettings {
        free_view: false,
        ..settings()
    });
    let (mut bot, number) = sea.player();
    bot.look_from(SHIP);
    assert!(!sea.shows(&mut bot, None), "nowhere yet");
    assert!(!sea.shows(&mut bot, Some((number, HOME))));
    assert!(!sea.shows(&mut bot, None), "still at home");
    assert!(sea.shows(&mut bot, Some((number, SHIP))));
}

/// Who did not say who they are is told of nothing nearby.
#[test]
fn a_stranger_has_no_view() {
    let mut sea = Sea::new(settings());
    let mut client = sea.server.client();
    let report = Report {
        ack: Default::default(),
        frame: LEVEL_FRAME,
        view: SHIP,
    };
    let mut is_told = false;
    let until = Instant::now() + Duration::from_secs(1);
    while Instant::now() < until {
        sea.publish(News::default());
        let now = sea.server.now();
        let mut events = Vec::new();
        client.poll(now, &mut events);
        client.send_state(&report.to_bytes(), now);
        client.flush(now);
        is_told |= events.iter().any(|event| match event {
            Event::Message(HOST, bytes) => decode::<ServerMessage>(bytes)
                .flatten()
                .any(|message| matches!(message, ServerMessage::Spawn { .. })),
            Event::State(..) => true,
            _ => false,
        });
    }
    assert_eq!(sea.server.players(), 1, "they are there");
    assert!(!is_told);
}

/// Far more moves every send than the budget lets through: what is nearest is
/// told of most often, and everything is still told of again and again.
#[test]
fn a_small_budget_starves_nothing() {
    const NEAR: u32 = 100;
    const ALL: u32 = 400;
    const BUDGET: u64 = 8 * 1024;
    let settings = NetSettings {
        bytes_per_s: BUDGET,
        burst_bytes: BUDGET / 4,
        ..settings()
    };
    let mut grid = Grid::arena(&layout(settings.position_step, settings.cell_size));
    let mut places: Vec<_> = (0..ALL).map(|_| None).collect();
    let [x, y, z] = SHIP;
    let mut publish = |grid: &mut Grid, tick: u32| {
        for (n, place) in places.iter_mut().enumerate() {
            let distance = if (n as u32) < NEAR { 1.0 } else { 9.0 };
            let height = f64::from(tick % 100) * 0.01;
            let lanes = [x + distance, y + height, z, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
            assert_eq!(grid.set(n as u32 + 1, LEVEL_FRAME, place, &lanes), Ok(()));
        }
    };
    let server = serve_with(None, settings);
    let made = (1..=ALL).map(|net| Made {
        net,
        spawn: ServerMessage::Spawn {
            net,
            stable_id: net.to_string(),
            name: String::new(),
            class: String::new(),
            copy_of: String::new(),
            role: String::new(),
            values: 0,
            schema: 0,
        },
        everywhere: false,
    });
    let mut news = News {
        made: made.collect(),
        ..News::default()
    };
    let mut tick = 0;
    let mut send = |grid: &mut Grid, news: News| {
        tick += 1;
        publish(grid, tick);
        let publication = Publication {
            tick,
            frame: grid.publish().0,
            news,
            ..Publication::default()
        };
        let order = Order::Publish(Box::new(publication));
        server.orders.send(order).expect("it runs");
    };
    send(&mut grid, std::mem::take(&mut news));
    let mut bot = server.bot();
    bot.look_from(SHIP);
    server.until(20, "everything is shown", |now| {
        send(&mut grid, News::default());
        bot.tick(now);
        std::thread::sleep(Duration::from_millis(25));
        bot.objects().count() == ALL as usize
    });
    // For each object: the newest tick seen, when, how often it changed and
    // the longest it did not.
    let start = Instant::now();
    let mut seen: HashMap<u32, (u32, Instant, u32, Duration)> = HashMap::new();
    let sent_before = server.shown.lock().loads[0].sent_bytes;
    while start.elapsed() < Duration::from_secs(8) {
        send(&mut grid, News::default());
        bot.tick(server.now());
        let now = Instant::now();
        for object in bot.objects() {
            let net: u32 = object.id.parse().expect("its number");
            let it = seen
                .entry(net)
                .or_insert((object.tick, now, 0, Duration::ZERO));
            if it.0 != object.tick {
                *it = (object.tick, now, it.2 + 1, it.3.max(now - it.1));
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let took = start.elapsed().as_secs_f64();
    let (end, sent) = {
        let shown = server.shown.lock();
        (Instant::now(), shown.loads[0].sent_bytes - sent_before)
    };
    assert_eq!(seen.len(), ALL as usize);
    let longest = seen
        .values()
        .map(|(_, last, _, gap)| (*gap).max(end - *last));
    let longest = longest.max().expect("objects");
    let fewest = |near: bool| {
        let of = seen.iter().filter(|(net, _)| (**net <= NEAR) == near);
        of.map(|(_, it)| it.2).min().expect("objects")
    };
    let total = |near: bool| {
        let of = seen.iter().filter(|(net, _)| (**net <= NEAR) == near);
        let (sum, count) = of.fold((0, 0), |(sum, count), (_, it)| (sum + it.2, count + 1));
        f64::from(sum) / f64::from(count)
    };
    println!(
        "near {:.1} updates (fewest {}), far {:.1} (fewest {}), longest gap {longest:?}, \
         {:.0} B/s of {BUDGET}",
        total(true),
        fewest(true),
        total(false),
        fewest(false),
        sent as f64 / took,
    );
    assert!(fewest(true) >= 3 && fewest(false) >= 3, "one was starved");
    assert!(longest < Duration::from_secs(4), "one waited {longest:?}");
    assert!(total(true) >= total(false) * 0.95, "the nearest come first");
    let most = (BUDGET * 3 / 2) as f64;
    assert!(sent as f64 / took < most, "the budget was not kept");
}
