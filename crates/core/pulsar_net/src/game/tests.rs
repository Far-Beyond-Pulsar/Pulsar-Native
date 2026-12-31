mod slow;

use std::time::Instant;

use super::*;
use crate::udp::tests::{addr, shim_pair, B};

fn run(
    password: Option<&str>,
    client_password: Option<&str>,
    loss: u64,
) -> (Vec<Event>, Vec<Event>) {
    let (client_io, host_io, _) = shim_pair(loss, 5, 5);
    let mut host = Host::new(Box::new(host_io), password, 10_000_000).expect("entropy");
    let mut client =
        Client::new(Box::new(client_io), addr(B), client_password, 10_000_000).unwrap();
    let (mut at_host, mut at_client) = (Vec::new(), Vec::new());
    let mut queued = false;
    for step in 0..1000u64 {
        let now = step * 20_000;
        client.poll(now, &mut at_client);
        host.poll(now, &mut at_host);
        if !queued && client.connected() {
            for i in 0..50u8 {
                assert!(client.send(Channel::Main, &[i; 1500]));
                client.send_loose(&[i; 9], now);
            }
            queued = true;
        }
        client.flush(now);
        host.flush(now);
    }
    (at_host, at_client)
}

#[test]
fn connects_and_delivers_in_order_under_loss() {
    let (at_host, at_client) = run(Some("secret"), Some("secret"), 25);
    assert_eq!(at_client.first(), Some(&Event::Connected(HOST)));
    let got: Vec<u8> = at_host
        .iter()
        .filter_map(|e| match e {
            Event::Message(_, m) if m.len() == 1500 => Some(m[0]),
            _ => None,
        })
        .collect();
    assert_eq!(got, (0..50).collect::<Vec<u8>>());
    let loose = |e: &&Event| matches!(e, Event::Loose(1, m) if m.len() == 9);
    let loose = at_host.iter().filter(loose).count();
    assert!((10..50).contains(&loose), "sent once each: {loose}");
}

#[test]
fn many_threads_send_state_at_once() {
    const CLIENTS: u32 = 40;
    let host_io = bind(([127, 0, 0, 1], 0).into()).unwrap();
    let server = host_io.local_addr().unwrap();
    let mut host = Host::new(Box::new(host_io), None, 10_000_000).expect("entropy");
    let mut clients: Vec<Client> = (0..CLIENTS)
        .map(|_| {
            let io = bind(([127, 0, 0, 1], 0).into()).unwrap();
            Client::new(Box::new(io), server, None, 10_000_000).unwrap()
        })
        .collect();
    let started = Instant::now();
    let (mut events, mut got) = (Vec::new(), vec![0; CLIENTS as usize]);
    while got.iter().any(|&count| count < 20) {
        assert!(started.elapsed().as_secs() < 20, "{got:?}");
        let now = started.elapsed().as_micros() as u64;
        host.poll(now, &mut events);
        host.flush(now);
        let (mut outlets, sockets) = host.split(4);
        assert_eq!(sockets.len(), 4);
        let share = outlets.len().div_ceil(4).max(1);
        std::thread::scope(|scope| {
            for (outlets, socket) in outlets.chunks_mut(share).zip(sockets) {
                scope.spawn(move || {
                    for outlet in outlets {
                        let peer = outlet.peer().to_be_bytes();
                        outlet.send_state(socket, &peer, now);
                    }
                });
            }
        });
        for (client, got) in clients.iter_mut().zip(&mut got) {
            let mut events = Vec::new();
            client.poll(now, &mut events);
            client.flush(now);
            let states = events.iter().filter(|e| matches!(e, Event::State(..)));
            *got += states.count();
        }
    }
    assert!(host.traffic().sent >= u64::from(CLIENTS) * 20);
    // Each connection has a binding of its own, known at both ends.
    let mut there: Vec<_> = (1..=CLIENTS)
        .filter_map(|peer| host.binding(peer))
        .collect();
    let mut here: Vec<_> = clients.iter().filter_map(Client::binding).collect();
    there.sort_unstable();
    here.sort_unstable();
    assert_eq!(there, here);
    here.dedup();
    assert_eq!(here.len(), CLIENTS as usize);
    // A client that says it is done is not found again.
    let peers = events.iter().filter_map(|event| match event {
        Event::Connected(peer) => Some(*peer),
        _ => None,
    });
    for peer in peers.collect::<Vec<_>>() {
        host.disconnect(peer, 0);
    }
    assert!(host.split(1).0.is_empty());
    assert!(host.is_empty());
}

#[test]
fn a_wrong_password_never_connects() {
    let (at_host, at_client) = run(Some("secret"), Some("guess"), 0);
    assert!(at_host.is_empty());
    assert!(!at_client.contains(&Event::Connected(HOST)));
}

#[test]
fn a_forged_cookie_does_not_keep_a_client_out() {
    let (client_io, mut host_io, cut) = shim_pair(0, 0, 0);
    // What somebody else sends in the host's name.
    let forged = handshake_datagram(5, &[9; door::COOKIE]);
    host_io.send_to(&forged, addr(B)).expect("it is sent");
    let mut host = Host::new(Box::new(host_io), None, 10_000_000).expect("entropy");
    let mut client = Client::new(Box::new(client_io), addr(B), None, 10_000_000).unwrap();
    let (mut at_host, mut at_client) = (Vec::new(), Vec::new());
    client.flush(0);
    *cut.lock() = true;
    host.poll(0, &mut at_host);
    *cut.lock() = false;
    for step in 1..60 {
        let now = step * 50_000;
        client.poll(now, &mut at_client);
        host.poll(now, &mut at_host);
        client.flush(now);
        host.flush(now);
        assert!(
            step > 10 || !client.connected(),
            "the forged one is refused"
        );
    }
    assert!(client.connected());
}

#[test]
fn who_asks_is_told_and_cannot_be_used_to_flood() {
    let (asker_io, host_io, _) = shim_pair(0, 0, 0);
    let mut host = Host::new(Box::new(host_io), None, 10_000_000).expect("entropy");
    let mut question = Question::new(Box::new(asker_io), addr(B)).expect("entropy");
    let mut events = Vec::new();

    // A host with nothing to say is silent.
    assert_eq!(question.poll(0), None);
    host.poll(0, &mut events);
    assert_eq!(question.poll(10_000), None);

    host.set_status(b"here");
    assert_eq!(question.poll(1_000_000), None, "asked again");
    host.poll(1_000_000, &mut events);
    let answer = question.poll(1_030_000).expect("answered");
    assert_eq!(answer.status, b"here");
    assert_eq!(answer.trip_us, 30_000);
    assert!(events.is_empty(), "asking is not joining");

    // A status that is too long is not taken: the last one stays.
    host.set_status(&[1; MAX_STATUS + 1]);
    let (asker_io, host_io, _) = shim_pair(0, 0, 0);
    let mut other = Host::new(Box::new(host_io), None, 10_000_000).expect("entropy");
    other.set_status(&[1; MAX_STATUS]);
    other.set_status(&[2; MAX_STATUS + 1]);
    let mut question = Question::new(Box::new(asker_io), addr(B)).expect("entropy");
    question.poll(0);
    other.poll(0, &mut events);
    let answer = question.poll(10_000).expect("answered");
    assert_eq!(answer.status, [1; MAX_STATUS]);
}
