//! Players in a browser, at the same port as everyone else.
//!
//! ```text
//! a page                                        a Host
//! Client ─ page::Socket ─ WebTransport ═QUIC═ Browsers ─ door, links
//! ```
//!
//! A page cannot open a UDP socket. What it has is WebTransport: datagrams in
//! an HTTP/3 connection, which is QUIC, which is UDP. A [`Session`] is one, and
//! what it carries are the datagrams of any other player, sealed as theirs
//! are: the handshake, the channels and the messages are the same, and nothing
//! past this module knows who plays in a browser.
//!
//! A datagram that begins no handshake of ours and has no session's id is
//! QUIC's. A random one is taken for a session's once in 2^64.
//!
//! [`Link`](super::link::Link) decides how fast to send and repeats what has
//! to arrive. QUIC's own congestion control would only hold back what the link
//! has already allowed, so there is none ([`Unhindered`]).

mod identity;
mod session;
#[cfg(test)]
mod tests;

use std::any::Any;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::BytesMut;
use quinn_proto::congestion::{Controller, ControllerFactory};
use quinn_proto::{
    DatagramEvent, Endpoint, EndpointConfig, IdleTimeout, Incoming, ServerConfig, TransportConfig,
};

use super::door::Admission;
use super::host::Through;
use crate::udp::Datagrams;

pub use identity::{self_signed, Identity, IdentityError};
pub(super) use quinn_proto::ConnectionHandle as Handle;
pub(super) use session::Session;

/// Browsers that are connected and have not joined yet. For another one the
/// oldest has to go.
const MAX_WAITING: usize = 1024;
/// How long one may take to join.
const JOINS_WITHIN_US: u64 = 10_000_000;
/// Received datagrams kept for one browser until the next poll.
const RECEIVED: usize = 128 * 1024;
/// A browser opens three streams of HTTP/3's and one for the session. More are
/// for greasing.
const STREAMS: u32 = 8;
const STREAM_WINDOW: u32 = 16 * 1024;

/// Sends whatever it is given: how fast is decided above it.
#[derive(Clone, Copy)]
struct Unhindered;

impl Controller for Unhindered {
    fn on_congestion_event(&mut self, _: Instant, _: Instant, _: bool, _: u64) {}
    fn on_mtu_update(&mut self, _: u16) {}
    fn window(&self) -> u64 {
        u64::MAX / 2
    }
    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(*self)
    }
    fn initial_window(&self) -> u64 {
        self.window()
    }
    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}

impl ControllerFactory for Unhindered {
    fn build(self: Arc<Self>, _: Instant, _: u16) -> Box<dyn Controller> {
        Box::new(*self)
    }
}

/// How QUIC behaves for a server with this identity.
fn server_config(identity: &Identity, timeout_us: u64) -> ServerConfig {
    let mut transport = TransportConfig::default();
    let timeout = IdleTimeout::try_from(Duration::from_micros(timeout_us)).ok();
    transport
        .max_idle_timeout(timeout)
        .max_concurrent_bidi_streams(STREAMS.into())
        .max_concurrent_uni_streams(STREAMS.into())
        .stream_receive_window(STREAM_WINDOW.into())
        .receive_window((STREAMS * STREAM_WINDOW).into())
        .datagram_receive_buffer_size(Some(RECEIVED))
        .enable_segmentation_offload(false)
        .congestion_controller_factory(Arc::new(Unhindered));
    let mut config = ServerConfig::with_crypto(identity.crypto());
    config.transport_config(Arc::new(transport));
    config
}

/// The browsers at a [`Host`](super::Host).
pub(super) struct Browsers {
    endpoint: Endpoint,
    sessions: HashMap<Handle, Session>,
    admission: Admission,
    /// When the owner's clock was at zero.
    epoch: Instant,
    timeout_us: u64,
    /// The packet being written.
    packet: Vec<u8>,
}

impl Browsers {
    pub fn new(identity: &Identity, timeout_us: u64, now_us: u64) -> Self {
        let config = Arc::new(server_config(identity, timeout_us));
        let now = Instant::now();
        let epoch = now.checked_sub(Duration::from_micros(now_us));
        Self {
            endpoint: Endpoint::new(
                Arc::new(EndpointConfig::default()),
                Some(config),
                true,
                None,
            ),
            sessions: HashMap::new(),
            admission: Admission::default(),
            epoch: epoch.unwrap_or(now),
            timeout_us,
            packet: Vec::new(),
        }
    }

    /// Who comes from now on is shown this identity.
    pub fn set_identity(&mut self, identity: &Identity) {
        let config = server_config(identity, self.timeout_us);
        self.endpoint.set_server_config(Some(Arc::new(config)));
    }

    fn at(&self, now_us: u64) -> Instant {
        self.epoch + Duration::from_micros(now_us)
    }

    pub fn session(&mut self, of: Handle) -> Option<&mut Session> {
        self.sessions.get_mut(&of)
    }

    /// Every browser that is a player, by the player.
    pub fn players(&mut self) -> impl Iterator<Item = (u32, &mut Session)> {
        let sessions = self.sessions.values_mut();
        sessions.filter_map(|session| Some((session.peer?, session)))
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// A datagram came that is none of ours.
    pub fn take(&mut self, io: &mut dyn Datagrams, bytes: &[u8], from: SocketAddr, now_us: u64) {
        let (now, bytes) = (self.at(now_us), BytesMut::from(bytes));
        self.packet.clear();
        let event = (self.endpoint).handle(now, from, None, None, bytes, &mut self.packet);
        match event {
            Some(DatagramEvent::ConnectionEvent(of, event)) => {
                if let Some(session) = self.sessions.get_mut(&of) {
                    session.quic.handle_event(event);
                }
            }
            Some(DatagramEvent::NewConnection(incoming)) => self.meet(io, incoming, now_us),
            Some(DatagramEvent::Response(answer)) => {
                let _ = io.send_to(&self.packet[..answer.size], answer.destination);
            }
            None => {}
        }
    }

    /// Somebody new. They have to show first that they are where they say,
    /// which costs nothing to remember; then a handshake is made.
    fn meet(&mut self, io: &mut dyn Datagrams, incoming: Incoming, now_us: u64) {
        let from = incoming.remote_address();
        if !incoming.remote_address_validated() {
            if let Ok(answer) = self.endpoint.retry(incoming, &mut self.packet) {
                let _ = io.send_to(&self.packet[..answer.size], answer.destination);
            }
            return;
        }
        if !self.admission.admits(from, now_us) {
            self.endpoint.ignore(incoming);
            return;
        }
        let now = self.at(now_us);
        self.make_room(now);
        match (self.endpoint).accept(incoming, now, &mut self.packet, None) {
            Ok((handle, quic)) => {
                let session = Session::new(quic, handle, from, self.epoch, now_us);
                self.sessions.insert(handle, session);
            }
            Err(error) => {
                if let Some(answer) = error.response {
                    let _ = io.send_to(&self.packet[..answer.size], answer.destination);
                }
            }
        }
    }

    fn make_room(&mut self, now: Instant) {
        let waiting = self.sessions.values_mut();
        let waiting = waiting.filter(|session| session.peer.is_none() && !session.over());
        let mut waiting: Vec<&mut Session> = waiting.collect();
        if waiting.len() >= MAX_WAITING {
            if let Some(oldest) = waiting.iter_mut().min_by_key(|session| session.since_us) {
                oldest.close(now);
            }
        }
    }

    /// Let time pass, and hand every datagram that browsers sent to `each`,
    /// with the session to answer through. Returns the players who are gone.
    pub fn step(
        &mut self,
        io: &mut dyn Datagrams,
        now_us: u64,
        mut each: impl FnMut(&mut Through<'_>, &mut [u8], SocketAddr),
    ) -> Vec<u32> {
        let now = self.at(now_us);
        let mut gone = Vec::new();
        for (&handle, session) in &mut self.sessions {
            session.step(now);
            while let Some(mut datagram) = session.receive() {
                let from = session.from;
                each(&mut Through::new(io, Some(session)), &mut datagram, from);
            }
            let late = session.peer.is_none() && now_us >= session.since_us + JOINS_WITHIN_US;
            if late || session.over() {
                gone.extend(session.peer.take());
                session.close(now);
            }
            session.transmit(io, now);
            while let Some(event) = session.quic.poll_endpoint_events() {
                if let Some(event) = self.endpoint.handle_event(handle, event) {
                    session.quic.handle_event(event);
                }
            }
        }
        self.sessions
            .retain(|_, session| !session.quic.is_drained());
        gone
    }
}
