//! Secure TCP and the UDP lane over real loopback sockets: handshake success
//! and failure, tamper and replay through a recording proxy, garbage and
//! stalled peers, revocation, UDP use and the TCP fallback.

use super::conn::{Conn, Link, Stage, UdpCfg};
use super::*;
use crate::secure;
use crate::udp;
use parking_lot::Mutex;
use std::io::{Read, Write};
use std::net::Shutdown;
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::time::Instant;

const TOKEN: &str = "correct-horse-battery-staple-token";

struct Rig {
    host: TcpHost,
    client: TcpClient,
    ids: Vec<ConnId>,
    host_rx: Vec<Vec<u8>>,
    client_rx: Vec<Vec<u8>>,
    host_closed: Vec<ConnId>,
}

impl Rig {
    fn pump(&mut self) {
        let new = self.host.accept();
        self.ids.extend(new);
        for id in self.ids.clone() {
            self.host.recv(id, &mut self.host_rx);
        }
        self.client.recv(&mut self.client_rx);
        self.host_closed.extend(self.host.closed());
        std::thread::sleep(Duration::from_millis(1));
    }
    fn until(&mut self, what: &str, f: impl Fn(&Rig) -> bool) {
        let end = Instant::now() + Duration::from_secs(6);
        while Instant::now() < end {
            self.pump();
            if f(self) {
                return;
            }
        }
        panic!("timed out waiting for: {what}");
    }
    fn settle(&mut self, ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            self.pump();
        }
    }
}

fn host_with(roster: &Roster, udp: bool) -> (TcpHost, String) {
    let host = listen_secure("127.0.0.1:0", 8, roster.clone(), udp).unwrap();
    let addr = host.local_addr().unwrap().to_string();
    (host, addr)
}

fn rig(secret: &str, udp: bool, opts: ClientOpts) -> Rig {
    let roster = Roster::new(Some(TOKEN));
    rig_with(&roster, secret, udp, opts)
}

fn rig_with(roster: &Roster, secret: &str, udp: bool, opts: ClientOpts) -> Rig {
    let (host, addr) = host_with(roster, udp);
    let client = connect_secure(&addr, Duration::from_secs(2), secret, opts).unwrap();
    Rig {
        host,
        client,
        ids: Vec::new(),
        host_rx: Vec::new(),
        client_rx: Vec::new(),
        host_closed: Vec::new(),
    }
}

fn ready(r: &mut Rig) {
    r.until("secure channel", |r| {
        r.client.is_secure()
            && r.ids
                .first()
                .is_some_and(|id| r.host.identity(*id).is_some())
    });
}

#[test]
fn secure_connection_carries_frames_both_ways() {
    let mut r = rig(TOKEN, false, ClientOpts::default());
    ready(&mut r);
    let id = r.ids[0];
    assert_eq!(r.host.identity(id), Some(0));
    r.client.send(Lane::Reliable, b"from-client");
    r.host.send(id, Lane::Reliable, b"from-host");
    r.until("both frames", |r| {
        !r.host_rx.is_empty() && !r.client_rx.is_empty()
    });
    assert_eq!(r.host_rx, vec![b"from-client".to_vec()]);
    assert_eq!(r.client_rx, vec![b"from-host".to_vec()]);
}

#[test]
fn frames_queued_before_the_handshake_finishes_arrive_in_order() {
    let mut r = rig(TOKEN, false, ClientOpts::default());
    for i in 0..20u8 {
        r.client.send(Lane::Reliable, &[i; 50]);
    }
    r.until("20 frames", |r| r.host_rx.len() == 20);
    assert!(r
        .host_rx
        .iter()
        .enumerate()
        .all(|(i, f)| f == &vec![i as u8; 50]));
}

#[test]
fn a_big_frame_crosses_in_pieces() {
    let mut r = rig(TOKEN, false, ClientOpts::default());
    ready(&mut r);
    let big = vec![0xabu8; 3 << 20];
    r.client.send(Lane::Reliable, &big);
    r.until("big frame", |r| !r.host_rx.is_empty());
    assert_eq!(r.host_rx[0], big);
    // Over the limit is not sent at all.
    r.client.send(Lane::Reliable, &vec![0u8; MAX_FRAME + 1]);
    r.settle(50);
    assert_eq!(r.host_rx.len(), 1);
}

#[test]
fn a_wrong_token_is_refused_and_both_sides_see_it() {
    let mut r = rig("not-the-token", false, ClientOpts::default());
    r.client.send(Lane::Reliable, b"should never arrive");
    r.until("client closed", |r| !r.client.is_open());
    r.settle(50);
    assert!(r.host_rx.is_empty());
    assert!(!r.client.is_secure());
    assert!(r.client.error().is_some() || !r.host_closed.is_empty());
    assert!(!r.host_closed.is_empty(), "the host dropped the connection");
}

#[test]
fn a_host_that_does_not_know_the_token_is_refused_by_the_client() {
    // The "host" accepts the client's hello for a different secret.
    let other = Roster::new(Some("a-different-token"));
    let mut r = rig_with(&other, TOKEN, false, ClientOpts::default());
    r.until("client closed", |r| !r.client.is_open());
    assert!(r.host_rx.is_empty());
}

/// A TCP forwarder that records both directions and can edit or replay the
/// client-to-host stream.
#[derive(Clone, Copy)]
enum Meddle {
    Pass,
    FlipByteAt(usize),
    ReplayAfter(usize),
}

struct Proxy {
    addr: String,
    c2s: Arc<Mutex<Vec<u8>>>,
    s2c: Arc<Mutex<Vec<u8>>>,
}

fn proxy(upstream: String, meddle: Meddle) -> Proxy {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let c2s = Arc::new(Mutex::new(Vec::new()));
    let s2c = Arc::new(Mutex::new(Vec::new()));
    let (a, b) = (c2s.clone(), s2c.clone());
    std::thread::spawn(move || {
        let Ok((client, _)) = listener.accept() else {
            return;
        };
        let Ok(server) = TcpStream::connect(&upstream) else {
            return;
        };
        let (mut c_r, mut c_w) = (client.try_clone().unwrap(), client);
        let (mut s_r, mut s_w) = (server.try_clone().unwrap(), server);
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = s_r.read(&mut buf) {
                if n == 0 {
                    break;
                }
                b.lock().extend_from_slice(&buf[..n]);
                if c_w.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            let _ = c_w.shutdown(Shutdown::Both);
        });
        let mut buf = [0u8; 4096];
        let mut seen = 0usize;
        let mut replayed = false;
        while let Ok(n) = c_r.read(&mut buf) {
            if n == 0 {
                break;
            }
            let mut chunk = buf[..n].to_vec();
            if let Meddle::FlipByteAt(at) = meddle {
                if (seen..seen + n).contains(&at) {
                    chunk[at - seen] ^= 0x10;
                }
            }
            a.lock().extend_from_slice(&chunk);
            seen += n;
            if s_w.write_all(&chunk).is_err() {
                break;
            }
            if let Meddle::ReplayAfter(at) = meddle {
                if !replayed && seen >= at {
                    replayed = true;
                    let all = a.lock().clone();
                    let _ = s_w.write_all(&all[all.len() - 40..]);
                }
            }
        }
        let _ = s_w.shutdown(Shutdown::Both);
    });
    Proxy { addr, c2s, s2c }
}

fn through_proxy(meddle: Meddle) -> (Rig, Proxy) {
    let roster = Roster::new(Some(TOKEN));
    let (host, upstream) = host_with(&roster, false);
    let p = proxy(upstream, meddle);
    let client = connect_secure(
        &p.addr,
        Duration::from_secs(2),
        TOKEN,
        ClientOpts {
            udp: false,
            ..Default::default()
        },
    )
    .unwrap();
    (
        Rig {
            host,
            client,
            ids: Vec::new(),
            host_rx: Vec::new(),
            client_rx: Vec::new(),
            host_closed: Vec::new(),
        },
        p,
    )
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn nothing_secret_or_readable_crosses_the_wire() {
    let (mut r, p) = through_proxy(Meddle::Pass);
    let marker = b"MARKER-PAYLOAD-0123456789-abcdefghij";
    r.client.send(Lane::Reliable, marker);
    ready(&mut r);
    r.host.send(r.ids[0], Lane::Reliable, marker);
    r.until("frames", |r| {
        !r.host_rx.is_empty() && !r.client_rx.is_empty()
    });
    assert_eq!(r.host_rx[0], marker);
    for stream in [&p.c2s, &p.s2c] {
        let s = stream.lock();
        assert!(!contains(&s, TOKEN.as_bytes()), "the token is on the wire");
        assert!(
            !contains(&s, &marker[..12]),
            "payload is readable on the wire"
        );
    }
}

#[test]
fn a_flipped_byte_in_a_record_closes_the_connection_and_delivers_nothing_forged() {
    // 62 + 34 handshake bytes, then records: byte 400 is inside one.
    let (mut r, _p) = through_proxy(Meddle::FlipByteAt(400));
    ready(&mut r);
    for i in 0..10u8 {
        r.client.send(Lane::Reliable, &[i; 100]);
    }
    r.until("host drops the peer", |r| !r.host_closed.is_empty());
    assert!(r.host_rx.len() < 10);
    assert!(
        r.host_rx
            .iter()
            .enumerate()
            .all(|(i, f)| f == &vec![i as u8; 100]),
        "only authentic frames got through"
    );
}

#[test]
fn replayed_bytes_close_the_connection() {
    let (mut r, _p) = through_proxy(Meddle::ReplayAfter(500));
    ready(&mut r);
    for i in 0..10u8 {
        r.client.send(Lane::Reliable, &[i; 100]);
    }
    r.until("host drops the peer", |r| !r.host_closed.is_empty());
    assert!(r.host_rx.len() <= 10);
    assert!(
        r.host_rx
            .iter()
            .enumerate()
            .all(|(i, f)| f == &vec![i as u8; 100]),
        "no frame was delivered twice or forged"
    );
}

#[test]
fn a_flipped_byte_in_the_handshake_fails_it() {
    for at in [3usize, 20, 61, 62 + 10] {
        let (mut r, _p) = through_proxy(Meddle::FlipByteAt(at));
        r.client.send(Lane::Reliable, b"x");
        r.until("closed", |r| {
            !r.client.is_open() || !r.host_closed.is_empty()
        });
        r.settle(30);
        assert!(r.host_rx.is_empty(), "flip at {at}");
        assert!(!r.client.is_secure() || !r.client.is_open());
    }
}

fn raw_to(host: &TcpHost) -> TcpStream {
    let s = TcpStream::connect(host.local_addr().unwrap()).unwrap();
    s.set_nodelay(true).unwrap();
    s
}

#[test]
fn garbage_truncated_and_oversized_input_closes_the_connection_without_harm() {
    let roster = Roster::new(Some(TOKEN));
    let mut host = listen_secure("127.0.0.1:0", 8, roster.clone(), false).unwrap();
    let addr = host.local_addr().unwrap().to_string();
    let mut inputs: Vec<Vec<u8>> = vec![
        vec![],
        vec![0xff; 4096],
        vec![0xff, 0xff, 0, 0],              // declares 65535 handshake bytes
        vec![0, 62, b'P', b'C', b'S', b'1'], // truncated hello, then silence
        b"GET / HTTP/1.1\r\n\r\n".to_vec(),
        (0..2000u32)
            .map(|i| (i.wrapping_mul(2654435761) >> 24) as u8)
            .collect(),
    ];
    let mut hello = vec![0u8, 60];
    hello.extend_from_slice(b"PCS1");
    hello.extend_from_slice(&[0u8; 56]); // id 0, all-zero public key: refused
    inputs.push(hello);
    let mut out = Vec::new();
    let mut streams = Vec::new();
    for input in &inputs {
        let mut s = raw_to(&host);
        let _ = s.write_all(input);
        streams.push(s);
    }
    let end = Instant::now() + Duration::from_millis(400);
    let mut ids = Vec::new();
    while Instant::now() < end {
        ids.extend(host.accept());
        for id in ids.clone() {
            host.recv(id, &mut out);
        }
        host.closed();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(out.is_empty(), "no frame came out of junk");
    // The host still works for an honest client afterwards.
    drop(streams);
    let mut client = connect_secure(
        &addr,
        Duration::from_secs(2),
        TOKEN,
        ClientOpts {
            udp: false,
            ..Default::default()
        },
    )
    .unwrap();
    let mut crx = Vec::new();
    let end = Instant::now() + Duration::from_secs(4);
    while Instant::now() < end && !client.is_secure() {
        for id in host.accept() {
            ids.push(id);
        }
        for id in ids.clone() {
            host.recv(id, &mut out);
        }
        client.recv(&mut crx);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(client.is_secure());
}

#[test]
fn a_stalled_handshake_is_dropped_and_frees_its_slot() {
    let roster = Roster::new(Some(TOKEN));
    let mut host = listen_secure("127.0.0.1:0", 2, roster, false).unwrap();
    host.set_handshake_timeout(Duration::from_millis(100));
    let s1 = raw_to(&host);
    let s2 = raw_to(&host);
    let mut closed = Vec::new();
    let end = Instant::now() + Duration::from_secs(2);
    while Instant::now() < end && closed.len() < 2 {
        host.accept();
        closed.extend(host.closed());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(closed.len(), 2, "both stalled connections were dropped");
    drop((s1, s2));
}

#[test]
fn input_flood_is_bounded_per_connection() {
    let roster = Roster::new(Some(TOKEN));
    let host = listen_secure("127.0.0.1:0", 2, roster.clone(), false).unwrap();
    let pair = TcpStream::connect(host.local_addr().unwrap()).unwrap();
    let stream = loop {
        if let Ok((s, _)) = host.listener.accept() {
            break s;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let mut conn = Conn::base(
        stream,
        Link::Hs(Stage::ServerAwaitHello),
        UdpCfg::Off,
        Duration::from_secs(5),
    )
    .unwrap();
    let mut rng = udp::tests::Rng(77);
    let mut out = Vec::new();
    for _ in 0..2000 {
        let n = (rng.next() % 300) as usize;
        let junk: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
        conn.ingest(&junk, Some(&roster), &mut out);
        assert!(
            conn.inbox.len() <= 2 + secure::HS_MAX + 300,
            "handshake buffer grew to {}",
            conn.inbox.len()
        );
        if !conn.open {
            break;
        }
    }
    assert!(out.is_empty());
    assert!(!conn.open, "junk in the handshake ends the connection");
    drop(pair);
}

#[test]
fn a_credential_names_one_participant_and_revoking_it_closes_that_connection_only() {
    let roster = Roster::new(Some(TOKEN));
    let alice = roster.issue("alice").unwrap();
    let bob = roster.issue("bob").unwrap();
    let (mut host, addr) = host_with(&roster, false);
    let opts = || ClientOpts {
        udp: false,
        ..Default::default()
    };
    let mut ca = connect_secure(&addr, Duration::from_secs(2), &alice, opts()).unwrap();
    let mut cb = connect_secure(&addr, Duration::from_secs(2), &bob, opts()).unwrap();
    let (mut ids, mut rx, mut crx) = (Vec::new(), Vec::new(), Vec::new());
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end && !(ca.is_secure() && cb.is_secure()) {
        ids.extend(host.accept());
        for id in ids.clone() {
            host.recv(id, &mut rx);
        }
        ca.recv(&mut crx);
        cb.recv(&mut crx);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(ca.is_secure() && cb.is_secure());
    let names: Vec<Option<String>> = ids
        .iter()
        .map(|id| host.identity(*id).and_then(|i| roster.name_of(i)))
        .collect();
    assert!(names.contains(&Some("alice".into())) && names.contains(&Some("bob".into())));
    let alice_id = Secret::parse(&alice).id;
    assert!(roster.revoke(alice_id));
    let end = Instant::now() + Duration::from_secs(3);
    let mut gone = Vec::new();
    while Instant::now() < end && ca.is_open() {
        host.accept();
        gone.extend(host.closed());
        ca.recv(&mut crx);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!ca.is_open(), "alice was cut off");
    assert!(cb.is_open(), "bob was not");
    assert_eq!(gone.len(), 1);
    // And alice cannot come back; the shared token still works until it is turned off.
    let mut again = connect_secure(&addr, Duration::from_secs(2), &alice, opts()).unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end && again.is_open() {
        ids.extend(host.accept());
        for id in ids.clone() {
            host.recv(id, &mut rx);
        }
        again.recv(&mut crx);
        host.closed();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!again.is_open());
    roster.set_shared_token(None);
    let mut shared = connect_secure(&addr, Duration::from_secs(2), TOKEN, opts()).unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end && shared.is_open() {
        ids.extend(host.accept());
        for id in ids.clone() {
            host.recv(id, &mut rx);
        }
        shared.recv(&mut crx);
        host.closed();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!shared.is_open(), "the shared token is off");
}

#[test]
fn kick_closes_a_secure_connection() {
    let mut r = rig(TOKEN, false, ClientOpts::default());
    ready(&mut r);
    let id = r.ids[0];
    r.host.kick(id);
    r.until("client sees the close", |r| !r.client.is_open());
}

#[test]
fn lossy_frames_take_udp_when_it_is_reachable() {
    let mut r = rig(TOKEN, true, ClientOpts::default());
    ready(&mut r);
    r.until("udp up", |r| r.client.udp_up());
    let id = r.ids[0];
    r.until("host sees udp", |r| r.host.udp_up(id));
    let before = r.client.udp_stats().unwrap();
    for i in 0..30u8 {
        r.client.send(Lane::Lossy, &[i; 80]);
        r.host.send(id, Lane::Lossy, &[i; 60]);
    }
    r.until("frames both ways", |r| {
        r.host_rx.len() >= 25 && r.client_rx.len() >= 25
    });
    let after = r.client.udp_stats().unwrap();
    assert_eq!(
        after.fell_back, before.fell_back,
        "nothing needed the TCP fallback"
    );
    assert!(after.sent >= before.sent + 30);
    assert!(r.host.udp_stats(id).unwrap().received >= 25);
    // A frame too big for a datagram still arrives, over TCP.
    let big = vec![9u8; udp::MAX_PAYLOAD + 100];
    r.client.send(Lane::Lossy, &big);
    r.until("big lossy frame", |r| {
        r.host_rx.iter().any(|f| f.len() == big.len())
    });
    assert!(r.client.udp_stats().unwrap().fell_back > before.fell_back);
}

#[test]
fn lossy_frames_fall_back_to_tcp_when_the_host_has_no_udp() {
    let mut r = rig(
        TOKEN,
        false,
        ClientOpts {
            probe_timeout: Duration::from_millis(300),
            ..Default::default()
        },
    );
    ready(&mut r);
    r.settle(500);
    assert!(!r.client.udp_up(), "no one answered the probes");
    for i in 0..30u8 {
        r.client.send(Lane::Lossy, &[i; 80]);
    }
    r.until("all 30 over tcp", |r| r.host_rx.len() == 30);
    assert!(r
        .host_rx
        .iter()
        .enumerate()
        .all(|(i, f)| f == &vec![i as u8; 80]));
    assert!(r.client.udp_stats().unwrap().fell_back >= 30);
}

#[test]
fn a_blackholed_udp_path_falls_back_and_the_session_keeps_working() {
    let (cut_io, _peer, cut) = udp::tests::shim_pair(0, 0, 0);
    *cut.lock() = true;
    let opts = ClientOpts {
        probe_timeout: Duration::from_millis(300),
        udp_io: Some(Box::new(cut_io)),
        ..Default::default()
    };
    let mut r = rig(TOKEN, true, opts);
    ready(&mut r);
    r.settle(500);
    assert!(!r.client.udp_up());
    r.client.send(Lane::Lossy, b"pose");
    r.host.send(r.ids[0], Lane::Lossy, b"pose-back");
    r.until("both over tcp", |r| {
        r.host_rx.contains(&b"pose".to_vec()) && r.client_rx.contains(&b"pose-back".to_vec())
    });
}

#[test]
fn datagrams_for_unknown_sessions_and_forged_ones_are_ignored_by_the_host() {
    let mut r = rig(TOKEN, true, ClientOpts::default());
    ready(&mut r);
    let host_addr = r.host.local_addr().unwrap();
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut rng = udp::tests::Rng(5);
    for _ in 0..200 {
        let n = 1 + (rng.next() % 1300) as usize;
        let junk: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
        let _ = sock.send_to(&junk, host_addr);
    }
    r.settle(100);
    assert!(r.host_rx.is_empty());
    assert!(r.client.is_open() && !r.host_closed.contains(&r.ids[0]));
}
