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
    _orders: Sender<Order>,
    _heard: Receiver<Heard>,
}

fn serve(far: Option<Ipv4Addr>) -> Server {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let settings = NetSettings::load();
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
        _orders: orders,
        _heard: heard,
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
