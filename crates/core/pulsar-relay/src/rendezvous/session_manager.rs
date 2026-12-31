//! Session lifecycle management and JWT token handling.

use anyhow::Result;
use dashmap::DashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::info;

use super::peer_discovery::RendezvousSession;
use super::sync_protocol::ServerMessage;
use crate::auth::{AuthService, JoinToken};
use crate::config::Config;
use crate::metrics::METRICS;

/// Rendezvous coordinator state
#[derive(Clone)]
pub struct RendezvousCoordinator {
    pub(super) auth: Arc<AuthService>,
    pub(super) config: Config,
    pub(super) sessions: Arc<DashMap<String, Arc<RendezvousSession>>>,
}

impl RendezvousCoordinator {
    /// Create a new rendezvous coordinator
    pub fn new(auth: Arc<AuthService>, config: Config) -> Self {
        Self {
            auth,
            config,
            sessions: Arc::new(DashMap::new()),
        }
    }

    /// Create a new rendezvous session
    pub fn create_session(&self, session_id: String, host_id: String) -> Result<()> {
        self.keep(session_id, RendezvousSession::new(host_id))
    }

    /// The session `token` was made for, with its first peer as the host.
    pub(super) fn create_session_of(&self, token: &JoinToken, host_id: String) -> Result<()> {
        let session = RendezvousSession::began(host_id, token.issued_at);
        self.keep(token.session_id.clone(), session)
    }

    fn keep(&self, session_id: String, session: RendezvousSession) -> Result<()> {
        if self.sessions.len() >= self.config.max_sessions {
            anyhow::bail!("The relay has as many sessions as it can keep");
        }
        self.sessions.insert(session_id.clone(), Arc::new(session));

        info!(session = %session_id, "Created rendezvous session");
        METRICS.sessions_active.inc();

        Ok(())
    }

    /// Whether `token` lets its holder into the session it is for. While that
    /// session goes on its token does too, however long ago it was made: people
    /// come back with it after a dropped connection, and invite others with it.
    pub fn admit(&self, token: &str) -> Result<JoinToken> {
        let token = self.auth.read_join_token(token)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        if token.is_expired(now) {
            let session = self.sessions.get(&token.session_id);
            if !session.is_some_and(|session| token.issued_at >= session.since) {
                anyhow::bail!("Join token expired");
            }
        }
        Ok(token)
    }

    /// Whether somebody is in the session.
    pub fn is_in_use(&self, session_id: &str) -> bool {
        self.sessions
            .get(session_id)
            .is_some_and(|session| session.peer_count() > 0)
    }

    /// Close a rendezvous session
    pub fn close_session(&self, session_id: &str) -> Result<()> {
        if let Some((_, session)) = self.sessions.remove(session_id) {
            let peer_count = session.peer_count();
            info!(
                session = %session_id,
                peers = peer_count,
                "Closed rendezvous session"
            );

            // Notify all peers that session is closing
            for peer in session.list_peers() {
                let _ = peer.tx.try_send(ServerMessage::Error {
                    message: "Session closed".to_string(),
                });
            }

            METRICS.sessions_active.dec();
        }

        Ok(())
    }
}
