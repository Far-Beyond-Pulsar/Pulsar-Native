//! A host and a client over a narrow link, in made-up time.

use crate::udp::HEADERS;
use std::collections::VecDeque;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;

use parking_lot::Mutex;

use super::super::*;
use crate::udp::tests::{addr, Rng, A, B};

const FRAME_US: u64 = 16_000;
/// Two frames.
const SEND_US: u64 = 32_000;

/// One direction: datagrams and when they arrive.
#[derive(Default)]
struct Lane {
    now_us: u64,
    free_us: f64,
    waiting: VecDeque<(u64, Vec<u8>)>,
}

/// One end of a link in made-up time.
struct Slow {
    out: Arc<Mutex<Lane>>,
    inward: Arc<Mutex<Lane>>,
    peer: SocketAddr,
    bytes_per_s: f64,
    delay_us: u64,
    loss: u64,
    rng: Rng,
}

impl Datagrams for Slow {
    fn send_to(&mut self, datagram: &[u8], _to: SocketAddr) -> io::Result<usize> {
        let mut lane = self.out.lock();
        let now = lane.now_us as f64;
        let free = lane.free_us.max(now);
        if free - now <= 400_000.0 && !self.rng.pct(self.loss) {
            lane.free_us = free + (datagram.len() + HEADERS) as f64 * 1e6 / self.bytes_per_s;
            let arrives = lane.free_us as u64 + self.delay_us;
            lane.waiting.push_back((arrives, datagram.to_vec()));
        }
        Ok(datagram.len())
    }

    fn recv_from(&mut self, buffer: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        let mut lane = self.inward.lock();
        let now = lane.now_us;
        let (_, datagram) = (lane.waiting)
            .pop_front_if(|(at, _)| *at <= now)
            .ok_or(io::ErrorKind::WouldBlock)?;
        buffer[..datagram.len()].copy_from_slice(&datagram);
        Ok((datagram.len(), self.peer))
    }
}

struct Pair {
    host: Host,
    client: Client,
    lanes: [Arc<Mutex<Lane>>; 2],
    now_us: u64,
    /// Bytes of state that are due.
    owed: f64,
    at_host: Vec<Event>,
    at_client: Vec<Event>,
}

impl Pair {
    fn new(bytes_per_s: f64, delay_us: u64, loss: u64) -> Self {
        let lanes: [Arc<Mutex<Lane>>; 2] = Default::default();
        let end = |out: usize, peer, seed| Slow {
            out: lanes[out].clone(),
            inward: lanes[1 - out].clone(),
            peer: addr(peer),
            bytes_per_s,
            delay_us,
            loss,
            rng: Rng(seed),
        };
        let host = Host::new(Box::new(end(0, A, 7)), None, 10_000_000).expect("entropy");
        let client = Client::new(Box::new(end(1, B, 9)), addr(B), None, 10_000_000);
        let mut pair = Self {
            host,
            client: client.expect("entropy"),
            lanes,
            now_us: 0,
            owed: 0.0,
            at_host: Vec::new(),
            at_client: Vec::new(),
        };
        while !pair.client.connected() {
            pair.frame();
            assert!(pair.now_us < 5_000_000, "it does not connect");
        }
        pair.at_client.clear();
        pair
    }

    fn frame(&mut self) {
        self.now_us += FRAME_US;
        for lane in &self.lanes {
            lane.lock().now_us = self.now_us;
        }
        self.client.poll(self.now_us, &mut self.at_client);
        self.host.poll(self.now_us, &mut self.at_host);
        self.client.flush(self.now_us);
        self.host.flush(self.now_us);
    }

    /// Send the client as much state as is allowed, `wanted` bytes a second
    /// at most, in datagrams of `size` that say when they left.
    fn state(&mut self, wanted: f64, size: usize) {
        let now = self.now_us;
        if !now.is_multiple_of(SEND_US) {
            return;
        }
        let (mut outlets, sockets) = self.host.split(1);
        for outlet in &mut outlets {
            let mut may = outlet.allowance(now);
            // What waits for long is overtaken by newer state.
            self.owed = (self.owed + wanted * SEND_US as f64 / 1e6).min(wanted / 10.0);
            while self.owed >= size as f64 {
                let cost = size + 80;
                if may < cost {
                    outlet.held_back();
                    break;
                }
                may -= cost;
                self.owed -= size as f64;
                let mut state = vec![0; size];
                state[..8].copy_from_slice(&now.to_be_bytes());
                outlet.send_state(&mut sockets[0], &state, now);
            }
        }
    }
}

/// How old state is when it comes, on average, in ms, and how much of it, in
/// bytes a second.
fn play(pair: &mut Pair, wanted: f64, size: usize, seconds: u64) -> (f64, f64) {
    let (mut age, mut count) = (0, 0);
    for _ in 0..seconds * 1_000_000 / FRAME_US {
        pair.frame();
        pair.state(wanted, size);
        for event in pair.at_client.drain(..) {
            if let Event::State(_, state) = event {
                let sent = state.first_chunk().expect("a time");
                age += pair.now_us - u64::from_be_bytes(*sent);
                count += 1;
            }
        }
    }
    let count = count as f64;
    (
        age as f64 / 1000.0 / count,
        count * size as f64 / seconds as f64,
    )
}

#[test]
fn state_stays_early_on_a_narrow_link() {
    for (width, loss, size) in [(12_000.0, 0, 400), (12_000.0, 5, 400), (40_000.0, 5, 600)] {
        let mut pair = Pair::new(width, 40_000, loss);
        play(&mut pair, 15_000.0, size, 10);
        let (age, bytes) = play(&mut pair, 15_000.0, size, 30);
        assert!(age < 150.0, "{age} ms at {width}, {loss}%");
        let most = width.min(15_000.0) * (1.0 - loss as f64 / 100.0);
        assert!(bytes > most * 0.7, "{bytes} B/s at {width}, {loss}%");
    }
}

/// When the client has these messages, in ms from now.
fn hear(pair: &mut Pair, messages: &[Vec<u8>], state: f64) -> Vec<u64> {
    let start = pair.now_us;
    let mut came = vec![None; messages.len()];
    while came.contains(&None) {
        pair.frame();
        pair.state(state, 400);
        for event in pair.at_client.drain(..) {
            if let Event::Message(_, message) = event {
                let which = messages.iter().position(|m| *m == message);
                came[which.expect("one that was sent")] = Some((pair.now_us - start) / 1000);
            }
        }
        assert!(pair.now_us < start + 60_000_000, "{came:?}");
    }
    came.into_iter().flatten().collect()
}

#[test]
fn messages_pass_while_state_fills_the_link() {
    let mut pair = Pair::new(10_000.0, 40_000, 5);
    play(&mut pair, 30_000.0, 400, 10);
    let messages: Vec<Vec<u8>> = (0..20u8).map(|i| vec![i; 100]).collect();
    for message in &messages {
        assert!(pair.host.send(1, Channel::Main, message));
    }
    let came = hear(&mut pair, &messages, 30_000.0);
    assert!(came.is_sorted() && came[19] < 2_000, "{came:?}");
}

#[test]
fn what_is_long_does_not_hold_up_what_is_short() {
    let mut pair = Pair::new(20_000.0, 40_000, 5);
    let messages = [vec![1; 60_000], vec![2; 50]];
    assert!(pair.host.send(1, Channel::Bulk, &messages[0]));
    assert!(pair.host.send(1, Channel::Main, &messages[1]));
    let came = hear(&mut pair, &messages, 0.0);
    assert!(came[1] < 300 && came[0] > 2_500, "{came:?}");
}
