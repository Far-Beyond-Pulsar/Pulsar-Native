//! WebSocket signaling coordinator - orchestration entry point.
//!
//! This module wires together protocol types, peer state, and session lifecycle.

#[cfg(test)]
mod membership_tests;
mod message_routing;
mod peer_discovery;
mod session_manager;
mod sync_protocol;

pub use pulsar_multiplayer_core::session::PeerProfile;
pub use session_manager::RendezvousCoordinator;
pub use sync_protocol::{CandidateDto, ClientMessage, ServerMessage};

use anyhow::{Context, Result};
use axum::{
    extract::{
        ws::{Message, WebSocket},
        WebSocketUpgrade,
    },
    response::Response,
};
use futures_util::{SinkExt, StreamExt};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tracing::{debug, error, info, warn, Instrument};
use uuid::Uuid;

use pulsar_multiplayer_core::session::Role;

use crate::limits::Limits;
use crate::metrics::METRICS;
use peer_discovery::{PeerSession, RendezvousSession};

/// The span of one signaling connection. The join fills in the session.
fn connection_span() -> tracing::Span {
    tracing::info_span!("signaling_connection", session_id = tracing::field::Empty)
}

/// What a connection needs to create a session: who asks, if that is known, and
/// how often one may.
pub struct Creation {
    pub limits: Arc<Limits>,
    pub client: Option<IpAddr>,
}

impl RendezvousCoordinator {
    /// How long a broadcast waits on one peer's outbound channel. The
    /// channel is bounded; a peer that stopped reading its socket fills it,
    /// and waiting on it forever would stall the sending peer's handler, and
    /// with it everything that peer relays, for as long as the stuck peer
    /// stays connected.
    const SEND_TIMEOUT: Duration = Duration::from_secs(2);

    /// Queue `msg` for `peer`, giving up after [`Self::SEND_TIMEOUT`].
    async fn deliver(peer: &PeerSession, msg: ServerMessage) {
        match tokio::time::timeout(Self::SEND_TIMEOUT, peer.tx.send(msg)).await {
            Ok(Ok(())) => {}
            // The receiver is gone: the peer's connection is closing.
            Ok(Err(_)) => {}
            Err(_) => warn!(
                peer = %peer.peer_id,
                session = %peer.session_id,
                "Peer is not reading its messages; dropped a broadcast to it"
            ),
        }
    }

    /// Handle WebSocket upgrade
    pub async fn handle_websocket(
        coordinator: Arc<Self>,
        ws: WebSocketUpgrade,
        creation: Creation,
    ) -> Response {
        ws.on_upgrade(move |socket| {
            coordinator
                .handle_socket(socket, creation)
                .instrument(connection_span())
        })
    }

    async fn handle_socket(self: Arc<Self>, socket: WebSocket, creation: Creation) {
        let (mut sender, mut receiver) = socket.split();

        // Create channel for outgoing messages
        let (tx, mut rx) = mpsc::channel::<ServerMessage>(100);

        // Spawn task to send messages to WebSocket
        let send_task = tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                let json = match serde_json::to_string(&msg) {
                    Ok(j) => j,
                    Err(e) => {
                        error!(error = %e, "Failed to serialize message");
                        continue;
                    }
                };

                if sender.send(Message::Text(json.into())).await.is_err() {
                    break;
                }
            }
        });

        // Track peer state
        let mut peer_id: Option<String> = None;
        let mut session_id: Option<String> = None;

        // Receive messages from WebSocket
        while let Some(msg) = receiver.next().await {
            let msg = match msg {
                Ok(m) => m,
                Err(e) => {
                    warn!(error = %e, "WebSocket error");
                    break;
                }
            };

            match msg {
                Message::Text(text) => {
                    METRICS
                        .signaling_messages
                        .with_label_values(&["received"])
                        .inc();

                    match serde_json::from_str::<ClientMessage>(&text) {
                        Ok(client_msg) => {
                            let result = self
                                .handle_timed(
                                    client_msg,
                                    tx.clone(),
                                    &creation,
                                    &mut peer_id,
                                    &mut session_id,
                                )
                                .await;

                            if let Err(e) = result {
                                error!(error = %e, "Failed to handle client message");
                                let _ = tx
                                    .send(ServerMessage::Error {
                                        message: e.to_string(),
                                    })
                                    .await;
                            }
                        }
                        Err(e) => {
                            // Not the message or the error's words: they may hold a
                            // join token.
                            let (kind, column) = (e.classify(), e.column());
                            warn!(
                                ?kind,
                                column,
                                bytes = text.len(),
                                "Unreadable client message"
                            );
                        }
                    }
                }
                Message::Ping(_) => {
                    // Automatically handled by axum
                }
                Message::Close(_) => {
                    debug!("WebSocket closed by peer");
                    break;
                }
                _ => {}
            }
        }

        // Cleanup on disconnect
        if let (Some(pid), Some(sid)) = (peer_id, session_id) {
            self.handle_peer_disconnect(&sid, &pid, &tx).await;
        }

        send_task.abort();
    }

    /// [`Self::handle_client_message`], with the time it took in the metrics.
    async fn handle_timed(
        &self,
        msg: ClientMessage,
        tx: mpsc::Sender<ServerMessage>,
        creation: &Creation,
        peer_id: &mut Option<String>,
        session_id: &mut Option<String>,
    ) -> Result<()> {
        let operation = msg.kind();
        let started = Instant::now();
        let result = self
            .handle_client_message(msg, tx, creation, peer_id, session_id)
            .await;
        METRICS
            .rendezvous_latency
            .with_label_values(&[operation])
            .observe(started.elapsed().as_secs_f64());
        result
    }

    /// The session and peer a message says it comes from: `None` for the
    /// messages that carry neither (`Join` establishes them, `Ping` needs
    /// none).
    fn claimed_identity(msg: &ClientMessage) -> Option<(&str, &str)> {
        use ClientMessage::*;
        match msg {
            Join { .. } | Ping => None,
            Leave {
                session_id,
                peer_id,
            }
            | KickUser {
                session_id,
                peer_id,
                ..
            }
            | ChatMessage {
                session_id,
                peer_id,
                ..
            }
            | RequestFileManifest {
                session_id,
                peer_id,
            }
            | FileManifest {
                session_id,
                peer_id,
                ..
            }
            | RequestFiles {
                session_id,
                peer_id,
                ..
            }
            | FilesChunk {
                session_id,
                peer_id,
                ..
            }
            | FileChanged {
                session_id,
                peer_id,
                ..
            }
            | CollabFrame {
                session_id,
                peer_id,
                ..
            }
            | P2PConnectionRequest {
                session_id,
                peer_id,
                ..
            }
            | P2PConnectionResponse {
                session_id,
                peer_id,
                ..
            }
            | RequestBinaryProxy {
                session_id,
                peer_id,
            }
            | BinaryProxyData {
                session_id,
                peer_id,
                ..
            }
            | RequestProjectTree {
                session_id,
                peer_id,
            }
            | ProjectTreeResponse {
                session_id,
                peer_id,
                ..
            }
            | RequestFile {
                session_id,
                peer_id,
                ..
            }
            | FileChunk {
                session_id,
                peer_id,
                ..
            } => Some((session_id.as_str(), peer_id.as_str())),
        }
    }

    async fn handle_client_message(
        &self,
        msg: ClientMessage,
        tx: mpsc::Sender<ServerMessage>,
        creation: &Creation,
        peer_id: &mut Option<String>,
        session_id: &mut Option<String>,
    ) -> Result<()> {
        // The identity a message carries is only ever the one this connection
        // joined with. The handlers below trust the message's `peer_id` and
        // `session_id` (relaying as that peer, leaving or kicking as it), so
        // a guest naming the host's id here would otherwise speak for the
        // host, and a connection that never joined could act in any session.
        if let Some((claimed_session, claimed_peer)) = Self::claimed_identity(&msg) {
            if session_id.as_deref() != Some(claimed_session)
                || peer_id.as_deref() != Some(claimed_peer)
            {
                anyhow::bail!(
                    "message from peer {claimed_peer} in session {claimed_session} on a connection that joined as {peer_id:?} in {session_id:?}"
                );
            }
        }

        // Somebody who left or was kicked keeps the connection until they close
        // it, but is no longer one of the session.
        if let (Some(sid), Some(pid)) = (&session_id, &peer_id) {
            if !self.is_peer(sid, pid, &tx) {
                match msg {
                    ClientMessage::Leave { .. } => return Ok(()),
                    ClientMessage::Join { .. } | ClientMessage::Ping => {}
                    _ => anyhow::bail!("You are no longer in this session"),
                }
            }
        }

        use ClientMessage::*;
        match msg {
            Join {
                session_id: sid,
                peer_id: pid,
                join_token,
                display_name,
                avatar_url,
                github_login,
            } => {
                self.handle_join(
                    sid,
                    pid,
                    join_token,
                    display_name,
                    avatar_url,
                    github_login,
                    tx,
                    creation,
                    peer_id,
                    session_id,
                )
                .await?;
            }
            Ping => {
                tx.send(ServerMessage::Pong).await?;
            }
            msg @ (RequestFileManifest { .. }
            | RequestFiles { .. }
            | RequestProjectTree { .. }
            | RequestFile { .. }) => self.forward_request_to_host(msg).await?,
            msg @ (Leave { .. }
            | KickUser { .. }
            | ChatMessage { .. }
            | FileManifest { .. }
            | FilesChunk { .. }
            | FileChanged { .. }
            | CollabFrame { .. }) => self.handle_session_message(msg).await?,
            msg => self.relay_transport_message(msg).await?,
        }

        Ok(())
    }

    #[expect(clippy::too_many_arguments)] // the join message's fields and the connection's state
    async fn handle_join(
        &self,
        mut sid: String,
        pid: String,
        join_token: String,
        display_name: Option<String>,
        avatar_url: Option<String>,
        github_login: Option<String>,
        tx: mpsc::Sender<ServerMessage>,
        creation: &Creation,
        peer_id: &mut Option<String>,
        session_id: &mut Option<String>,
    ) -> Result<()> {
        if peer_id.is_some() || session_id.is_some() {
            tx.send(ServerMessage::Error {
                message: "This connection already joined a session".to_string(),
            })
            .await?;
            anyhow::bail!("connection joined as {peer_id:?} in {session_id:?} sent a second Join");
        }

        let creating_session = join_token.trim().is_empty();
        let mut created_join_token = None;

        if creating_session {
            info!("No join token provided; creating a new session");
            if sid.trim().is_empty() {
                sid = Uuid::new_v4().to_string()[..8].to_string();
            }
            // Only a session that does not exist yet is created this way.
            // Joining an existing one takes its join token; without this
            // check anyone who learned a session id walked in as a second
            // "host" and was handed a host token for it.
            if self.sessions.contains_key(&sid) {
                tx.send(ServerMessage::Error {
                    message: "Session already exists; a join token is required".to_string(),
                })
                .await?;
                anyhow::bail!("refused to join existing session {sid} without a join token");
            }
            if !creation.limits.admits(creation.client) {
                anyhow::bail!("Too many new sessions; try again in a minute");
            }
            self.create_session(sid.clone(), pid.clone())?;
            created_join_token = Some(self.auth.create_join_token(
                sid.clone(),
                Role::Host,
                Duration::from_secs(3600),
            )?);
        } else {
            let token = match self.admit(&join_token) {
                Ok(verified) => verified,
                Err(e) => {
                    error!(error = %e, "Invalid join token");
                    tx.send(ServerMessage::Error {
                        message: "Invalid join token".to_string(),
                    })
                    .await?;
                    return Err(e);
                }
            };
            // A token admits its holder to the session it was minted for,
            // not to whichever session the message names.
            if token.session_id != sid {
                tx.send(ServerMessage::Error {
                    message: "Join token is for another session".to_string(),
                })
                .await?;
                anyhow::bail!(
                    "join token for session {} used on session {sid}",
                    token.session_id
                );
            }
            // A session created over the REST API has no rendezvous entry
            // until its host connects; the token proves this relay issued it
            // for `sid`, so the first peer in becomes the host.
            if !self.sessions.contains_key(&sid) {
                self.create_session_of(&token, pid.clone())?;
            }
        }

        let session = self.session(&sid)?;

        // A peer id names one connection. Admitting a second one under the
        // host's id would replace the host's channel in the session and hand
        // the newcomer everything routed to the host.
        if session.get_peer(&pid).is_some() {
            tx.send(ServerMessage::Error {
                message: "Peer id is already in the session".to_string(),
            })
            .await?;
            anyhow::bail!("peer {pid} is already in session {sid}");
        }

        // Add the new peer FIRST
        let profile = if display_name.is_none() && avatar_url.is_none() && github_login.is_none() {
            None
        } else {
            Some(PeerProfile {
                peer_id: pid.clone(),
                display_name,
                avatar_url,
                github_login,
            })
        };
        let peer = PeerSession::new(pid.clone(), sid.clone(), tx.clone(), profile.clone());
        session.add_peer(peer);
        *peer_id = Some(pid.clone());
        *session_id = Some(sid.clone());
        tracing::Span::current().record("session_id", sid.as_str());

        info!(session = %sid, peer = %pid, "Peer joined session");

        // Get list of current participants AFTER adding new peer (so they're included)
        let listed = session.list_peers_host_first();
        let participants: Vec<String> = listed.iter().map(|p| p.peer_id.clone()).collect();
        let participant_profiles: Vec<PeerProfile> =
            listed.iter().filter_map(|p| p.profile.clone()).collect();

        info!(session = %sid, "Sending Joined with {} participants: {:?}", participants.len(), participants);

        // Send Joined confirmation to the new peer
        tx.send(ServerMessage::Joined {
            session_id: sid.clone(),
            peer_id: pid.clone(),
            participants,
            join_token: created_join_token,
            participant_profiles: if participant_profiles.is_empty() {
                None
            } else {
                Some(participant_profiles)
            },
        })
        .await?;

        // Notify other peers about the new peer
        self.broadcast_peer_joined(&sid, &pid, profile).await?;

        Ok(())
    }

    /// The session `sid`. Not a guard of the map: sending to a peer waits, and
    /// a guard held meanwhile would stop everybody who creates a session.
    fn session(&self, sid: &str) -> Result<Arc<RendezvousSession>> {
        let session = self.sessions.get(sid).context("Session not found")?;
        Ok(session.clone())
    }

    /// Whether the connection that `tx` sends to is the peer `pid` of the
    /// session. The peer may have left, and come back on another connection.
    fn is_peer(&self, sid: &str, pid: &str, tx: &mpsc::Sender<ServerMessage>) -> bool {
        self.session(sid)
            .ok()
            .and_then(|session| session.get_peer(pid))
            .is_some_and(|peer| peer.tx.same_channel(tx))
    }

    async fn handle_leave(&self, sid: &str, pid: &str) -> Result<()> {
        if let Ok(session) = self.session(sid) {
            session.remove_peer(pid);
            info!(session = %sid, peer = %pid, "Peer left session");

            // Notify other peers
            self.broadcast_peer_left(sid, pid).await?;
        }

        Ok(())
    }

    async fn handle_kick(&self, sid: &str, pid: &str, target_peer_id: String) -> Result<()> {
        let session = self.session(sid)?;

        // Verify the kicker is the host. The session records who created it;
        // the peer map's iteration order says nothing about that.
        let is_host = session.host_id == pid;

        if !is_host {
            warn!(
                session = %sid,
                kicker = %pid,
                target = %target_peer_id,
                "Non-host attempted to kick user"
            );
            return Ok(());
        }

        // Get the target peer
        if let Some(target_peer) = session.get_peer(&target_peer_id) {
            info!(
                session = %sid,
                host = %pid,
                kicked_user = %target_peer_id,
                "Host kicked user from session"
            );

            // Out first: the message may wait on somebody who reads nothing.
            session.remove_peer(&target_peer_id);
            let kicked = ServerMessage::Kicked {
                session_id: sid.to_string(),
                reason: "Kicked by host".to_string(),
            };
            Self::deliver(&target_peer, kicked).await;

            // Notify other peers that this user left
            self.broadcast_peer_left(sid, &target_peer_id).await?;

            METRICS
                .signaling_messages
                .with_label_values(&["kick"])
                .inc();
        } else {
            warn!(
                session = %sid,
                target = %target_peer_id,
                "Attempted to kick non-existent user"
            );
        }

        Ok(())
    }

    async fn relay_chat_message(&self, sid: &str, pid: &str, message: String) -> Result<()> {
        let session = self.session(sid)?;

        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());

        let msg = ServerMessage::ChatMessage {
            session_id: sid.to_string(),
            peer_id: pid.to_string(),
            message,
            timestamp,
        };

        // Broadcast to all peers in session
        for peer in session.list_peers() {
            Self::deliver(&peer, msg.clone()).await;
        }

        METRICS
            .signaling_messages
            .with_label_values(&["chat"])
            .inc();

        Ok(())
    }

    async fn forward_to_host(&self, sid: &str, msg: ServerMessage) -> Result<()> {
        let session = self.session(sid)?;
        let host = session
            .get_peer(&session.host_id)
            .context("Host not found")?;

        host.tx
            .send(msg)
            .await
            .context("Failed to send message to host")?;

        METRICS
            .signaling_messages
            .with_label_values(&["forwarded_to_host"])
            .inc();

        Ok(())
    }

    async fn relay_file_manifest(&self, sid: &str, pid: &str, manifest_json: String) -> Result<()> {
        let session = self.session(sid)?;

        let msg = ServerMessage::FileManifest {
            session_id: sid.to_string(),
            from_peer_id: pid.to_string(),
            manifest_json,
        };

        // Send to all other peers (typically just the requesting guest)
        for peer in session.list_peers() {
            if peer.peer_id != pid {
                Self::deliver(&peer, msg.clone()).await;
            }
        }

        METRICS
            .signaling_messages
            .with_label_values(&["file_manifest"])
            .inc();

        Ok(())
    }

    async fn relay_files_chunk(
        &self,
        sid: &str,
        pid: &str,
        files_json: String,
        chunk_index: usize,
        total_chunks: usize,
    ) -> Result<()> {
        let session = self.session(sid)?;

        let msg = ServerMessage::FilesChunk {
            session_id: sid.to_string(),
            from_peer_id: pid.to_string(),
            files_json,
            chunk_index,
            total_chunks,
        };

        // Send to all other peers
        for peer in session.list_peers() {
            if peer.peer_id != pid {
                Self::deliver(&peer, msg.clone()).await;
            }
        }

        METRICS
            .signaling_messages
            .with_label_values(&["files_chunk"])
            .inc();

        Ok(())
    }

    /// Largest shared-editing frame the relay carries (base64 text).
    const MAX_COLLAB_FRAME: usize = 4 * 1024 * 1024;

    /// A shared-editing frame. A guest's goes to the host; the host's goes to
    /// the guest it names, or to every guest when it names none. Guests do not
    /// reach each other: the host is the authority.
    async fn relay_collab_frame(
        &self,
        sid: &str,
        pid: &str,
        to_peer_id: Option<String>,
        lane: u8,
        data: String,
    ) -> Result<()> {
        anyhow::ensure!(
            data.len() <= Self::MAX_COLLAB_FRAME,
            "shared-editing frame too large"
        );
        let session = self.session(sid)?;
        let msg = ServerMessage::CollabFrame {
            session_id: sid.to_string(),
            from_peer_id: pid.to_string(),
            lane,
            data,
        };
        if session.host_id == pid {
            match to_peer_id {
                Some(to) => {
                    let peer = session.get_peer(&to).context("Peer not found")?;
                    Self::deliver(&peer, msg).await;
                }
                None => {
                    for peer in session.list_peers() {
                        if peer.peer_id != pid {
                            Self::deliver(&peer, msg.clone()).await;
                        }
                    }
                }
            }
        } else {
            let host = session
                .get_peer(&session.host_id)
                .context("Host not found")?;
            Self::deliver(&host, msg).await;
        }
        METRICS
            .signaling_messages
            .with_label_values(&["collab_frame"])
            .inc();
        Ok(())
    }

    async fn relay_file_changed(
        &self,
        sid: &str,
        pid: &str,
        path: String,
        kind: String,
    ) -> Result<()> {
        let session = self.session(sid)?;

        let msg = ServerMessage::FileChanged {
            session_id: sid.to_string(),
            from_peer_id: pid.to_string(),
            path,
            kind,
        };

        for peer in session.list_peers() {
            Self::deliver(&peer, msg.clone()).await;
        }

        METRICS
            .signaling_messages
            .with_label_values(&["file_changed"])
            .inc();

        Ok(())
    }

    async fn broadcast_peer_joined(
        &self,
        sid: &str,
        pid: &str,
        profile: Option<PeerProfile>,
    ) -> Result<()> {
        let session = self.session(sid)?;

        let msg = ServerMessage::PeerJoined {
            session_id: sid.to_string(),
            peer_id: pid.to_string(),
            profile,
        };

        for peer in session.list_peers() {
            if peer.peer_id != pid {
                Self::deliver(&peer, msg.clone()).await;
            }
        }

        METRICS
            .signaling_messages
            .with_label_values(&["peer_joined"])
            .inc();

        Ok(())
    }

    async fn broadcast_peer_left(&self, sid: &str, pid: &str) -> Result<()> {
        let session = self.session(sid)?;

        let msg = ServerMessage::PeerLeft {
            session_id: sid.to_string(),
            peer_id: pid.to_string(),
        };

        for peer in session.list_peers() {
            if peer.peer_id != pid {
                Self::deliver(&peer, msg.clone()).await;
            }
        }

        METRICS
            .signaling_messages
            .with_label_values(&["peer_left"])
            .inc();

        Ok(())
    }

    async fn relay_p2p_request(
        &self,
        sid: &str,
        pid: &str,
        public_ip: String,
        public_port: u16,
    ) -> Result<()> {
        let session = self.session(sid)?;

        let msg = ServerMessage::P2PConnectionRequest {
            session_id: sid.to_string(),
            from_peer_id: pid.to_string(),
            public_ip,
            public_port,
        };

        for peer in session.list_peers() {
            if peer.peer_id != pid {
                Self::deliver(&peer, msg.clone()).await;
            }
        }

        METRICS
            .signaling_messages
            .with_label_values(&["p2p_request"])
            .inc();

        Ok(())
    }

    async fn relay_p2p_response(
        &self,
        sid: &str,
        pid: &str,
        public_ip: String,
        public_port: u16,
    ) -> Result<()> {
        let session = self.session(sid)?;

        let msg = ServerMessage::P2PConnectionResponse {
            session_id: sid.to_string(),
            from_peer_id: pid.to_string(),
            public_ip,
            public_port,
        };

        for peer in session.list_peers() {
            if peer.peer_id != pid {
                Self::deliver(&peer, msg.clone()).await;
            }
        }

        METRICS
            .signaling_messages
            .with_label_values(&["p2p_response"])
            .inc();

        Ok(())
    }

    async fn relay_binary_proxy_request(&self, sid: &str, pid: &str) -> Result<()> {
        let session = self.session(sid)?;

        let msg = ServerMessage::RequestBinaryProxy {
            session_id: sid.to_string(),
            from_peer_id: pid.to_string(),
        };

        for peer in session.list_peers() {
            if peer.peer_id != pid {
                Self::deliver(&peer, msg.clone()).await;
            }
        }

        METRICS
            .signaling_messages
            .with_label_values(&["binary_proxy_request"])
            .inc();

        Ok(())
    }

    async fn relay_binary_proxy_data(
        &self,
        sid: &str,
        pid: &str,
        sequence: u64,
        is_git_protocol: bool,
    ) -> Result<()> {
        let session = self.session(sid)?;

        let msg = ServerMessage::BinaryProxyData {
            session_id: sid.to_string(),
            from_peer_id: pid.to_string(),
            sequence,
            is_git_protocol,
        };

        for peer in session.list_peers() {
            if peer.peer_id != pid {
                Self::deliver(&peer, msg.clone()).await;
            }
        }

        METRICS
            .signaling_messages
            .with_label_values(&["binary_proxy_data"])
            .inc();

        Ok(())
    }

    async fn relay_project_tree(&self, sid: &str, pid: &str, tree_json: String) -> Result<()> {
        let session = self.session(sid)?;

        let msg = ServerMessage::ProjectTreeResponse {
            session_id: sid.to_string(),
            from_peer_id: pid.to_string(),
            tree_json,
        };

        for peer in session.list_peers() {
            if peer.peer_id != pid {
                Self::deliver(&peer, msg.clone()).await;
            }
        }

        METRICS
            .signaling_messages
            .with_label_values(&["project_tree"])
            .inc();

        Ok(())
    }

    async fn relay_file_chunk(
        &self,
        sid: &str,
        pid: &str,
        file_path: String,
        offset: u64,
        data: Vec<u8>,
        is_last: bool,
    ) -> Result<()> {
        let session = self.session(sid)?;

        let msg = ServerMessage::FileChunk {
            session_id: sid.to_string(),
            from_peer_id: pid.to_string(),
            file_path,
            offset,
            data,
            is_last,
        };

        for peer in session.list_peers() {
            if peer.peer_id != pid {
                Self::deliver(&peer, msg.clone()).await;
            }
        }

        METRICS
            .signaling_messages
            .with_label_values(&["file_chunk"])
            .inc();

        Ok(())
    }

    async fn handle_peer_disconnect(&self, sid: &str, pid: &str, tx: &mpsc::Sender<ServerMessage>) {
        if !self.is_peer(sid, pid, tx) {
            return;
        }
        info!(session = %sid, peer = %pid, "Peer disconnected");

        if let Err(e) = self.handle_leave(sid, pid).await {
            error!(error = %e, "Failed to handle peer disconnect");
        }
    }

    /// Background task to clean up stale sessions
    pub async fn cleanup_loop(self: Arc<Self>) {
        let mut interval = tokio::time::interval(Duration::from_secs(60));

        loop {
            interval.tick().await;

            let session_ttl = self.config.session_ttl;
            let mut to_remove = Vec::new();

            // Not by its age: both sides of a long session may be away for a
            // moment when their connections drop.
            for entry in self.sessions.iter() {
                if entry.value().unused_for() > session_ttl {
                    to_remove.push(entry.key().clone());
                }
            }

            for session_id in to_remove {
                if let Err(e) = self.close_session(&session_id) {
                    error!(error = %e, session = %session_id, "Failed to close stale session");
                }
            }
        }
    }
}

#[cfg(test)]
mod collab_frame_tests {
    use super::*;
    use crate::auth::AuthService;
    use crate::config::Config;
    use std::sync::Arc;

    struct Room {
        coordinator: RendezvousCoordinator,
        host: mpsc::Receiver<ServerMessage>,
        a: mpsc::Receiver<ServerMessage>,
        b: mpsc::Receiver<ServerMessage>,
    }

    fn room() -> Room {
        let config = Config::default();
        let coordinator =
            RendezvousCoordinator::new(Arc::new(AuthService::new(&config).unwrap()), config);
        coordinator
            .create_session("s".into(), "host".into())
            .unwrap();
        let session = coordinator.sessions.get("s").unwrap().clone();
        let mut rx = Vec::new();
        for id in ["host", "a", "b"] {
            let (tx, r) = mpsc::channel(16);
            session.add_peer(PeerSession::new(id.into(), "s".into(), tx, None));
            rx.push(r);
        }
        let b = rx.pop().unwrap();
        let a = rx.pop().unwrap();
        let host = rx.pop().unwrap();
        Room {
            coordinator,
            host,
            a,
            b,
        }
    }

    #[tokio::test]
    async fn a_guests_frame_goes_to_the_host_only() {
        let mut r = room();
        r.coordinator
            .relay_collab_frame("s", "a", None, 0, "AAAA".into())
            .await
            .unwrap();
        match r.host.try_recv() {
            Ok(ServerMessage::CollabFrame {
                from_peer_id, data, ..
            }) => {
                assert_eq!(from_peer_id, "a");
                assert_eq!(data, "AAAA");
            }
            other => panic!("host got {other:?}"),
        }
        assert!(r.b.try_recv().is_err(), "guests do not reach each other");
        assert!(r.a.try_recv().is_err(), "nor echo to themselves");
    }

    #[tokio::test]
    async fn a_guest_cannot_address_another_guest() {
        let mut r = room();
        r.coordinator
            .relay_collab_frame("s", "a", Some("b".into()), 0, "x".into())
            .await
            .unwrap();
        assert!(
            r.b.try_recv().is_err(),
            "the guest's target is ignored: the host is the authority"
        );
        assert!(r.host.try_recv().is_ok());
    }

    #[tokio::test]
    async fn the_host_answers_one_guest_or_tells_everyone() {
        let mut r = room();
        r.coordinator
            .relay_collab_frame("s", "host", Some("a".into()), 1, "x".into())
            .await
            .unwrap();
        assert!(matches!(
            r.a.try_recv(),
            Ok(ServerMessage::CollabFrame { lane: 1, .. })
        ));
        assert!(r.b.try_recv().is_err());
        r.coordinator
            .relay_collab_frame("s", "host", None, 0, String::new())
            .await
            .unwrap();
        assert!(r.a.try_recv().is_ok() && r.b.try_recv().is_ok());
        assert!(r.host.try_recv().is_err());
    }

    #[test]
    fn the_host_is_always_listed_first() {
        // Clients take the first participant to be the host; the map's own order is arbitrary.
        let config = Config::default();
        let coordinator =
            RendezvousCoordinator::new(Arc::new(AuthService::new(&config).unwrap()), config);
        coordinator
            .create_session("s".into(), "m-host".into())
            .unwrap();
        let session = coordinator.sessions.get("s").unwrap().clone();
        for id in ["z", "a", "m-host", "b", "c", "y", "d", "x"] {
            let (tx, _rx) = mpsc::channel(1);
            session.add_peer(PeerSession::new(id.into(), "s".into(), tx, None));
        }
        for _ in 0..20 {
            assert_eq!(session.list_peers_host_first()[0].peer_id, "m-host");
        }
    }

    #[tokio::test]
    async fn sessions_are_created_only_so_often() {
        let config = Config {
            max_sessions: 11,
            ..Config::default()
        };
        let coordinator =
            RendezvousCoordinator::new(Arc::new(AuthService::new(&config).unwrap()), config);
        let limits = Arc::new(Limits::for_sessions());
        // One connection each, as whoever wants many sessions would.
        let create = |from: &str| {
            let creation = Creation {
                limits: limits.clone(),
                client: Some(from.parse().unwrap()),
            };
            let coordinator = &coordinator;
            async move {
                let join = ClientMessage::Join {
                    session_id: String::new(),
                    peer_id: "host".into(),
                    join_token: String::new(),
                    display_name: None,
                    avatar_url: None,
                    github_login: None,
                };
                let (tx, _rx) = mpsc::channel(16);
                coordinator
                    .handle_client_message(join, tx, &creation, &mut None, &mut None)
                    .await
                    .is_ok()
            }
        };
        for _ in 0..10 {
            assert!(create("198.51.100.7").await);
        }
        assert!(!create("198.51.100.7").await, "ten at once is enough");
        assert!(create("198.51.100.8").await, "another one still may");
        assert!(
            !create("198.51.100.9").await,
            "the relay has as many as it can keep"
        );
        assert_eq!(coordinator.sessions.len(), 11);
    }

    /// Two hours in, one connection drops and somebody new is invited.
    #[tokio::test]
    async fn a_long_session_lets_people_back_in_and_new_ones() {
        let config = Config::default();
        let auth = Arc::new(AuthService::new(&config).unwrap());
        let coordinator = RendezvousCoordinator::new(auth.clone(), config);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let hour = Duration::from_secs(3600);
        let token_of = |id: &str, hours_ago: u64| {
            auth.create_join_token_at(now - hours_ago * 3600, id.into(), Role::Host, hour)
                .unwrap()
        };
        let token = token_of("s", 2);
        let session = RendezvousSession::began("host".into(), now - 2 * 3600);
        let (tx, _host) = mpsc::channel(16);
        session.add_peer(PeerSession::new("host".into(), "s".into(), tx, None));
        coordinator.sessions.insert("s".into(), Arc::new(session));

        let join = |id: &str, peer: &str, token: &str| {
            let join = ClientMessage::Join {
                session_id: id.into(),
                peer_id: peer.into(),
                join_token: token.into(),
                display_name: None,
                avatar_url: None,
                github_login: None,
            };
            let creation = Creation {
                limits: Arc::new(Limits::for_sessions()),
                client: None,
            };
            let coordinator = &coordinator;
            async move {
                let (tx, _rx) = mpsc::channel(16);
                coordinator
                    .handle_client_message(join, tx, &creation, &mut None, &mut None)
                    .await
                    .is_ok()
            }
        };
        assert!(join("s", "guest", &token).await, "somebody new");
        coordinator.handle_leave("s", "guest").await.unwrap();
        assert!(join("s", "guest", &token).await, "back again");

        // Everybody's connection dropped: still the same session for a while.
        for peer in ["guest", "host"] {
            coordinator.handle_leave("s", peer).await.unwrap();
        }
        assert!(join("s", "host", &token).await, "the host comes back");

        // Not once it is over, nor for a later one with the same id.
        coordinator.close_session("s").unwrap();
        assert!(!join("s", "guest", &token).await);
        coordinator
            .create_session("s".into(), "other".into())
            .unwrap();
        assert!(!join("s", "guest", &token).await);
        assert!(!join("never", "guest", &token_of("never", 2)).await);
    }

    #[tokio::test]
    async fn an_oversized_frame_is_refused() {
        let r = room();
        let big = "A".repeat(RendezvousCoordinator::MAX_COLLAB_FRAME + 1);
        assert!(r
            .coordinator
            .relay_collab_frame("s", "a", None, 0, big)
            .await
            .is_err());
    }
}

#[cfg(test)]
mod observability_tests {
    use super::*;
    use crate::auth::AuthService;
    use crate::config::Config;
    use opentelemetry::trace::TracerProvider as _;
    use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};
    use tracing_subscriber::layer::SubscriberExt as _;

    fn coordinator() -> RendezvousCoordinator {
        let config = Config::default();
        RendezvousCoordinator::new(Arc::new(AuthService::new(&config).unwrap()), config)
    }

    fn creation() -> Creation {
        Creation {
            limits: Arc::new(Limits::for_sessions()),
            client: None,
        }
    }

    #[tokio::test]
    async fn a_session_reaches_the_collector_as_a_span_and_log_lines_do_not() {
        let exporter = InMemorySpanExporter::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .build();
        let subscriber =
            tracing_subscriber::registry().with(crate::telemetry::layer(provider.tracer("test")));
        let _default = tracing::subscriber::set_default(subscriber);

        let (tx, _rx) = mpsc::channel(8);
        let join = ClientMessage::Join {
            session_id: "traced".into(),
            peer_id: "host".into(),
            join_token: String::new(),
            display_name: None,
            avatar_url: None,
            github_login: None,
        };
        coordinator()
            .handle_timed(join, tx, &creation(), &mut None, &mut None)
            .instrument(connection_span())
            .await
            .unwrap();

        let spans = exporter.get_finished_spans().unwrap();
        let span = spans
            .iter()
            .find(|span| span.name == "signaling_connection")
            .expect("the connection's span");
        assert!(span
            .attributes
            .iter()
            .any(|a| a.key.as_str() == "session_id" && a.value.as_str() == "traced"));
        assert!(span.events.is_empty(), "log lines may hold addresses");
    }

    #[tokio::test]
    async fn a_message_is_timed() {
        let count = || {
            METRICS
                .rendezvous_latency
                .with_label_values(&["ping"])
                .get_sample_count()
        };
        let before = count();
        let (tx, _rx) = mpsc::channel(8);
        coordinator()
            .handle_timed(ClientMessage::Ping, tx, &creation(), &mut None, &mut None)
            .await
            .unwrap();
        assert!(count() > before);
    }
}
