//! A shared editing session over a relay session (the Multiplayer window's
//! connection): the window owns the WebSocket and hands this link what
//! arrives; the link hands back what the session sends.
//!
//! The link is plain data behind a mutex, so the window (async) and the
//! editor's tick (sync) meet without sharing any other state:
//!
//! - the window calls [`RelayLink::push_frame`] for each `CollabFrame` it
//!   receives and [`RelayLink::peer_left`] for each `PeerLeft`;
//! - the session's wire drains those, and sends through the `send` function
//!   the window gave: `(peer to answer or None for every one, lane, bytes)`.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use collab::host::ConnId;
use collab::Lane;
use parking_lot::Mutex;

use super::{ClientWire, HostWire};

/// Most frames waiting for the editor's tick; past it the oldest go (a session
/// that cannot keep up resyncs from the authority instead of growing).
const MAX_QUEUED: usize = 4096;

/// Sends one frame: `(to, lane, bytes)`. `to` is `None` for the guest's frames
/// (the relay delivers them to the host) and for a host broadcast.
pub type Send3 = Arc<dyn Fn(Option<String>, Lane, Vec<u8>) + Send + Sync>;

#[derive(Default)]
struct Queue {
    frames: VecDeque<(String, Vec<u8>)>,
    left: Vec<String>,
    closed: bool,
}

/// The window's end of a relay-carried session.
#[derive(Clone)]
pub struct RelayLink {
    queue: Arc<Mutex<Queue>>,
    send: Send3,
}

impl RelayLink {
    pub fn new(send: Send3) -> Self {
        RelayLink { queue: Arc::new(Mutex::new(Queue::default())), send }
    }

    /// A frame arrived from `from`.
    pub fn push_frame(&self, from: &str, bytes: Vec<u8>) {
        profiling::profile_scope!("collab::relay::push_frame");
        let mut q = self.queue.lock();
        if q.frames.len() >= MAX_QUEUED {
            q.frames.pop_front();
        }
        q.frames.push_back((from.to_string(), bytes));
    }

    /// `peer` left the relay session.
    pub fn peer_left(&self, peer: &str) {
        self.queue.lock().left.push(peer.to_string());
    }

    /// The relay session ended (disconnected, kicked, left).
    pub fn close(&self) {
        self.queue.lock().closed = true;
    }

    /// The guest's wire (frames from the host; sends go to the host).
    pub fn client_wire(&self) -> RelayClientWire {
        RelayClientWire { link: self.clone() }
    }

    /// The host's wire (one connection per guest peer, made on its first frame).
    pub fn host_wire(&self) -> RelayHostWire {
        RelayHostWire { link: self.clone(), conns: HashMap::new(), by_conn: HashMap::new(), next: 1, fresh: Vec::new(), gone: Vec::new() }
    }
}

pub struct RelayClientWire {
    link: RelayLink,
}

impl ClientWire for RelayClientWire {
    fn send(&mut self, lane: Lane, bytes: &[u8]) {
        (self.link.send)(None, lane, bytes.to_vec());
    }

    fn recv(&mut self, out: &mut Vec<Vec<u8>>) {
        let mut q = self.link.queue.lock();
        out.extend(q.frames.drain(..).map(|(_, b)| b));
    }

    fn is_open(&self) -> bool {
        !self.link.queue.lock().closed
    }
}

pub struct RelayHostWire {
    link: RelayLink,
    conns: HashMap<String, ConnId>,
    by_conn: HashMap<ConnId, (String, VecDeque<Vec<u8>>)>,
    next: ConnId,
    fresh: Vec<ConnId>,
    gone: Vec<ConnId>,
}

impl RelayHostWire {
    /// Move what arrived into the per-peer queues, making a connection for a
    /// peer heard from for the first time.
    fn pull(&mut self) {
        profiling::profile_scope!("collab::relay::pull");
        let (frames, left, closed) = {
            let mut q = self.link.queue.lock();
            (std::mem::take(&mut q.frames), std::mem::take(&mut q.left), q.closed)
        };
        for (from, bytes) in frames {
            let conn = match self.conns.get(&from) {
                Some(c) => *c,
                None => {
                    let c = self.next;
                    self.next += 1;
                    self.conns.insert(from.clone(), c);
                    self.by_conn.insert(c, (from.clone(), VecDeque::new()));
                    self.fresh.push(c);
                    c
                }
            };
            if let Some((_, q)) = self.by_conn.get_mut(&conn) {
                q.push_back(bytes);
            }
        }
        let mut gone: Vec<String> = left;
        if closed {
            gone.extend(self.conns.keys().cloned());
        }
        for peer in gone {
            if let Some(c) = self.conns.remove(&peer) {
                self.by_conn.remove(&c);
                self.gone.push(c);
            }
        }
    }
}

impl HostWire for RelayHostWire {
    fn accept(&mut self) -> Vec<ConnId> {
        self.pull();
        std::mem::take(&mut self.fresh)
    }

    fn recv(&mut self, conn: ConnId, out: &mut Vec<Vec<u8>>) {
        self.pull();
        if let Some((_, q)) = self.by_conn.get_mut(&conn) {
            out.extend(q.drain(..));
        }
    }

    fn send(&mut self, conn: ConnId, lane: Lane, bytes: &[u8]) {
        if let Some((peer, _)) = self.by_conn.get(&conn) {
            (self.link.send)(Some(peer.clone()), lane, bytes.to_vec());
        }
    }

    fn closed(&mut self) -> Vec<ConnId> {
        self.pull();
        std::mem::take(&mut self.gone)
    }

    fn kick(&mut self, conn: ConnId) {
        if let Some((peer, _)) = self.by_conn.remove(&conn) {
            self.conns.remove(&peer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link() -> (RelayLink, Arc<Mutex<Vec<(Option<String>, Vec<u8>)>>>) {
        let sent: Arc<Mutex<Vec<(Option<String>, Vec<u8>)>>> = Default::default();
        let s = sent.clone();
        (RelayLink::new(Arc::new(move |to, _, b| s.lock().push((to, b)))), sent)
    }

    #[test]
    fn a_guests_first_frame_makes_its_connection_and_answers_go_back_to_it() {
        let (l, sent) = link();
        let mut w = l.host_wire();
        assert!(w.accept().is_empty());
        l.push_frame("peer-a", vec![1]);
        l.push_frame("peer-b", vec![2]);
        l.push_frame("peer-a", vec![3]);
        let conns = w.accept();
        assert_eq!(conns.len(), 2);
        let mut out = Vec::new();
        w.recv(conns[0], &mut out);
        assert_eq!(out, vec![vec![1], vec![3]]);
        w.send(conns[0], Lane::Reliable, &[9]);
        assert_eq!(sent.lock()[0], (Some("peer-a".to_string()), vec![9]));
        assert!(w.accept().is_empty(), "no new connection for a known peer");
    }

    #[test]
    fn a_peer_that_left_closes_its_connection_and_may_come_back_as_a_new_one() {
        let (l, _) = link();
        let mut w = l.host_wire();
        l.push_frame("p", vec![1]);
        let first = w.accept()[0];
        l.peer_left("p");
        assert_eq!(w.closed(), vec![first]);
        l.push_frame("p", vec![1]);
        let second = w.accept()[0];
        assert_ne!(first, second);
    }

    #[test]
    fn the_relay_ending_closes_every_connection_and_the_guest_wire() {
        let (l, _) = link();
        let mut host = l.host_wire();
        let guest = l.client_wire();
        l.push_frame("p", vec![1]);
        host.accept();
        assert!(guest.is_open());
        l.close();
        assert_eq!(host.closed().len(), 1);
        assert!(!guest.is_open());
    }

    #[test]
    fn a_guest_sends_to_nobody_in_particular_and_reads_what_the_host_sent() {
        let (l, sent) = link();
        let mut g = l.client_wire();
        g.send(Lane::Reliable, &[7]);
        assert_eq!(sent.lock()[0], (None, vec![7]));
        l.push_frame("host", vec![5]);
        let mut out = Vec::new();
        g.recv(&mut out);
        assert_eq!(out, vec![vec![5]]);
    }

    #[test]
    fn the_queue_is_bounded() {
        let (l, _) = link();
        for i in 0..(MAX_QUEUED + 10) {
            l.push_frame("p", vec![(i % 250) as u8]);
        }
        assert_eq!(l.queue.lock().frames.len(), MAX_QUEUED);
    }
}
