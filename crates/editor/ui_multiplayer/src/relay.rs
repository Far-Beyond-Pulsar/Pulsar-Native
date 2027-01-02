//! The relay session: the connection to the relay server, its participants and
//! chat, and the frames of the project session it carries.
//!
//! It lives in one app-global entity, so closing the Multiplayer window ends
//! neither the connection nor the forwarding.

use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use futures::StreamExt as _;
use gpui::*;
use project_session::{RelayPort, Session, Via};
use pulsar_studio_client::{
    ClientMessage, MultiuserClient, PeerIdentity, PeerProfile, ServerMessage,
};
use tokio::sync::RwLock;

use engine_state::{EngineContext, MultiuserContext, MultiuserStatus};

use crate::session_logic;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Phase {
    #[default]
    Idle,
    Connecting,
    Connected,
}

/// What another participant needs to join.
#[derive(Clone, derive_more::Debug, Default)]
pub(crate) struct Credentials {
    pub server: String,
    pub session_id: String,
    #[debug(skip)]
    pub password: String,
}

#[derive(Clone, Debug)]
pub(crate) struct ChatMessage {
    pub peer_id: String,
    pub message: String,
    pub timestamp: u64,
}

type Client = Arc<RwLock<MultiuserClient>>;

/// Tries to get a dropped relay connection back, about a minute in all.
const RECONNECT_ATTEMPTS: u32 = 10;

#[derive(Default)]
pub(crate) struct Relay {
    pub phase: Phase,
    pub hosting: bool,
    pub credentials: Credentials,
    /// Our relay peer id.
    pub me: Option<String>,
    my_id: Arc<parking_lot::Mutex<String>>,
    /// Relay peer ids, the host first.
    pub peers: Vec<String>,
    pub profiles: Vec<PeerProfile>,
    pub chat: Vec<ChatMessage>,
    pub error: Option<String>,
    client: Option<Client>,
    port: Option<RelayPort>,
    /// The project session carried over this connection.
    session: Option<Arc<Session>>,
    /// Connects, then handles what the server sends.
    events: Option<Task<()>>,
    /// Sends what the project session writes.
    forward: Option<Task<()>>,
}

struct RelayGlobal(Entity<Relay>);

impl Global for RelayGlobal {}

impl Relay {
    pub(crate) fn global(cx: &mut App) -> Entity<Self> {
        if let Some(global) = cx.try_global::<RelayGlobal>() {
            return global.0.clone();
        }
        let entity = cx.new(|_| Self::default());
        cx.set_global(RelayGlobal(entity.clone()));
        entity
    }

    /// Create a relay session and host the project session over it.
    pub(crate) fn host(&mut self, server: String, cx: &mut Context<Self>) {
        let checked = session_logic::validate_server(&server);
        self.start(checked, server, None, cx);
    }

    /// Join a relay session and the project session it carries.
    pub(crate) fn join(
        &mut self,
        server: String,
        session_id: String,
        password: String,
        cx: &mut Context<Self>,
    ) {
        let checked = session_logic::validate_relay_join(&server, &session_id, &password);
        self.start(checked, server, Some((session_id, password)), cx);
    }

    /// `join` is `None` to create a session.
    fn start(
        &mut self,
        checked: Result<(), String>,
        server: String,
        join: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        if self.phase != Phase::Idle {
            return;
        }
        let checked = checked
            .and_then(|()| crate::session::project_root().map(|_| ()))
            .and_then(|()| crate::session::ensure_free());
        if let Err(error) = checked {
            self.error = Some(error);
            cx.notify();
            return;
        }
        let client: Client = Arc::new(RwLock::new(MultiuserClient::new(server.clone())));
        self.phase = Phase::Connecting;
        self.hosting = join.is_none();
        self.error = None;
        self.client = Some(client.clone());
        let identity = identity();
        self.events = Some(cx.spawn(async move |this, cx| {
            if let Err(error) = run(&this, cx, client, server, join, identity).await {
                let _ = this.update(cx, |this, cx| this.fail(error, cx));
            }
        }));
        cx.notify();
    }

    /// The server admitted us: forward frames and start the project session.
    fn joined(
        &mut self,
        credentials: Credentials,
        me: String,
        peers: Vec<String>,
        profiles: Vec<PeerProfile>,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.phase = Phase::Connected;
        self.credentials = credentials;
        self.me = Some(me.clone());
        *self.my_id.lock() = me;
        let my_id = self.my_id.clone();
        self.peers = peers;
        self.profiles = profiles;
        self.sync_engine();

        let (tx, mut rx) = futures::channel::mpsc::unbounded::<ClientMessage>();
        self.forward = Some(cx.background_spawn(async move {
            while let Some(message) = rx.next().await {
                if let Err(error) = client.read().await.send(message).await {
                    tracing::debug!("a session frame was not sent: {error}");
                }
            }
        }));
        let session_id = self.credentials.session_id.clone();
        let port = RelayPort::new(Arc::new(move |to, bytes: Vec<u8>| {
            let _ = tx.unbounded_send(ClientMessage::CollabFrame {
                session_id: session_id.clone(),
                peer_id: my_id.lock().clone(),
                to_peer_id: to,
                lane: 0,
                data: B64.encode(bytes),
            });
        }));
        self.port = Some(port.clone());
        let password = self.credentials.password.clone();
        match crate::session::start(self.hosting, Via::Relay(port), password) {
            Ok(session) => self.session = Some(session),
            Err(error) => {
                self.disconnect(cx);
                self.error = Some(error);
            }
        }
        cx.notify();
    }

    fn rejoined(
        &mut self,
        me: String,
        peers: Vec<String>,
        profiles: Vec<PeerProfile>,
        cx: &mut Context<Self>,
    ) {
        // Frames are addressed from the id this connection was given.
        *self.my_id.lock() = me.clone();
        self.me = Some(me);
        self.peers = peers;
        self.profiles = profiles;
        self.error = None;
        self.sync_engine();
        cx.notify();
    }

    fn message(&mut self, message: ServerMessage, cx: &mut Context<Self>) {
        match message {
            ServerMessage::PeerJoined {
                peer_id, profile, ..
            } => {
                session_logic::add_peer(&mut self.peers, &peer_id);
                if let Some(profile) = profile {
                    session_logic::upsert_profile(&mut self.profiles, profile);
                }
                self.sync_engine();
            }
            ServerMessage::PeerLeft { peer_id, .. } => self.peer_left(&peer_id),
            ServerMessage::Kicked { reason, .. } => self.kicked(reason, cx),
            ServerMessage::ChatMessage {
                peer_id,
                message,
                timestamp,
                ..
            } => self.chat.push(ChatMessage {
                peer_id,
                message,
                timestamp,
            }),
            ServerMessage::CollabFrame {
                from_peer_id, data, ..
            } => {
                if let Some(port) = &self.port {
                    match B64.decode(data) {
                        Ok(bytes) => port.push_frame(&from_peer_id, bytes),
                        Err(error) => tracing::debug!("a session frame did not decode: {error}"),
                    }
                }
                // Frames come many times a second and change nothing shown.
                return;
            }
            ServerMessage::Error { message } => {
                self.error = Some(format!("Server error: {message}"));
            }
            _ => return,
        }
        cx.notify();
    }

    fn kicked(&mut self, reason: String, cx: &mut Context<Self>) {
        let reason = format!("Kicked from session: {reason}");
        let credentials = self.credentials.clone();
        self.leave_own_session();
        self.disconnect(cx);
        self.error = Some(reason.clone());
        // The editor's window shows this too.
        if let Some(engine) = EngineContext::global() {
            engine.set_multiuser(
                MultiuserContext::new_peer_to_peer(
                    credentials.server,
                    credentials.session_id,
                    "local".to_string(),
                    "remote".to_string(),
                )
                .with_status(MultiuserStatus::Error(reason)),
            );
            engine.notify_multiuser_changed();
        }
    }

    fn peer_left(&mut self, peer_id: &str) {
        // The server lists the host first; without it there is no session.
        let host_left = !self.hosting && self.peers.first().is_some_and(|host| host == peer_id);
        self.peers.retain(|p| p != peer_id);
        self.profiles.retain(|p| p.peer_id != peer_id);
        if let Some(port) = &self.port {
            port.peer_left(peer_id);
            if host_left {
                port.close();
                self.error = Some("The host left the relay session".to_string());
            }
        }
        self.sync_engine();
    }

    /// Remove a participant (the host only).
    pub(crate) fn kick(&mut self, target: String, cx: &mut Context<Self>) {
        if !self.hosting || self.me.as_ref() == Some(&target) {
            return;
        }
        let target_peer_id = target.clone();
        self.send(
            |session_id, peer_id| ClientMessage::KickUser {
                session_id,
                peer_id,
                target_peer_id,
            },
            cx,
        );
        self.peer_left(&target);
        cx.notify();
    }

    pub(crate) fn send_chat(&mut self, message: String, cx: &mut Context<Self>) {
        self.send(
            |session_id, peer_id| ClientMessage::ChatMessage {
                session_id,
                peer_id,
                message,
            },
            cx,
        );
    }

    fn send(&self, message: impl FnOnce(String, String) -> ClientMessage, cx: &mut Context<Self>) {
        let (Some(client), Some(me)) = (self.client.clone(), self.me.clone()) else {
            return;
        };
        let message = message(self.credentials.session_id.clone(), me);
        cx.background_spawn(async move {
            if let Err(error) = client.read().await.send(message).await {
                tracing::warn!("could not send to the relay server: {error}");
            }
        })
        .detach();
    }

    /// The person leaves: the project session and the relay session.
    pub(crate) fn leave(&mut self, cx: &mut Context<Self>) {
        project_session::leave();
        self.disconnect(cx);
        self.error = None;
        cx.notify();
    }

    /// Leave the project session if it is the one this connection carries.
    fn leave_own_session(&mut self) {
        let ours = self.session.take().is_some_and(|ours| {
            project_session::current().is_some_and(|current| Arc::ptr_eq(&ours, &current))
        });
        if ours {
            project_session::leave();
        }
    }

    /// The connection failed or ended by itself. The project session over it
    /// stays, failed, until it is left, so its reason can be read.
    fn fail(&mut self, error: String, cx: &mut Context<Self>) {
        self.disconnect(cx);
        self.error = Some(error);
        cx.notify();
    }

    fn disconnect(&mut self, cx: &mut Context<Self>) {
        if let Some(port) = self.port.take() {
            port.close();
        }
        self.session = None;
        self.events = None;
        self.forward = None;
        if let Some(client) = self.client.take() {
            let session_id = self.credentials.session_id.clone();
            let me = self.me.clone();
            cx.background_spawn(async move {
                let mut client = client.write().await;
                match me {
                    Some(me) => {
                        if let Err(error) = client.disconnect(session_id, me).await {
                            tracing::debug!("leaving the relay session: {error}");
                        }
                    }
                    None => client.force_disconnect().await,
                }
            })
            .detach();
        }
        if self.phase == Phase::Connected {
            if let Some(engine) = EngineContext::global() {
                engine.clear_multiuser();
                engine.notify_multiuser_changed();
            }
        }
        self.phase = Phase::Idle;
        self.me = None;
        self.peers.clear();
        self.profiles.clear();
        self.chat.clear();
    }

    /// Mirror the relay session into the engine's multiuser context (the
    /// editor's status indicator reads it).
    fn sync_engine(&self) {
        let (Some(engine), Some(me)) = (EngineContext::global(), self.me.clone()) else {
            return;
        };
        let host = self.peers.first().cloned().unwrap_or_else(|| me.clone());
        let context = MultiuserContext::new_peer_to_peer(
            self.credentials.server.clone(),
            self.credentials.session_id.clone(),
            me,
            host,
        )
        .with_status(MultiuserStatus::Connected { relay_mode: None })
        .with_participants(self.peers.clone())
        .with_join_token(self.credentials.password.clone());
        engine.set_multiuser(context);
        engine.set_multiuser_participant_profiles(
            self.profiles
                .iter()
                .map(session_logic::participant)
                .collect(),
        );
        engine.notify_multiuser_changed();
    }
}

fn identity() -> Option<PeerIdentity> {
    let profile = EngineContext::global().and_then(|engine| engine.auth_profile());
    Some(PeerIdentity {
        display_name: Some(project_session::prefs::display_name()),
        avatar_url: profile.as_ref().and_then(|p| p.avatar_url.clone()),
        github_login: profile.map(|p| p.login),
    })
}

/// Create the session if asked, connect, then handle messages until the
/// connection ends. The error is what the window shows.
async fn run(
    this: &WeakEntity<Relay>,
    cx: &mut AsyncApp,
    client: Client,
    server: String,
    join: Option<(String, String)>,
    identity: Option<PeerIdentity>,
) -> Result<(), String> {
    let (session_id, password) = match join {
        Some(credentials) => credentials,
        None => {
            let client = client.clone();
            // A blocking HTTP request, so off the UI thread.
            cx.background_spawn(async move { client.read().await.create_session().await })
                .await
                .map_err(|e| format!("Failed to create session: {e}"))?
        }
    };
    let mut events = client
        .write()
        .await
        .connect(session_id.clone(), password.clone(), identity.clone())
        .await
        .map_err(|e| format!("Connection failed: {e}"))?;
    match events.recv().await {
        Some(ServerMessage::Joined {
            peer_id,
            participants,
            join_token,
            participant_profiles,
            ..
        }) => {
            let credentials = Credentials {
                server,
                session_id: session_id.clone(),
                password: join_token.unwrap_or_else(|| password.clone()),
            };
            let profiles = participant_profiles.unwrap_or_default();
            this.update(cx, |this, cx| {
                this.joined(credentials, peer_id, participants, profiles, cx)
            })
            .map_err(|e| e.to_string())?;
        }
        Some(ServerMessage::Error { message }) => return Err(format!("Server error: {message}")),
        Some(_) => return Err("Unexpected server response".to_string()),
        None => return Err("Connection closed before response".to_string()),
    }
    let mut shown_latency = None;
    loop {
        while let Some(message) = events.recv().await {
            this.update(cx, |this, cx| this.message(message, cx))
                .map_err(|e| e.to_string())?;
            let latency = client.read().await.latency_ms().await;
            if let Some(engine) = EngineContext::global() {
                if latency != shown_latency {
                    shown_latency = latency;
                    engine.set_multiuser_latency_ms(latency);
                    engine.notify_multiuser_changed();
                }
            }
        }
        events = reconnect(this, cx, &client, &session_id, &password, &identity).await?;
    }
}

/// The relay connection dropped: join the same relay session again, keeping
/// the project session, which shakes hands anew over it.
async fn reconnect(
    this: &WeakEntity<Relay>,
    cx: &mut AsyncApp,
    client: &Client,
    session_id: &str,
    password: &str,
    identity: &Option<PeerIdentity>,
) -> Result<tokio::sync::mpsc::UnboundedReceiver<ServerMessage>, String> {
    let lost = || "The connection to the relay server closed".to_string();
    let port = this
        .update(cx, |this, cx| {
            this.error = Some("Reconnecting to the relay server".to_string());
            cx.notify();
            this.port.clone()
        })
        .map_err(|e| e.to_string())?
        .ok_or_else(lost)?;
    port.reset();
    for attempt in 0..RECONNECT_ATTEMPTS {
        let wait = Duration::from_millis(500 << attempt.min(4));
        cx.background_executor().timer(wait).await;
        let connected = client
            .write()
            .await
            .connect(
                session_id.to_string(),
                password.to_string(),
                identity.clone(),
            )
            .await;
        let Ok(mut events) = connected else { continue };
        let Some(ServerMessage::Joined {
            peer_id,
            participants,
            participant_profiles,
            ..
        }) = events.recv().await
        else {
            continue;
        };
        this.update(cx, |this, cx| {
            this.rejoined(
                peer_id,
                participants,
                participant_profiles.unwrap_or_default(),
                cx,
            )
        })
        .map_err(|e| e.to_string())?;
        return Ok(events);
    }
    Err(lost())
}
