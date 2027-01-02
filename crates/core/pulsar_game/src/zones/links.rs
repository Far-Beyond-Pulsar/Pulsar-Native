//! The connections between the servers of one world: zones with zones, and
//! gateways with every zone.
//!
//! They are encrypted and prove that they know the world's secret
//! (`pulsar_net::stream`). What is said arrives in order and whole, however
//! long it is, or the other side is [`Event::Lost`]. A server that is lost is
//! called again until it is there; it is lost when the connection ends, when
//! it is silent for [`SILENCE`], and when it takes in less than is said to it.
//!
//! [`Links`] is polled by its owner. A thread of its own only opens
//! connections, because that waits.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use bincode::{Decode, Encode};
use editor_task_queue::{ThreadRole, ThreadSpec};
use parking_lot::Mutex;
use pulsar_net::stream::{
    connect_secure, listen_secure, ClientOpts, ConnId, Lane, Roster, TcpClient, TcpHost,
};

use super::runs::Runs;
use crate::clock::Instant;

/// Changed whenever servers say something else to each other: those of one
/// world are of one version of the game.
const PROTOCOL: u32 = 18;

/// Each side says at least this often that it is there.
const BEAT: Duration = Duration::from_secs(1);
/// Who says nothing for so long is lost.
const SILENCE: Duration = Duration::from_secs(5);
/// How long after a call that failed the next one is tried.
const AGAIN: Duration = Duration::from_millis(250);
/// How long a call may take.
const PATIENCE: Duration = Duration::from_secs(1);
/// So many calls at once: the machine of one server may be gone, and calls to
/// the others are not to wait for that.
const CALLERS: usize = 4;

/// What is said goes in parts of this size.
const PART: usize = 1 << 20;
/// The socket is given no more than this at once.
const AT_ONCE: usize = 4 << 20;
/// Most that waits to be sent to one server, in bytes.
const MAX_WAITING: usize = 512 << 20;
/// Longest thing taken from another server.
const MAX_SAID: usize = 512 << 20;
/// Connections one server takes: every other zone, and gateways.
const MAX_GUESTS: usize = super::MAX_ZONES + 256;

/// What a part begins with.
const LAST: u8 = 0;
const MORE: u8 = 1;
const ALIVE: u8 = 2;
const GREETING: u8 = 3;

/// One of the servers of a world.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
pub(crate) enum End {
    Zone(u16),
    Gateway(u8),
    Director,
    /// A server that takes a zone when the director says so.
    Host(u32),
}

pub(crate) enum Event {
    /// It is there.
    Met(End),
    /// It is not there any more; it may come again.
    Lost(End),
    Said(End, Vec<u8>),
}

/// One end of a connection, whichever side opened it.
trait Pipe {
    fn put(&mut self, frame: &[u8]);
    fn take(&mut self, frames: &mut Vec<Vec<u8>>);
    /// Bytes the socket has not taken yet.
    fn queued(&self) -> usize;
}

impl Pipe for TcpClient {
    fn put(&mut self, frame: &[u8]) {
        self.send(Lane::Reliable, frame);
    }

    fn take(&mut self, frames: &mut Vec<Vec<u8>>) {
        self.recv(frames);
    }

    fn queued(&self) -> usize {
        TcpClient::queued(self)
    }
}

impl Pipe for (&mut TcpHost, ConnId) {
    fn put(&mut self, frame: &[u8]) {
        self.0.send(self.1, Lane::Reliable, frame);
    }

    fn take(&mut self, frames: &mut Vec<Vec<u8>>) {
        self.0.recv(self.1, frames);
    }

    fn queued(&self) -> usize {
        self.0.queued(self.1)
    }
}

/// A conversation with one server.
struct Line {
    /// Who it is, once it said so.
    who: Option<End>,
    waiting: VecDeque<Arc<[u8]>>,
    waiting_bytes: usize,
    /// How much of the first of them was sent.
    sent: usize,
    /// The parts that came of what is being said.
    parts: Vec<u8>,
    heard: Instant,
    spoke: Instant,
}

impl Line {
    fn open(me: End, runs: Option<&Runs>, pipe: &mut impl Pipe) -> Self {
        let mut greeting = vec![GREETING];
        greeting.extend(encode(&(PROTOCOL, me)));
        greeting.extend(encode(&runs.cloned()));
        pipe.put(&greeting);
        let now = Instant::now();
        Self {
            who: None,
            waiting: VecDeque::new(),
            waiting_bytes: 0,
            sent: 0,
            parts: Vec::new(),
            heard: now,
            spoke: now,
        }
    }

    fn say(&mut self, bytes: Arc<[u8]>) {
        self.waiting_bytes += bytes.len();
        self.waiting.push_back(bytes);
    }

    /// Send what waits and take what came. `Err`: it cannot go on, and why.
    fn pump(
        &mut self,
        runs: Option<&Runs>,
        pipe: &mut impl Pipe,
        said: &mut Vec<Vec<u8>>,
    ) -> Result<(), String> {
        let mut frames = Vec::new();
        pipe.take(&mut frames);
        let now = Instant::now();
        if !frames.is_empty() {
            self.heard = now;
        }
        for frame in frames {
            self.take(runs, &frame, said)?;
        }
        if now.duration_since(self.heard) > SILENCE {
            return Err("it does not answer".into());
        }
        if self.waiting_bytes > MAX_WAITING {
            return Err("it takes in less than is said to it".into());
        }
        // Until it said who it is, it may be nobody.
        while self.who.is_some() && pipe.queued() < AT_ONCE {
            let Some(first) = self.waiting.front() else {
                break;
            };
            let end = first.len().min(self.sent + PART);
            let whole = end == first.len();
            let mut frame = Vec::with_capacity(1 + end - self.sent);
            frame.push(if whole { LAST } else { MORE });
            frame.extend_from_slice(&first[self.sent..end]);
            self.sent = end;
            if whole {
                self.waiting_bytes -= first.len();
                self.waiting.pop_front();
                self.sent = 0;
            }
            pipe.put(&frame);
            self.spoke = now;
        }
        if now.duration_since(self.spoke) > BEAT {
            self.spoke = now;
            pipe.put(&[ALIVE]);
        }
        Ok(())
    }

    fn take(
        &mut self,
        runs: Option<&Runs>,
        frame: &[u8],
        said: &mut Vec<Vec<u8>>,
    ) -> Result<(), String> {
        let (kind, bytes) = frame.split_first().ok_or("it says nothing")?;
        match *kind {
            ALIVE => {}
            GREETING if self.who.is_none() => {
                // Read by itself: what follows it is of that version.
                let ((protocol, who), rest) =
                    decode_first::<(u32, End)>(bytes).ok_or("it is no server of ours")?;
                if protocol != PROTOCOL {
                    return Err("it runs another version of the game".into());
                }
                let theirs: Option<Runs> = decode(rest).ok_or("it is no server of ours")?;
                if let (Some(ours), Some(theirs)) = (runs, &theirs) {
                    let refused = ours.refuses(theirs);
                    refused.map_err(|why| format!("{who:?} is refused: {why}"))?;
                }
                self.who = Some(who);
            }
            LAST | MORE if self.who.is_some() => {
                if self.parts.len() + bytes.len() > MAX_SAID {
                    return Err("what it says is too long".into());
                }
                self.parts.extend_from_slice(bytes);
                if *kind == LAST {
                    said.push(std::mem::take(&mut self.parts));
                }
            }
            _ => return Err("it is no server of ours".into()),
        }
        Ok(())
    }
}

pub(crate) fn encode<T: Encode>(value: &T) -> Vec<u8> {
    // Nothing these servers say has a part that cannot be written.
    bincode::encode_to_vec(value, bincode::config::standard()).unwrap_or_default()
}

pub(crate) fn decode<T: Decode<()>>(bytes: &[u8]) -> Option<T> {
    let (value, rest) = decode_first(bytes)?;
    rest.is_empty().then_some(value)
}

/// The value `bytes` begin with, and what is behind it.
fn decode_first<T: Decode<()>>(bytes: &[u8]) -> Option<(T, &[u8])> {
    let config = bincode::config::standard().with_limit::<MAX_SAID>();
    let (value, read) = bincode::decode_from_slice(bytes, config).ok()?;
    Some((value, bytes.get(read..)?))
}

enum Call {
    /// Not before then.
    Later(Instant),
    /// The other thread is at it.
    Calling,
    Up(Box<TcpClient>, Line),
}

/// A server this side calls.
struct Called {
    end: End,
    address: String,
    call: Call,
    /// The last thing that went wrong, which is said once.
    trouble: String,
}

/// The connections of one server; see the module doc.
pub(crate) struct Links {
    me: End,
    /// What this side runs, if it has a zone: another zone that runs something
    /// else is refused.
    runs: Option<Runs>,
    host: Option<TcpHost>,
    guests: BTreeMap<ConnId, Line>,
    /// The last thing that went wrong with one of them, which is said once.
    trouble: String,
    /// How many were cut off before they were known: they run another version, or
    /// are no servers of this world.
    pub refused: Arc<AtomicU64>,
    called: Vec<Called>,
    /// Those that are not called any more and were there.
    left: Vec<End>,
    calls: Sender<(End, String)>,
    answered: Receiver<(End, String, std::io::Result<TcpClient>)>,
}

impl Links {
    /// Listen on `listen`, and call those of `call`, for a world whose servers
    /// know `secret`.
    pub fn new(
        me: End,
        secret: &str,
        listen: Option<&str>,
        call: Vec<(End, String)>,
    ) -> std::io::Result<Self> {
        let host = listen
            .map(|address| listen_secure(address, MAX_GUESTS, Roster::new(Some(secret)), false));
        let host = host.transpose()?;
        let (calls, orders) = channel::<(End, String)>();
        let orders = Arc::new(Mutex::new(orders));
        let (answer, answered) = channel();
        for _ in 0..CALLERS {
            let (orders, answer) = (Arc::clone(&orders), answer.clone());
            let secret = secret.to_owned();
            editor_task_queue::spawn_thread(
                ThreadSpec::new("zone-links", ThreadRole::Io).owner("pulsar_game"),
                move || loop {
                    let next = orders.lock().recv();
                    let Ok((end, address)) = next else {
                        return;
                    };
                    let options = ClientOpts {
                        udp: false,
                        ..ClientOpts::default()
                    };
                    let called = connect_secure(&address, PATIENCE, &secret, options);
                    if answer.send((end, address, called)).is_err() {
                        return;
                    }
                },
            )?;
        }
        let mut links = Self {
            me,
            runs: None,
            host,
            guests: BTreeMap::new(),
            trouble: String::new(),
            refused: Arc::default(),
            called: Vec::new(),
            left: Vec::new(),
            calls,
            answered,
        };
        links.call(call);
        Ok(links)
    }

    /// Refuse a zone that does not run the same as this one.
    pub fn running(mut self, runs: Runs) -> Self {
        self.runs = Some(runs);
        self
    }

    /// Call these and no others from now on. One without an address is not
    /// there.
    pub fn call(&mut self, call: Vec<(End, String)>) {
        let mut before = std::mem::take(&mut self.called);
        for (end, address) in call.into_iter().filter(|(_, address)| !address.is_empty()) {
            let same = |called: &Called| called.end == end && called.address == address;
            self.called.push(match before.iter().position(same) {
                Some(at) => before.swap_remove(at),
                None => Called {
                    end,
                    address,
                    call: Call::Later(Instant::now()),
                    trouble: String::new(),
                },
            });
        }
        let was_there = |called: &Called| match &called.call {
            Call::Up(_, line) => line.who.is_some(),
            _ => false,
        };
        let left = before.iter().filter(|called| was_there(called));
        self.left.extend(left.map(|called| called.end));
    }

    /// The address this side listens on.
    #[cfg(test)]
    pub fn address(&self) -> Option<std::net::SocketAddr> {
        self.host.as_ref()?.local_addr().ok()
    }

    /// Say `bytes` to `to`, if it is there.
    pub fn say(&mut self, to: End, bytes: Arc<[u8]>) {
        let called = self
            .called
            .iter_mut()
            .filter_map(|called| match &mut called.call {
                Call::Up(_, line) => Some(line),
                _ => None,
            });
        let mut lines = called.chain(self.guests.values_mut());
        if let Some(line) = lines.find(|line| line.who == Some(to)) {
            line.say(bytes);
        }
    }

    /// Send what waits; what happened goes to `events`.
    pub fn poll(&mut self, events: &mut Vec<Event>) {
        events.extend(self.left.drain(..).map(Event::Lost));
        self.poll_guests(events);
        while let Ok((end, address, answer)) = self.answered.try_recv() {
            let mut called = self.called.iter_mut();
            let called = called.find(|called| {
                let calling = matches!(called.call, Call::Calling);
                calling && called.end == end && called.address == address
            });
            let Some(called) = called else {
                continue;
            };
            called.call = match answer {
                Ok(mut client) => {
                    let line = Line::open(self.me, self.runs.as_ref(), &mut client);
                    Call::Up(Box::new(client), line)
                }
                Err(error) => {
                    called.say_trouble(&error.to_string());
                    Call::Later(Instant::now() + AGAIN)
                }
            };
        }
        for called in &mut self.called {
            match &called.call {
                Call::Later(when) if Instant::now() >= *when => {
                    called.call = Call::Calling;
                    // The thread ends with this side.
                    let _ = self.calls.send((called.end, called.address.clone()));
                }
                Call::Later(_) | Call::Calling => {}
                Call::Up(..) => called.poll(self.runs.as_ref(), events),
            }
        }
    }

    fn poll_guests(&mut self, events: &mut Vec<Event>) {
        let Some(host) = &mut self.host else {
            return;
        };
        for conn in host.accept() {
            let line = Line::open(self.me, self.runs.as_ref(), &mut (&mut *host, conn));
            self.guests.insert(conn, line);
        }
        let mut met = Vec::new();
        let mut over = Vec::new();
        for (conn, line) in &mut self.guests {
            let (known, mut said) = (line.who, Vec::new());
            let pumped = line.pump(self.runs.as_ref(), &mut (&mut *host, *conn), &mut said);
            if let (None, Some(who)) = (known, line.who) {
                self.trouble.clear();
                met.push((*conn, who));
                events.push(Event::Met(who));
            }
            let who = line.who;
            events.extend(
                said.into_iter()
                    .filter_map(|bytes| Some(Event::Said(who?, bytes))),
            );
            if let Err(why) = pumped {
                let unknown = u64::from(line.who.is_none());
                self.refused.fetch_add(unknown, Ordering::Relaxed);
                // One that is refused calls again and again.
                if self.trouble != why {
                    tracing::warn!(who = ?line.who, "A server is cut off: {why}");
                    self.trouble = why;
                }
                over.push(*conn);
            }
        }
        over.iter().for_each(|conn| host.kick(*conn));
        // One that calls again is not where it was before.
        for (conn, who) in met {
            let before = self
                .guests
                .iter()
                .filter(|(c, l)| **c != conn && l.who == Some(who));
            #[expect(
                clippy::needless_collect,
                reason = "the loop removes from the map it reads"
            )]
            for before in before.map(|(conn, _)| *conn).collect::<Vec<_>>() {
                host.kick(before);
                self.guests.remove(&before);
                let at = events
                    .iter()
                    .position(|e| matches!(e, Event::Met(met) if *met == who));
                events.insert(at.unwrap_or(0), Event::Lost(who));
            }
        }
        for conn in host.closed() {
            if let Some(who) = self.guests.remove(&conn).and_then(|line| line.who) {
                events.push(Event::Lost(who));
            }
        }
    }
}

impl Called {
    fn poll(&mut self, runs: Option<&Runs>, events: &mut Vec<Event>) {
        let Call::Up(client, line) = &mut self.call else {
            return;
        };
        let (known, mut said) = (line.who, Vec::new());
        let mut pumped = line.pump(runs, &mut **client, &mut said);
        if let (None, Some(who)) = (known, line.who) {
            if who == self.end {
                self.trouble.clear();
                events.push(Event::Met(who));
            } else {
                line.who = None;
                said.clear();
                pumped = Err(format!("{who:?} is at the address of {:?}", self.end));
            }
        }
        events.extend(said.into_iter().map(|bytes| Event::Said(self.end, bytes)));
        if pumped.is_ok() && !client.is_open() {
            pumped = Err(client.error().unwrap_or("it went away").to_owned());
        }
        if let Err(why) = pumped {
            if line.who.is_some() {
                events.push(Event::Lost(self.end));
            }
            self.say_trouble(&why);
            self.call = Call::Later(Instant::now() + AGAIN);
        }
    }

    fn say_trouble(&mut self, why: &str) {
        if self.trouble != why {
            tracing::warn!(to = ?self.end, address = %self.address, "Not connected to this server: {why}");
            why.clone_into(&mut self.trouble);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guest(address: &str, me: End, secret: &str) -> Links {
        Links::new(me, secret, None, vec![(End::Zone(0), address.to_owned())]).unwrap()
    }

    /// Poll `links` until what they tell is what `done` waits for.
    #[track_caller]
    fn until(links: &mut [&mut Links], mut done: impl FnMut(usize, &Event) -> bool) {
        let give_up = Instant::now() + Duration::from_secs(20);
        loop {
            for (at, links) in links.iter_mut().enumerate() {
                let mut events = Vec::new();
                links.poll(&mut events);
                if events.iter().any(|event| done(at, event)) {
                    return;
                }
            }
            assert!(Instant::now() < give_up, "it never happened");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn servers_find_each_other_and_hear_all_that_is_said() {
        let mut host = Links::new(End::Zone(0), "secret", Some("127.0.0.1:0"), vec![]).unwrap();
        let address = host.address().unwrap().to_string();
        let mut near = guest(&address, End::Gateway(1), "secret");
        until(&mut [&mut host, &mut near], |at, event| {
            at == 1 && matches!(event, Event::Met(End::Zone(0)))
        });
        // Longer than a part, and than the socket takes at once.
        let long: Arc<[u8]> = (0..(9 << 20) + 7).map(|n| (n % 251) as u8).collect();
        near.say(End::Zone(0), b"first".as_slice().into());
        near.say(End::Zone(0), Arc::clone(&long));
        near.say(End::Zone(9), b"nobody".as_slice().into());
        let mut heard = Vec::new();
        until(&mut [&mut host, &mut near], |at, event| {
            if let (0, Event::Said(End::Gateway(1), bytes)) = (at, event) {
                heard.push(bytes.clone());
            }
            heard.len() == 2
        });
        assert_eq!(heard[0], b"first");
        assert!(*heard[1] == *long);

        // One that calls again takes the place of the one before.
        let mut again = guest(&address, End::Gateway(1), "secret");
        let mut told = Vec::new();
        until(&mut [&mut host, &mut again], |at, event| {
            if at == 0 {
                told.push(matches!(event, Event::Lost(End::Gateway(1))));
            }
            told.len() == 2
        });
        assert_eq!(told, [true, false]);
        drop(again);
        until(&mut [&mut host], |_, event| {
            matches!(event, Event::Lost(End::Gateway(1)))
        });
    }

    #[test]
    fn who_does_not_know_the_secret_is_nobody() {
        let mut host = Links::new(End::Zone(0), "secret", Some("127.0.0.1:0"), vec![]).unwrap();
        let address = host.address().unwrap().to_string();
        let mut stranger = guest(&address, End::Gateway(1), "guess");
        let give_up = Instant::now() + Duration::from_millis(600);
        let mut events = Vec::new();
        while Instant::now() < give_up {
            host.poll(&mut events);
            stranger.poll(&mut events);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(events.is_empty());
        assert!(!stranger.called[0].trouble.is_empty(), "it says why");
    }

    #[test]
    fn a_zone_that_runs_another_game_is_refused_and_told_why() {
        let runs = |content| Runs::made_up("1.0", content);
        let host = Links::new(End::Zone(0), "secret", Some("127.0.0.1:0"), vec![]).unwrap();
        let mut host = host.running(runs(1));
        let address = host.address().unwrap().to_string();
        let mut other = guest(&address, End::Zone(1), "secret").running(runs(2));
        let give_up = Instant::now() + Duration::from_secs(20);
        let mut events = Vec::new();
        while other.called[0].trouble.is_empty() || host.trouble.is_empty() {
            host.poll(&mut events);
            other.poll(&mut events);
            assert!(Instant::now() < give_up, "nobody was refused");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(events.is_empty(), "neither met the other");
        assert!(host.refused.load(Ordering::Relaxed) > 0);
        assert!(host
            .trouble
            .contains("Zone(1) is refused: it has other content"));

        // The same game, and a gateway, which has none, are welcome.
        let met = |at, event: &Event| at == 1 && matches!(event, Event::Met(_));
        let mut same = guest(&address, End::Zone(2), "secret").running(runs(1));
        until(&mut [&mut host, &mut same], met);
        let mut gateway = guest(&address, End::Gateway(1), "secret");
        until(&mut [&mut host, &mut gateway], met);
    }

    #[test]
    fn a_server_that_begins_again_is_found_again() {
        let mut host = Links::new(End::Zone(0), "secret", Some("127.0.0.1:0"), vec![]).unwrap();
        let address = host.address().unwrap().to_string();
        let mut gateway = guest(&address, End::Gateway(1), "secret");
        let met = |at, event: &Event| at == 1 && matches!(event, Event::Met(_));
        until(&mut [&mut host, &mut gateway], met);
        drop(host);
        until(&mut [&mut gateway], |_, event| {
            matches!(event, Event::Lost(_))
        });
        let mut host = Links::new(End::Zone(0), "secret", Some(&address), vec![]).unwrap();
        until(&mut [&mut host, &mut gateway], met);
    }
}
