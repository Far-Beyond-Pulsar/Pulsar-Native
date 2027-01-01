//! The session's transports, polled by the net thread: direct connections over
//! `pulsar_net`'s secure TCP, or frames through a relay session with the same
//! handshake and records run end to end. The relay makes the session's password,
//! so whoever runs it is trusted with what is sent.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use collab::Lane;
use parking_lot::Mutex;
use pulsar_net::secure::{ClientHandshake, Roster, Secret, ServerHandshake, Session as Secure};
use pulsar_net::stream::{self, ClientOpts, TcpClient, TcpHost};

/// A connection as the session numbers it. A participant has only `HOST`.
pub type Conn = u64;
/// The participant's connection to the session host.
pub const HOST: Conn = 0;

/// Most participants of a direct host.
const MAX_CONNS: usize = 32;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const RETRY_FIRST: Duration = Duration::from_millis(500);
const RETRY_MAX: Duration = Duration::from_secs(8);

#[derive(Debug)]
pub enum Event {
    Up(Conn),
    Down(Conn),
    Frame(Conn, Vec<u8>),
    /// The session cannot go on over this transport.
    Failed(String),
}

pub trait Transport: Send {
    fn poll(&mut self, events: &mut Vec<Event>);
    fn send(&mut self, conn: Conn, lane: Lane, bytes: &[u8]);
    /// Bytes waiting to leave on `conn`.
    fn queued(&self, _conn: Conn) -> usize {
        0
    }
    fn kick(&mut self, conn: Conn);
}

fn net_lane(lane: Lane) -> stream::Lane {
    if lane == Lane::Reliable {
        stream::Lane::Reliable
    } else {
        stream::Lane::Lossy
    }
}

// ── Direct ──────────────────────────────────────────────────────────────────

pub struct DirectHost {
    wire: TcpHost,
    pending: Vec<Conn>,
    up: Vec<Conn>,
}

impl DirectHost {
    pub fn listen(port: u16, token: &str) -> Result<(Self, u16), String> {
        let wire = stream::listen_secure(
            &format!("0.0.0.0:{port}"),
            MAX_CONNS,
            Roster::new(Some(token)),
            true,
        )
        .map_err(|e| format!("could not listen on port {port}: {e}"))?;
        let bound = wire.local_addr().map_err(|e| e.to_string())?.port();
        Ok((
            Self {
                wire,
                pending: Vec::new(),
                up: Vec::new(),
            },
            bound,
        ))
    }
}

impl Transport for DirectHost {
    fn poll(&mut self, events: &mut Vec<Event>) {
        self.pending.extend(self.wire.accept());
        let mut frames = Vec::new();
        for conn in self.pending.clone().into_iter().chain(self.up.clone()) {
            self.wire.recv(conn, &mut frames);
            if self.wire.identity(conn).is_some() && !self.up.contains(&conn) {
                self.pending.retain(|c| *c != conn);
                self.up.push(conn);
                events.push(Event::Up(conn));
            }
            events.extend(frames.drain(..).map(|f| Event::Frame(conn, f)));
        }
        for conn in self.wire.closed() {
            self.pending.retain(|c| *c != conn);
            if self.up.contains(&conn) {
                self.up.retain(|c| *c != conn);
                events.push(Event::Down(conn));
            }
        }
    }

    fn send(&mut self, conn: Conn, lane: Lane, bytes: &[u8]) {
        self.wire.send(conn, net_lane(lane), bytes);
    }

    fn queued(&self, conn: Conn) -> usize {
        self.wire.queued(conn)
    }

    fn kick(&mut self, conn: Conn) {
        self.wire.kick(conn);
    }
}

/// A participant's direct connection. A connection that once worked and drops
/// is made again, with a growing wait; a first one that fails ends the session.
pub struct DirectGuest {
    address: String,
    token: String,
    client: Option<TcpClient>,
    up: bool,
    ever_up: bool,
    retry_at: Instant,
    wait: Duration,
    failed: bool,
}

impl DirectGuest {
    pub fn new(address: &str, token: &str) -> Self {
        Self {
            address: address.trim().to_string(),
            token: token.trim().to_string(),
            client: None,
            up: false,
            ever_up: false,
            retry_at: Instant::now(),
            wait: RETRY_FIRST,
            failed: false,
        }
    }

    fn lost(&mut self, why: String, events: &mut Vec<Event>) {
        self.client = None;
        if std::mem::take(&mut self.up) {
            events.push(Event::Down(HOST));
        }
        if !self.ever_up {
            self.failed = true;
            events.push(Event::Failed(why));
            return;
        }
        self.retry_at = Instant::now() + self.wait;
        self.wait = (self.wait * 2).min(RETRY_MAX);
    }
}

impl Transport for DirectGuest {
    fn poll(&mut self, events: &mut Vec<Event>) {
        if self.failed {
            return;
        }
        if self.client.is_none() {
            if Instant::now() < self.retry_at {
                return;
            }
            match stream::connect_secure(
                &self.address,
                CONNECT_TIMEOUT,
                &self.token,
                ClientOpts::default(),
            ) {
                Ok(client) => self.client = Some(client),
                Err(error) => {
                    return self.lost(
                        format!("could not connect to {}: {error}", self.address),
                        events,
                    )
                }
            }
        }
        let Some(client) = &mut self.client else {
            return;
        };
        let mut frames = Vec::new();
        client.recv(&mut frames);
        if client.is_secure() && !self.up {
            self.up = true;
            self.ever_up = true;
            self.wait = RETRY_FIRST;
            events.push(Event::Up(HOST));
        }
        events.extend(frames.into_iter().map(|f| Event::Frame(HOST, f)));
        if !client.is_open() {
            let why = client.error().map_or_else(
                || "the host closed the connection (wrong join token?)".to_string(),
                str::to_string,
            );
            self.lost(why, events);
        }
    }

    fn send(&mut self, _conn: Conn, lane: Lane, bytes: &[u8]) {
        if let Some(client) = &mut self.client {
            client.send(net_lane(lane), bytes);
        }
    }

    fn queued(&self, _conn: Conn) -> usize {
        self.client.as_ref().map_or(0, TcpClient::queued)
    }

    fn kick(&mut self, _conn: Conn) {
        // Dropped; `poll` connects again.
        self.client = None;
        self.up = false;
        self.retry_at = Instant::now() + self.wait;
    }
}

// ── Relay ───────────────────────────────────────────────────────────────────

/// Most relay frames waiting for the net thread; past it the oldest go, which
/// breaks the record sequence and makes the pair shake hands again.
const MAX_QUEUED: usize = 8192;
/// A participant repeats its hello until the host answers.
const HELLO_RETRY: Duration = Duration::from_secs(6);
/// First byte of a relay frame.
const HANDSHAKE: u8 = 0;
const RECORD: u8 = 1;
const REFUSED: u8 = 2;

/// Sends one relay frame: to a peer (the host's), or to the session host (`None`).
pub type RelaySend = Arc<dyn Fn(Option<String>, Vec<u8>) + Send + Sync>;

#[derive(Default)]
struct RelayQueue {
    frames: VecDeque<(String, Vec<u8>)>,
    left: Vec<String>,
    closed: bool,
    reset: bool,
}

/// The window's end of a relay-carried session: it pushes what arrives from the
/// relay and sends what the session hands it.
#[derive(Clone)]
pub struct RelayPort {
    queue: Arc<Mutex<RelayQueue>>,
    send: RelaySend,
}

impl RelayPort {
    pub fn new(send: RelaySend) -> Self {
        Self {
            queue: Arc::default(),
            send,
        }
    }

    /// A frame arrived from the relay peer `from`.
    pub fn push_frame(&self, from: &str, bytes: Vec<u8>) {
        let mut queue = self.queue.lock();
        if queue.frames.len() >= MAX_QUEUED {
            queue.frames.pop_front();
        }
        queue.frames.push_back((from.to_string(), bytes));
    }

    /// `peer` left the relay session.
    pub fn peer_left(&self, peer: &str) {
        self.queue.lock().left.push(peer.to_string());
    }

    /// The connection to the relay was lost and is being made again: every
    /// handshake starts over on the new one.
    pub fn reset(&self) {
        self.queue.lock().reset = true;
    }

    /// The relay session ended.
    pub fn close(&self) {
        self.queue.lock().closed = true;
    }

    fn take(&self) -> (VecDeque<(String, Vec<u8>)>, Vec<String>, bool) {
        let mut queue = self.queue.lock();
        (
            std::mem::take(&mut queue.frames),
            std::mem::take(&mut queue.left),
            queue.closed,
        )
    }

    fn take_reset(&self) -> bool {
        std::mem::take(&mut self.queue.lock().reset)
    }

    fn send(&self, to: Option<&str>, kind: u8, bytes: &[u8]) {
        let mut frame = Vec::with_capacity(bytes.len() + 1);
        frame.push(kind);
        frame.extend_from_slice(bytes);
        (self.send)(to.map(str::to_string), frame);
    }

    fn send_record(&self, to: Option<&str>, session: &mut Secure, payload: &[u8]) -> bool {
        let mut record = VecDeque::new();
        if session.seal(0, payload, &mut record).is_err() {
            return false;
        }
        let (a, b) = record.as_slices();
        self.send(to, RECORD, &[a, b].concat());
        true
    }
}

fn open_records(session: &mut Secure, bytes: &[u8]) -> Result<Vec<Vec<u8>>, ()> {
    let mut records = Vec::new();
    session.feed(bytes, &mut records).map_err(|_| ())?;
    Ok(records.into_iter().map(|(_, payload)| payload).collect())
}

enum Peer {
    Shaking(Box<ServerHandshake>),
    Open(Box<Secure>),
}

pub struct RelayHost {
    port: RelayPort,
    roster: Roster,
    peers: HashMap<Conn, (String, Peer)>,
    ids: HashMap<String, Conn>,
    next: Conn,
}

impl RelayHost {
    pub fn new(port: RelayPort, token: &str) -> Self {
        Self {
            port,
            roster: Roster::new(Some(token)),
            peers: HashMap::new(),
            ids: HashMap::new(),
            next: 1,
        }
    }

    fn drop_peer(&mut self, name: &str, events: &mut Vec<Event>) {
        let Some(conn) = self.ids.remove(name) else {
            return;
        };
        if matches!(self.peers.remove(&conn), Some((_, Peer::Open(_)))) {
            events.push(Event::Down(conn));
        }
    }

    fn handshake(&mut self, name: &str, message: &[u8], events: &mut Vec<Event>) {
        // The first message of a handshake starts over, whoever it is.
        if let Ok((shake, reply)) = ServerHandshake::on_client_hello(message, &self.roster) {
            self.drop_peer(name, events);
            let conn = self.next;
            self.next += 1;
            self.ids.insert(name.to_string(), conn);
            self.peers
                .insert(conn, (name.to_string(), Peer::Shaking(Box::new(shake))));
            self.port.send(Some(name), HANDSHAKE, &reply);
            return;
        }
        let Some(conn) = self.ids.get(name).copied() else {
            return self.port.send(Some(name), REFUSED, &[]);
        };
        let Some((_, Peer::Shaking(_))) = self.peers.get(&conn) else {
            return;
        };
        let Some((name, Peer::Shaking(shake))) = self.peers.remove(&conn) else {
            return;
        };
        match shake.on_client_proof(message, &self.roster) {
            Ok((reply, established)) => {
                self.port.send(Some(&name), HANDSHAKE, &reply);
                self.peers
                    .insert(conn, (name, Peer::Open(Box::new(established.session))));
                events.push(Event::Up(conn));
            }
            Err(_) => {
                self.ids.remove(&name);
                self.port.send(Some(&name), REFUSED, &[]);
            }
        }
    }
}

impl Transport for RelayHost {
    fn poll(&mut self, events: &mut Vec<Event>) {
        let (frames, left, closed) = self.port.take();
        if self.port.take_reset() {
            let names: Vec<String> = self.ids.keys().cloned().collect();
            names.iter().for_each(|name| self.drop_peer(name, events));
        }
        for (name, frame) in frames {
            let Some((&kind, body)) = frame.split_first() else {
                continue;
            };
            match kind {
                HANDSHAKE => self.handshake(&name, body, events),
                RECORD => {
                    let Some(conn) = self.ids.get(&name).copied() else {
                        // We dropped this peer; it has to start over.
                        self.port.send(Some(&name), REFUSED, &[]);
                        continue;
                    };
                    let Some((_, Peer::Open(session))) = self.peers.get_mut(&conn) else {
                        continue;
                    };
                    match open_records(session, body) {
                        Ok(payloads) => {
                            events.extend(payloads.into_iter().map(|p| Event::Frame(conn, p)))
                        }
                        Err(()) => {
                            self.drop_peer(&name, events);
                            self.port.send(Some(&name), REFUSED, &[]);
                        }
                    }
                }
                _ => {}
            }
        }
        for name in left {
            self.drop_peer(&name, events);
        }
        if closed {
            events.push(Event::Failed("the relay session ended".to_string()));
        }
    }

    fn send(&mut self, conn: Conn, _lane: Lane, bytes: &[u8]) {
        if let Some((name, Peer::Open(session))) = self.peers.get_mut(&conn) {
            self.port.send_record(Some(name), session, bytes);
        }
    }

    fn kick(&mut self, conn: Conn) {
        if let Some((name, _)) = self.peers.remove(&conn) {
            self.ids.remove(&name);
            self.port.send(Some(&name), REFUSED, &[]);
        }
    }
}

enum Guest {
    Idle,
    AwaitHello(Box<ClientHandshake>),
    AwaitProof(Box<ClientHandshake>),
    Open(Box<Secure>),
}

pub struct RelayGuest {
    port: RelayPort,
    token: String,
    state: Guest,
    hello_at: Instant,
    ever_up: bool,
    failed: bool,
}

impl RelayGuest {
    pub fn new(port: RelayPort, token: &str) -> Self {
        Self {
            port,
            token: token.to_string(),
            state: Guest::Idle,
            hello_at: Instant::now(),
            ever_up: false,
            failed: false,
        }
    }

    fn hello(&mut self) {
        self.hello_at = Instant::now() + HELLO_RETRY;
        match ClientHandshake::start(Secret::parse(&self.token)) {
            Ok((shake, message)) => {
                self.port.send(None, HANDSHAKE, &message);
                self.state = Guest::AwaitHello(Box::new(shake));
            }
            Err(error) => tracing::warn!("session handshake: {error}"),
        }
    }

    fn restart(&mut self, events: &mut Vec<Event>) {
        if matches!(self.state, Guest::Open(_)) {
            events.push(Event::Down(HOST));
        }
        self.state = Guest::Idle;
        self.hello_at = Instant::now();
    }

    fn fail(&mut self, why: &str, events: &mut Vec<Event>) {
        self.restart(events);
        self.failed = true;
        events.push(Event::Failed(why.to_string()));
    }

    fn frame(&mut self, kind: u8, body: &[u8], events: &mut Vec<Event>) {
        if kind == REFUSED {
            if !self.ever_up {
                self.fail("the host refused the session password", events);
            } else if matches!(self.state, Guest::Open(_)) {
                // A handshake already under way retries by itself.
                self.restart(events);
            }
            return;
        }
        match std::mem::replace(&mut self.state, Guest::Idle) {
            Guest::AwaitHello(mut shake) if kind == HANDSHAKE => {
                match shake.on_server_hello(body) {
                    Ok(proof) => {
                        self.port.send(None, HANDSHAKE, &proof);
                        self.state = Guest::AwaitProof(shake);
                    }
                    Err(_) => self.state = Guest::AwaitHello(shake),
                }
            }
            Guest::AwaitProof(shake) if kind == HANDSHAKE => match shake.on_server_proof(body) {
                Ok(established) => {
                    self.state = Guest::Open(Box::new(established.session));
                    self.ever_up = true;
                    events.push(Event::Up(HOST));
                }
                Err(_) => self.fail(
                    "the host's proof did not verify: wrong session password",
                    events,
                ),
            },
            Guest::Open(mut session) if kind == RECORD => match open_records(&mut session, body) {
                Ok(payloads) => {
                    self.state = Guest::Open(session);
                    events.extend(payloads.into_iter().map(|p| Event::Frame(HOST, p)));
                }
                Err(()) => {
                    events.push(Event::Down(HOST));
                    self.hello_at = Instant::now();
                }
            },
            other => self.state = other,
        }
    }
}

impl Transport for RelayGuest {
    fn poll(&mut self, events: &mut Vec<Event>) {
        if self.failed {
            return;
        }
        let (frames, _, closed) = self.port.take();
        if self.port.take_reset() {
            self.restart(events);
        }
        for (_, frame) in frames {
            if let Some((&kind, body)) = frame.split_first() {
                self.frame(kind, body, events);
            }
        }
        if closed {
            return self.fail("the relay session ended", events);
        }
        if !matches!(self.state, Guest::Open(_)) && Instant::now() >= self.hello_at {
            self.hello();
        }
    }

    fn send(&mut self, _conn: Conn, _lane: Lane, bytes: &[u8]) {
        if let Guest::Open(session) = &mut self.state {
            self.port.send_record(None, session, bytes);
        }
    }

    fn kick(&mut self, _conn: Conn) {
        self.state = Guest::Idle;
        self.hello_at = Instant::now() + HELLO_RETRY;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Wire = Arc<Mutex<VecDeque<(Option<String>, Vec<u8>)>>>;

    fn port() -> (RelayPort, Wire) {
        let sent: Wire = Arc::default();
        let out = sent.clone();
        (
            RelayPort::new(Arc::new(move |to, bytes| out.lock().push_back((to, bytes)))),
            sent,
        )
    }

    fn pump(
        host: &mut RelayHost,
        guest: &mut RelayGuest,
        hp: &(RelayPort, Wire),
        gp: &(RelayPort, Wire),
    ) -> (Vec<Event>, Vec<Event>) {
        let (mut h, mut g) = (Vec::new(), Vec::new());
        for _ in 0..8 {
            guest.poll(&mut g);
            for (_, frame) in gp.1.lock().drain(..) {
                assert!(
                    !frame.windows(6).any(|w| w == b"secret"),
                    "the relay sees no plaintext"
                );
                hp.0.push_frame("g", frame);
            }
            host.poll(&mut h);
            for (to, frame) in hp.1.lock().drain(..) {
                assert_eq!(to.as_deref(), Some("g"));
                gp.0.push_frame("h", frame);
            }
        }
        (h, g)
    }

    #[test]
    fn a_relay_session_is_encrypted_end_to_end_and_a_wrong_password_is_refused() {
        let (hp, gp) = (port(), port());
        let mut host = RelayHost::new(hp.0.clone(), "pw");
        let mut guest = RelayGuest::new(gp.0.clone(), "pw");
        let (h, g) = pump(&mut host, &mut guest, &hp, &gp);
        assert!(matches!(h.first(), Some(Event::Up(_))), "{h:?}");
        assert!(matches!(g.first(), Some(Event::Up(HOST))), "{g:?}");
        guest.send(HOST, Lane::Reliable, b"secret payload");
        let (h, _) = pump(&mut host, &mut guest, &hp, &gp);
        assert!(h
            .iter()
            .any(|e| matches!(e, Event::Frame(_, p) if p == b"secret payload")));

        // The host forgot the pair: the next record makes both start over.
        hp.0.reset();
        guest.send(HOST, Lane::Reliable, b"secret again");
        let (h, g) = pump(&mut host, &mut guest, &hp, &gp);
        assert!(h.iter().any(|e| matches!(e, Event::Up(_))), "{h:?}");
        assert!(g.iter().any(|e| matches!(e, Event::Down(HOST))), "{g:?}");
        assert!(g.iter().any(|e| matches!(e, Event::Up(HOST))), "{g:?}");

        let (hp, gp) = (port(), port());
        let mut host = RelayHost::new(hp.0.clone(), "pw");
        let mut wrong = RelayGuest::new(gp.0.clone(), "nope");
        let (h, g) = pump(&mut host, &mut wrong, &hp, &gp);
        assert!(!h.iter().any(|e| matches!(e, Event::Up(_))));
        assert!(g.iter().any(|e| matches!(e, Event::Failed(_))), "{g:?}");
    }
}
