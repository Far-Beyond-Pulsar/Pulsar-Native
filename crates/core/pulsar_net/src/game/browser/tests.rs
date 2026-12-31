//! A page as a browser would have it, but in Rust: what a real one does is
//! seen with `tools/page_player --check`.

use std::net::UdpSocket;

use bytes::Bytes;
use quinn_proto::crypto::rustls::QuicClientConfig;
use quinn_proto::{ClientConfig, Connection, Dir, Event as QuicEvent, StreamId};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;
use wtransport_proto::headers::Headers;

use super::*;
use crate::game::halves::Halves;
use crate::game::{bind, Channel, Client, Event, Host, HOST, MAX_STATE};
use crate::link_sim::{LinkQuality, LinkSim};

const TIMEOUT_US: u64 = 5_000_000;

/// WebTransport from the other end.
struct Page {
    io: Box<dyn Datagrams>,
    endpoint: Endpoint,
    handle: Handle,
    quic: Connection,
    /// What its first stream says.
    request: Vec<u8>,
    stream: Option<StreamId>,
    answer: Vec<u8>,
    halves: Halves,
    room: usize,
    packet: Vec<u8>,
}

fn request(headers: &[(&str, &str)]) -> Vec<u8> {
    let headers: Headers = headers.iter().copied().collect();
    let mut bytes = Vec::new();
    headers.generate_frame().write(&mut bytes).expect("a Vec");
    bytes
}

fn session() -> Vec<u8> {
    request(&[
        (":method", "CONNECT"),
        (":scheme", "https"),
        (":protocol", "webtransport"),
        (":authority", "localhost"),
        (":path", "/"),
    ])
}

impl Page {
    fn open(io: Box<dyn Datagrams>, server: SocketAddr, trusted: &[u8], request: Vec<u8>) -> Self {
        let mut roots = rustls::RootCertStore::empty();
        let own = CertificateDer::from_pem_slice(trusted).expect("a certificate");
        roots.add(own).expect("a root");
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("TLS 1.3")
            .with_root_certificates(roots)
            .with_no_client_auth();
        tls.alpn_protocols = vec![b"h3".to_vec()];
        let config = Arc::new(QuicClientConfig::try_from(tls).expect("a cipher"));
        let mut endpoint = Endpoint::new(Arc::default(), None, true, None);
        let mut config = ClientConfig::new(config);
        // As long as Chromium's.
        let mut transport = TransportConfig::default();
        transport.initial_mtu(1250);
        config.transport_config(Arc::new(transport));
        let (handle, quic) = endpoint
            .connect(Instant::now(), config, server, "localhost")
            .expect("it begins");
        Self {
            io,
            endpoint,
            handle,
            quic,
            request,
            stream: None,
            answer: Vec::new(),
            halves: Halves::default(),
            room: 1023,
            packet: Vec::new(),
        }
    }

    fn turn(&mut self) {
        let now = Instant::now();
        let mut buffer = [0; 2048];
        while let Ok((length, from)) = self.io.recv_from(&mut buffer) {
            let bytes = BytesMut::from(&buffer[..length]);
            let event = (self.endpoint).handle(now, from, None, None, bytes, &mut self.packet);
            if let Some(DatagramEvent::ConnectionEvent(_, event)) = event {
                self.quic.handle_event(event);
            }
        }
        if self.quic.poll_timeout().is_some_and(|at| at <= now) {
            self.quic.handle_timeout(now);
        }
        while let Some(event) = self.quic.poll() {
            if matches!(event, QuicEvent::Connected) {
                let stream = self.quic.streams().open(Dir::Bi).expect("a stream");
                let request = self.request.clone();
                (self.quic.send_stream(stream).write(&request)).expect("room");
                self.stream = Some(stream);
            }
        }
        if let Some(stream) = self.stream {
            if let Ok(mut chunks) = self.quic.recv_stream(stream).read(true) {
                while let Ok(Some(chunk)) = chunks.next(usize::MAX) {
                    self.answer.extend_from_slice(&chunk.bytes);
                }
                let _ = chunks.finalize();
            }
        }
        while let Some(event) = self.quic.poll_endpoint_events() {
            if let Some(event) = self.endpoint.handle_event(self.handle, event) {
                self.quic.handle_event(event);
            }
        }
        self.transmit();
    }

    fn transmit(&mut self) {
        self.packet.clear();
        while let Some(sent) = (self.quic).poll_transmit(Instant::now(), 1, &mut self.packet) {
            let _ = self.io.send_to(&self.packet[..sent.size], sent.destination);
            self.packet.clear();
        }
    }
}

impl Datagrams for Page {
    fn send_to(&mut self, buf: &[u8], _: SocketAddr) -> std::io::Result<usize> {
        if !self.answer.is_empty() {
            let quic = &mut self.quic;
            let sent = self.halves.send(buf, self.room, |head, rest| {
                let datagram = Bytes::from([&[0, head], rest].concat());
                quic.datagrams().send(datagram, true)
            });
            sent.map_err(std::io::Error::other)?;
        }
        self.transmit();
        Ok(buf.len())
    }

    fn recv_from(&mut self, buf: &mut [u8]) -> std::io::Result<(usize, SocketAddr)> {
        self.turn();
        while let Some(datagram) = self.quic.datagrams().recv() {
            assert_eq!(datagram[0], 0, "the session's number");
            if let Some(whole) = self.halves.receive(datagram[1..].to_vec()) {
                buf[..whole.len()].copy_from_slice(&whole);
                return Ok((whole.len(), self.quic.remote_address()));
            }
        }
        Err(std::io::ErrorKind::WouldBlock.into())
    }

    fn room(&self) -> usize {
        self.room - 1
    }
}

/// A server for browsers, and what it is reached by.
struct Server {
    host: Host,
    at: SocketAddr,
    certificate: Vec<u8>,
    started: Instant,
    /// Added to its clock.
    ahead_us: u64,
    events: Vec<Event>,
}

fn pem() -> (Vec<u8>, Vec<u8>) {
    let params = rcgen::CertificateParams::new(["localhost".to_owned()]).expect("a name");
    let (certificate, key) = super::self_signed(params).expect("a certificate");
    let pem = |tag, der: &[u8]| pem::encode(&pem::Pem::new(tag, der)).into_bytes();
    (
        pem("CERTIFICATE", &certificate),
        pem("PRIVATE KEY", key.secret_pkcs8_der()),
    )
}

impl Server {
    fn open(password: Option<&str>) -> Self {
        let socket = bind(([127, 0, 0, 1], 0).into()).expect("a socket");
        let at = socket.local_addr().expect("an address");
        let mut host = Host::new(Box::new(socket), password, TIMEOUT_US).expect("entropy");
        let (certificate, key) = pem();
        let identity = Identity::from_pem(&certificate, &key).expect("an identity");
        host.admit_browsers(&identity, 0);
        Self {
            host,
            at,
            certificate,
            started: Instant::now(),
            ahead_us: 0,
            events: Vec::new(),
        }
    }

    fn now(&self) -> u64 {
        self.started.elapsed().as_micros() as u64 + self.ahead_us
    }

    fn turn(&mut self) {
        let now = self.now();
        self.host.poll(now, &mut self.events);
        self.host.flush(now);
    }

    fn page(&self, quality: LinkQuality) -> Page {
        self.page_that_says(quality, session())
    }

    fn page_that_says(&self, quality: LinkQuality, request: Vec<u8>) -> Page {
        let io = Box::new(LinkSim::new(socket(), quality, 3));
        Page::open(io, self.at, &self.certificate, request)
    }

    fn client(&self, page: Page, password: Option<&str>) -> Client {
        Client::new(Box::new(page), self.at, password, TIMEOUT_US).expect("entropy")
    }

    /// Turn until `done`, with `each` in between.
    fn until(&mut self, mut each: impl FnMut(u64), mut done: impl FnMut(&mut Self) -> bool) {
        let begun = Instant::now();
        while !done(self) {
            assert!(begun.elapsed().as_secs() < 30, "{:?}", self.events);
            self.turn();
            each(self.now());
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn socket() -> UdpSocket {
    bind(([127, 0, 0, 1], 0).into()).expect("a socket")
}

fn turn(client: &mut Client, now: u64, events: &mut Vec<Event>) {
    client.poll(now, events);
    client.flush(now);
}

/// The first bytes of the long messages, in the order they came.
fn long(events: &[Event]) -> Vec<u8> {
    let long = events.iter().filter_map(|event| match event {
        Event::Message(_, bytes) if bytes.len() == 1500 => Some(bytes[0]),
        _ => None,
    });
    long.collect()
}

#[test]
fn a_page_and_a_desktop_player_are_served_alike() {
    let poor = LinkQuality {
        loss: 0.1,
        ..LinkQuality::default()
    };
    let mut server = Server::open(Some("secret"));
    let desktop = Box::new(LinkSim::new(socket(), poor, 9));
    let desktop = Client::new(desktop, server.at, Some("secret"), TIMEOUT_US);
    let page = server.page(poor);
    let page = server.client(page, Some("secret"));
    let mut clients = [desktop.expect("entropy"), page];
    let (mut events, mut said) = ([Vec::new(), Vec::new()], [false; 2]);
    let (mut told, mut states) = (0, HashMap::new());
    let begun = Instant::now();
    let all: Vec<u8> = (0..50).collect();
    loop {
        assert!(
            begun.elapsed().as_secs() < 30,
            "{:?}",
            events.map(|e| e.len())
        );
        server.turn();
        let now = server.now();
        let joined = |peer| server.events.contains(&Event::Connected(peer));
        if told == 0 && joined(1) && joined(2) {
            for peer in [1, 2] {
                for i in 0..50 {
                    assert!(server.host.send(peer, Channel::Main, &[i; 1500]));
                }
                told += 1;
            }
        }
        // As large as goes in one piece, and in two.
        let (mut outlets, sockets) = server.host.split(2);
        for (outlet, socket) in outlets.iter_mut().zip(sockets) {
            for size in [outlet.most(), MAX_STATE] {
                outlet.send_state(socket, &vec![7; size], now);
            }
        }
        for ((client, events), said) in clients.iter_mut().zip(&mut events).zip(&mut said) {
            turn(client, now, events);
            if client.connected() && !*said {
                *said = true;
                for i in 0..50 {
                    assert!(client.send(Channel::Main, &[i; 1500]));
                    client.send_loose(&[i; MAX_STATE], now);
                }
            }
        }
        for (at, events) in events.iter().enumerate() {
            let sizes = events.iter().filter_map(|event| match event {
                Event::State(HOST, bytes) => Some((bytes.len(), bytes.len())),
                _ => None,
            });
            let sizes = sizes.fold((0, usize::MAX, 0), |(n, least, most), (a, b)| {
                (n + 1, least.min(a), most.max(b))
            });
            states.insert(at, sizes);
        }
        let heard = |peer| {
            let of = server.events.iter().filter_map(|event| match event {
                Event::Message(from, bytes) if *from == peer => Some(bytes[0]),
                _ => None,
            });
            of.collect::<Vec<u8>>() == all
        };
        let came = events.iter().all(|events| long(events) == all);
        if came && heard(1) && heard(2) && states.values().all(|(count, ..)| *count > 100) {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let whole = MAX_STATE;
    assert_eq!((states[&0].1, states[&0].2), (whole, whole));
    assert!((1050..whole).contains(&states[&1].1), "{states:?}");
    assert_eq!(states[&1].2, whole, "in two halves");
    let loose = |peer| {
        let is = |e: &&Event| matches!(e, Event::Loose(p, b) if *p == peer && b.len() == MAX_STATE);
        server.events.iter().filter(is).count()
    };
    for count in [loose(1), loose(2)] {
        assert!((20..=50).contains(&count), "sent once each: {count}");
    }
    let bindings = [1, 2].map(|peer| server.host.binding(peer));
    let mut known = clients.each_ref().map(Client::binding);
    if bindings[0] != known[0] {
        known.reverse();
    }
    assert_eq!(bindings, known);
}

#[test]
fn a_page_that_is_closed_is_gone_at_once() {
    let mut server = Server::open(None);
    let page = server.page(LinkQuality::default());
    let mut client = server.client(page, None);
    let mut events = Vec::new();
    let joined = |s: &mut Server| s.events.contains(&Event::Connected(1));
    server.until(|now| turn(&mut client, now, &mut events), joined);
    // The browser says so for a page it closes.
    server.turn();
    let mut page = server.page(LinkQuality::default());
    let mut second = Vec::new();
    std::mem::swap(&mut second, &mut events);
    let begun = Instant::now();
    while page.answer.is_empty() {
        assert!(begun.elapsed().as_secs() < 10);
        server.turn();
        page.turn();
    }
    page.quic.close(Instant::now(), 0u32.into(), Bytes::new());
    page.transmit();
    server.until(
        |now| turn(&mut client, now, &mut events),
        |s| {
            s.host
                .browsers
                .as_mut()
                .is_some_and(|b| b.players().count() == 1 && b.sessions.len() == 1)
        },
    );
    // The host's goodbye ends the session.
    let now = server.now();
    server.host.disconnect(1, now);
    server.until(|_| (), |s| s.host.is_empty());
}

#[test]
fn who_does_not_join_is_not_kept() {
    let mut server = Server::open(Some("secret"));
    let page = server.page(LinkQuality::default());
    let mut client = server.client(page, Some("guess"));
    let mut events = Vec::new();
    let mut turns = 0;
    server.until(
        |now| turn(&mut client, now, &mut events),
        |s| {
            turns += 1;
            turns > 500 && s.host.browsers.as_mut().is_some_and(|b| !b.is_empty())
        },
    );
    assert!(events.is_empty() && server.events.is_empty());
    server.ahead_us = JOINS_WITHIN_US;
    server.until(|_| (), |s| s.host.is_empty());
}

#[test]
fn only_a_session_is_taken() {
    let mut server = Server::open(None);
    let get = request(&[(":method", "GET"), (":scheme", "https"), (":path", "/")]);
    let garbage = vec![0xff; 3000];
    for request in [get, garbage] {
        let mut page = server.page_that_says(LinkQuality::default(), request);
        for _ in 0..300 {
            server.turn();
            page.turn();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(page.stream.is_some() && page.answer.is_empty());
        let _ = page
            .quic
            .datagrams()
            .send(Bytes::from_static(b"\0\0PSH1\x01"), true);
    }
    let sessions = server
        .host
        .browsers
        .as_mut()
        .expect("browsers")
        .sessions
        .len();
    assert_eq!(
        sessions, 2,
        "both have ten seconds to ask for something else"
    );
}

#[test]
fn noise_costs_nothing() {
    let mut server = Server::open(None);
    let mut from = socket();
    let mut random = 1u64;
    let mut next = || {
        random = random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (random >> 33) as u8
    };
    for round in 0..5000 {
        let mut bytes: Vec<u8> = (0..usize::from(next()) * 5).map(|_| next()).collect();
        // Half of them look like the first packet of a connection.
        if round % 2 == 0 && bytes.len() > 6 {
            bytes.resize(1200, 0);
            bytes[..5].copy_from_slice(&[0xc3, 0, 0, 0, 1]);
        }
        let _ = Datagrams::send_to(&mut from, &bytes, server.at);
        if round % 50 == 0 {
            server.turn();
        }
    }
    server.turn();
    assert!(server.events.is_empty() && server.host.is_empty());
}

/// A certificate is renewed while a game goes on.
#[test]
fn a_new_certificate_is_shown_to_who_comes_from_then_on() {
    let mut server = Server::open(None);
    let mut events = Vec::new();
    let first = server.page(LinkQuality::default());
    let mut first = server.client(first, None);
    let each = |now| turn(&mut first, now, &mut events);
    server.until(each, |server| server.events.contains(&Event::Connected(1)));

    let (certificate, key) = pem();
    let identity = Identity::from_pem(&certificate, &key).expect("an identity");
    let now = server.now();
    server.host.admit_browsers(&identity, now);
    // Who trusts the new certificate alone.
    server.certificate = certificate;
    let second = server.page(LinkQuality::default());
    let mut second = server.client(second, None);
    let each = |now| {
        turn(&mut first, now, &mut events);
        turn(&mut second, now, &mut events);
    };
    server.until(each, |server| server.events.contains(&Event::Connected(2)));
    assert!(first.connected() && second.connected(), "the first stays");
}

#[test]
fn a_certificate_made_here_is_one_a_browser_takes_by_its_hash() {
    let (one, other) = (Identity::made_here(), Identity::made_here());
    let (one, other) = (one.expect("one"), other.expect("another"));
    assert_eq!(one.hash().len(), 64);
    assert_ne!(one.hash(), other.hash());
    const { assert!(HOLDS_AT_MOST_TWO_WEEKS) };
    let (certificate, key) = pem();
    assert!(matches!(
        Identity::from_pem(b"", &key),
        Err(IdentityError::Empty)
    ));
    assert!(Identity::from_pem(&certificate, b"").is_err());
    let (_, another) = pem();
    assert!(Identity::from_pem(&certificate, &another).is_err());
}

const HOLDS_AT_MOST_TWO_WEEKS: bool = identity::HOLDS.whole_days() < 14;

/// `cargo test --release -p pulsar_net --lib -- --ignored --nocapture costs`
#[test]
#[ignore = "a measurement"]
fn what_a_page_costs() {
    const PLAYERS: usize = 100;
    const SENDS: u32 = 300;
    for pages in [false, true] {
        let mut server = Server::open(None);
        let mut clients: Vec<Client> = (0..PLAYERS)
            .map(|_| match pages {
                true => server.client(server.page(LinkQuality::default()), None),
                false => Client::new(Box::new(socket()), server.at, None, TIMEOUT_US).expect("one"),
            })
            .collect();
        let mut events = Vec::new();
        server.until(
            |now| {
                clients
                    .iter_mut()
                    .for_each(|client| turn(client, now, &mut events))
            },
            |s| s.host.split(1).0.len() == PLAYERS,
        );
        let (mut polls, mut sends) = (Duration::ZERO, Duration::ZERO);
        let before = server.host.traffic();
        for _ in 0..SENDS {
            let now = server.now();
            let begun = Instant::now();
            server.host.poll(now, &mut events);
            polls += begun.elapsed();
            let begun = Instant::now();
            let (mut outlets, sockets) = server.host.split(1);
            for outlet in &mut outlets {
                outlet.send_state(&mut sockets[0], &[7; 1000], now);
                outlet.flush(&mut sockets[0], now);
            }
            sends += begun.elapsed();
            for client in &mut clients {
                client.send_state(&[7; 40], now);
                turn(client, now, &mut events);
            }
            events.clear();
        }
        let after = server.host.traffic();
        let each = |time: Duration| time.as_secs_f64() * 1e6 / f64::from(SENDS) / PLAYERS as f64;
        println!(
            "pages: {pages}. For a player and a send: {:.1} us to send, {:.1} us to read; {} bytes out in {:.2} datagrams",
            each(sends),
            each(polls),
            (after.sent_bytes - before.sent_bytes) / u64::from(SENDS) / PLAYERS as u64,
            (after.sent - before.sent) as f64 / f64::from(SENDS) / PLAYERS as f64,
        );
    }
}
