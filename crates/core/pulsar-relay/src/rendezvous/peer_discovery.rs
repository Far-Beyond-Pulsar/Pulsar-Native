//! Per-peer state and session registry.

use dashmap::DashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;

use super::sync_protocol::ServerMessage;
use pulsar_multiplayer_core::session::PeerProfile;

/// Peer session information
#[derive(Debug, Clone)]
pub(super) struct PeerSession {
    pub(super) peer_id: String,
    pub(super) session_id: String,
    pub(super) tx: mpsc::Sender<ServerMessage>,
    pub(super) profile: Option<PeerProfile>,
}

impl PeerSession {
    pub(super) fn new(
        peer_id: String,
        session_id: String,
        tx: mpsc::Sender<ServerMessage>,
        profile: Option<PeerProfile>,
    ) -> Self {
        Self {
            peer_id,
            session_id,
            tx,
            profile,
        }
    }
}

/// Rendezvous session
#[derive(Debug)]
pub(super) struct RendezvousSession {
    pub(super) host_id: String,
    peers: DashMap<String, PeerSession>,
    /// When the session began, in seconds since 1970. A join token issued
    /// before that is for an earlier session with the same id.
    pub(super) since: u64,
    /// When somebody was last in it.
    used: Mutex<Instant>,
}

impl RendezvousSession {
    pub(super) fn new(host_id: String) -> Self {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        Self::began(host_id, now.map_or(0, |now| now.as_secs()))
    }
    pub(super) fn began(host_id: String, since: u64) -> Self {
        Self {
            host_id,
            peers: DashMap::new(),
            since,
            used: Mutex::new(Instant::now()),
        }
    }
    /// How long nobody has been in the session.
    pub(super) fn unused_for(&self) -> Duration {
        if self.peer_count() > 0 {
            return Duration::ZERO;
        }
        let used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        used.elapsed()
    }
    pub(super) fn add_peer(&self, peer: PeerSession) {
        self.peers.insert(peer.peer_id.clone(), peer);
    }
    pub(super) fn remove_peer(&self, peer_id: &str) -> Option<PeerSession> {
        let removed = self.peers.remove(peer_id).map(|(_, p)| p);
        if removed.is_some() {
            *self.used.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
        }
        removed
    }
    pub(super) fn get_peer(&self, peer_id: &str) -> Option<PeerSession> {
        self.peers.get(peer_id).map(|p| p.clone())
    }
    pub(super) fn list_peers(&self) -> Vec<PeerSession> {
        self.peers.iter().map(|p| p.value().clone()).collect()
    }
    /// The peers with the host first. The map's own order is arbitrary, and
    /// clients take the first participant to be the host, so a list built from
    /// it made every peer think it was the host some of the time.
    pub(super) fn list_peers_host_first(&self) -> Vec<PeerSession> {
        let mut peers = self.list_peers();
        peers.sort_by(|a, b| {
            (a.peer_id != self.host_id)
                .cmp(&(b.peer_id != self.host_id))
                .then_with(|| a.peer_id.cmp(&b.peer_id))
        });
        peers
    }
    pub(super) fn peer_count(&self) -> usize {
        self.peers.len()
    }
}
